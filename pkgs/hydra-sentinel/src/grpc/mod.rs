mod slot;
mod state;

pub use state::{ConnectionState, ProxyState};

use crate::config::Config;
use crate::proto::{
    builder_request,
    nix::store::v1::{StorePath, StorePaths},
    runner_request,
    runner_service_client::RunnerServiceClient,
    runner_service_server::{RunnerService, RunnerServiceServer},
    AddToStoreRequest, BuildResultInfo, BuilderRequest, Empty, HasPathResponse, JoinMessage,
    LogChunk, MultipartPartsRequest, MultipartPartsResponse, PresignedUploadComplete,
    PresignedUrlRequest, PresignedUrlResponse, RequisitesResponse, RunnerRequest, StepUpdate,
    VersionCheckRequest, VersionCheckResponse,
};
use anyhow::Context;
use futures_util::Stream;
use ipnet::IpNet;
use parking_lot::Mutex;
use slot::MachineSlot;
use std::collections::HashMap;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::{TcpListener, UnixListener};
use tokio::sync::{oneshot, watch};
use tokio::task::AbortHandle;
use tokio_stream::wrappers::{TcpListenerStream, UnixListenerStream};
use tokio_stream::StreamExt;
use tonic::metadata::{Ascii, MetadataValue};
use tonic::service::interceptor::InterceptedService;
use tonic::transport::{Channel, ClientTlsConfig, Endpoint};
use tonic::{Code, Request, Response, Status, Streaming};
use uuid::Uuid;

pub const MAX_GRPC_MESSAGE_SIZE: usize = 50 * 1024 * 1024;

type OpenTunnelStream = Pin<Box<dyn Stream<Item = Result<RunnerRequest, Status>> + Send>>;
type FetchPathsStream = Pin<Box<dyn Stream<Item = Result<AddToStoreRequest, Status>> + Send>>;
type UpstreamClient = RunnerServiceClient<InterceptedService<Channel, UpstreamAuth>>;

pub(super) struct Defer<F: FnOnce()>(Option<F>);

impl<F: FnOnce()> Defer<F> {
    pub(super) fn new(f: F) -> Self {
        Self(Some(f))
    }
}

impl<F: FnOnce()> Drop for Defer<F> {
    fn drop(&mut self) {
        if let Some(f) = self.0.take() {
            f();
        }
    }
}

pub(super) async fn wait_disabled(rx: &mut watch::Receiver<bool>) {
    while *rx.borrow_and_update() {
        if rx.changed().await.is_err() {
            return;
        }
    }
}

#[derive(Debug, Clone)]
struct UpstreamAuth(Option<MetadataValue<Ascii>>);

impl tonic::service::Interceptor for UpstreamAuth {
    fn call(&mut self, mut req: Request<()>) -> Result<Request<()>, Status> {
        if let Some(token) = &self.0 {
            req.metadata_mut().insert("authorization", token.clone());
        }
        Ok(req)
    }
}

#[derive(Clone)]
struct DownstreamAuth {
    allowed_ips: Vec<IpNet>,
    expected_token: Option<String>,
}

impl tonic::service::Interceptor for DownstreamAuth {
    fn call(&mut self, req: Request<()>) -> Result<Request<()>, Status> {
        if !self.allowed_ips.is_empty() {
            let remote = req.remote_addr().map(|a| a.ip());
            if !remote.is_some_and(|ip| self.allowed_ips.iter().any(|cidr| cidr.contains(&ip))) {
                tracing::warn!(
                    ?remote,
                    "Rejected gRPC builder connection from disallowed IP"
                );
                return Err(Status::permission_denied("client IP is not allowed"));
            }
        }
        if let Some(expected) = &self.expected_token {
            let provided = req
                .metadata()
                .get("authorization")
                .and_then(|v| v.to_str().ok());
            if provided != Some(expected.as_str()) {
                return Err(Status::unauthenticated("invalid authorization token"));
            }
        }
        Ok(req)
    }
}

fn configure_endpoint(endpoint: Endpoint) -> Endpoint {
    endpoint
        .http2_keep_alive_interval(Duration::from_secs(20))
        .keep_alive_timeout(Duration::from_secs(20))
        .keep_alive_while_idle(true)
}

async fn read_bearer_token(path: &Path) -> anyhow::Result<String> {
    let token = tokio::fs::read_to_string(path)
        .await
        .with_context(|| format!("reading authorization token from {}", path.display()))?;
    Ok(format!("Bearer {}", token.trim()))
}

async fn connect_upstream_lazy(
    addr: &str,
    auth_file: Option<&Path>,
) -> anyhow::Result<UpstreamClient> {
    let channel = if let Some(path) = addr.strip_prefix("unix://") {
        let path = path.to_owned();
        configure_endpoint(Endpoint::from_static("http://[::]:50051")).connect_with_connector_lazy(
            tower::service_fn(move |_: tonic::transport::Uri| {
                let path = path.clone();
                async move {
                    Ok::<_, std::io::Error>(hyper_util::rt::TokioIo::new(
                        tokio::net::UnixStream::connect(&path).await?,
                    ))
                }
            }),
        )
    } else if addr.starts_with("https://") {
        let uri: http::Uri = addr.parse()?;
        let host = uri
            .host()
            .ok_or_else(|| anyhow::anyhow!("upstream HTTPS endpoint missing host"))?;
        let tls = ClientTlsConfig::new()
            .domain_name(host)
            .with_enabled_roots();
        configure_endpoint(Channel::builder(uri).tls_config(tls)?).connect_lazy()
    } else {
        configure_endpoint(Channel::builder(addr.parse()?)).connect_lazy()
    };

    let token = match auth_file {
        Some(path) => Some(
            read_bearer_token(path)
                .await?
                .parse()
                .context("parsing upstream authorization header")?,
        ),
        None => None,
    };

    Ok(
        RunnerServiceClient::with_interceptor(channel, UpstreamAuth(token))
            .max_decoding_message_size(MAX_GRPC_MESSAGE_SIZE)
            .max_encoding_message_size(MAX_GRPC_MESSAGE_SIZE),
    )
}

fn forward_client_stream<T: Send + 'static>(
    mut inbound: Streaming<T>,
) -> (
    impl Stream<Item = T> + Send + 'static,
    Arc<Mutex<Option<Status>>>,
) {
    let err = Arc::new(Mutex::new(None));
    let err_out = Arc::clone(&err);
    let stream = async_stream::stream! {
        while let Some(item) = inbound.next().await {
            match item {
                Ok(msg) => yield msg,
                Err(status) => {
                    *err.lock() = Some(status);
                    break;
                }
            }
        }
    };
    (stream, err_out)
}

#[derive(Clone)]
pub struct GrpcProxy {
    state: Arc<ProxyState>,
    enabled_rx: watch::Receiver<bool>,
    upstream: UpstreamClient,
    downstream_auth: DownstreamAuth,
    slots: Arc<HashMap<String, Arc<MachineSlot>>>,
    vm_machine_ids: Arc<Mutex<HashMap<String, Arc<MachineSlot>>>>,
}

impl GrpcProxy {
    pub async fn new(
        config: &Config,
        state: Arc<ProxyState>,
        enabled_rx: watch::Receiver<bool>,
    ) -> anyhow::Result<Self> {
        let upstream = connect_upstream_lazy(
            &config.queue_runner_addr,
            config.upstream_authorization_file.as_deref(),
        )
        .await?;

        let expected_token = match config.downstream_authorization_file.as_deref() {
            Some(path) => Some(read_bearer_token(path).await?),
            None => None,
        };

        let mut slots = HashMap::new();
        for vm in &config.vms {
            let _ = vm.to_join_message(Uuid::nil())?;
            let boot_timeout = vm.effective_boot_timeout(config.boot_timeout);
            slots.insert(
                vm.host_name.clone(),
                MachineSlot::new(
                    vm.clone(),
                    boot_timeout,
                    upstream.clone(),
                    Arc::clone(&state),
                ),
            );
        }

        Ok(Self {
            state,
            enabled_rx,
            upstream,
            downstream_auth: DownstreamAuth {
                allowed_ips: config.allowed_ips.clone(),
                expected_token,
            },
            slots: Arc::new(slots),
            vm_machine_ids: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    /// Spawns a background upstream standby supervisor for every configured VM slot.
    pub fn spawn_supervisors(&self) -> Vec<AbortHandle> {
        self.slots
            .values()
            .map(|slot| {
                let slot = Arc::clone(slot);
                let enabled_rx = self.enabled_rx.clone();
                tokio::spawn(async move { slot.supervise(enabled_rx).await }).abort_handle()
            })
            .collect()
    }

    pub async fn run_tcp(self, listener: TcpListener) -> anyhow::Result<()> {
        let addr = listener.local_addr()?;
        tracing::info!(%addr, "gRPC builder proxy listening");
        self.serve_incoming(TcpListenerStream::new(listener)).await
    }

    pub async fn run_unix(self, listener: UnixListener) -> anyhow::Result<()> {
        tracing::info!("gRPC builder proxy listening on unix socket");
        self.serve_incoming(UnixListenerStream::new(listener)).await
    }

    async fn serve_incoming<S, IO, IE>(self, incoming: S) -> anyhow::Result<()>
    where
        S: Stream<Item = Result<IO, IE>>,
        IO: tokio::io::AsyncRead
            + tokio::io::AsyncWrite
            + tonic::transport::server::Connected
            + Unpin
            + Send
            + 'static,
        IE: Into<Box<dyn std::error::Error + Send + Sync>>,
    {
        let auth = self.downstream_auth.clone();
        let service = RunnerServiceServer::new(self)
            .max_decoding_message_size(MAX_GRPC_MESSAGE_SIZE)
            .max_encoding_message_size(MAX_GRPC_MESSAGE_SIZE);

        tonic::transport::Server::builder()
            .add_service(InterceptedService::new(service, auth))
            .serve_with_incoming(incoming)
            .await
            .context("gRPC proxy server failed")
    }

    fn rewrite_machine_id(
        &self,
        machine_id: &mut String,
    ) -> Result<Option<Arc<MachineSlot>>, Status> {
        if let Some(slot) = self.vm_machine_ids.lock().get(machine_id).cloned() {
            *machine_id = slot.upstream_machine_id()?.to_string();
            return Ok(Some(slot));
        }
        Ok(None)
    }

    async fn open_passthrough_tunnel(
        &self,
        join: JoinMessage,
        mut inbound: Streaming<BuilderRequest>,
    ) -> Result<Response<OpenTunnelStream>, Status> {
        let hostname = join.hostname.clone();
        let machine_id = join.machine_id.clone();
        tracing::info!(%hostname, %machine_id, "Proxying builder transparently to hydra-queue-runner");

        let (cancel_tx, mut cancel_rx) = oneshot::channel::<()>();
        let mut enabled_in = self.enabled_rx.clone();
        let hostname_in = hostname.clone();
        let upstream_req = async_stream::stream! {
            yield BuilderRequest { message: Some(builder_request::Message::Join(join)) };
            loop {
                tokio::select! {
                    _ = &mut cancel_rx => break,
                    () = wait_disabled(&mut enabled_in) => break,
                    msg = inbound.next() => match msg {
                        Some(Ok(msg)) => yield msg,
                        Some(Err(err)) => {
                            tracing::debug!(hostname = %hostname_in, ?err, "Pass-through builder inbound stream error");
                            break;
                        }
                        None => break,
                    }
                }
            }
        };

        let mut upstream_stream = self
            .upstream
            .clone()
            .open_tunnel(upstream_req)
            .await?
            .into_inner();

        let state = Arc::clone(&self.state);
        let mut enabled_out = self.enabled_rx.clone();
        let cleanup_state = Arc::clone(&state);
        let cleanup_id = machine_id.clone();
        let guard = Defer::new(move || {
            drop(cancel_tx);
            cleanup_state.remove_passthrough(&cleanup_id);
        });

        let outbound = async_stream::stream! {
            let _guard = guard;
            loop {
                tokio::select! {
                    () = wait_disabled(&mut enabled_out) => {
                        tracing::info!(%hostname, "Disabled; closing pass-through upstream tunnel");
                        break;
                    }
                    item = upstream_stream.next() => match item {
                        Some(Ok(req)) => {
                            match &req.message {
                                Some(runner_request::Message::Join(_)) => {
                                    tracing::info!(%hostname, "Pass-through builder registered");
                                    state.set_connected(&machine_id, true);
                                }
                                Some(runner_request::Message::Build(b)) => {
                                    state.add_passthrough_build(&machine_id, b.build_id.clone());
                                }
                                Some(runner_request::Message::Abort(a)) => {
                                    state.remove_passthrough_build(&machine_id, &a.build_id);
                                }
                                Some(runner_request::Message::Ping(_))
                                | Some(runner_request::Message::ConfigUpdate(_))
                                | None => {}
                            }
                            yield Ok(req);
                        }
                        Some(Err(status)) => {
                            yield Err(status);
                            break;
                        }
                        None => break,
                    }
                }
            }
        };

        Ok(Response::new(Box::pin(outbound) as OpenTunnelStream))
    }
}

#[tonic::async_trait]
impl RunnerService for GrpcProxy {
    type OpenTunnelStream = OpenTunnelStream;
    type FetchPathsStream = FetchPathsStream;

    async fn check_version(
        &self,
        req: Request<VersionCheckRequest>,
    ) -> Result<Response<VersionCheckResponse>, Status> {
        self.upstream.clone().check_version(req.into_inner()).await
    }

    async fn fetch_requisites(
        &self,
        req: Request<StorePaths>,
    ) -> Result<Response<RequisitesResponse>, Status> {
        self.upstream
            .clone()
            .fetch_requisites(req.into_inner())
            .await
    }

    async fn has_path(&self, req: Request<StorePath>) -> Result<Response<HasPathResponse>, Status> {
        self.upstream.clone().has_path(req.into_inner()).await
    }

    async fn fetch_paths(
        &self,
        req: Request<StorePaths>,
    ) -> Result<Response<Self::FetchPathsStream>, Status> {
        let stream = self
            .upstream
            .clone()
            .fetch_paths(req.into_inner())
            .await?
            .into_inner();
        Ok(Response::new(Box::pin(stream) as Self::FetchPathsStream))
    }

    async fn open_tunnel(
        &self,
        req: Request<Streaming<BuilderRequest>>,
    ) -> Result<Response<Self::OpenTunnelStream>, Status> {
        if !*self.enabled_rx.borrow() {
            return Err(Status::failed_precondition(
                "hydra-sentinel is currently disabled",
            ));
        }

        let mut inbound = req.into_inner();
        let join = match inbound.next().await {
            Some(Ok(BuilderRequest { message })) => match message {
                Some(builder_request::Message::Join(j)) => j,
                Some(builder_request::Message::Ping(_)) | None => {
                    return Err(Status::invalid_argument("Expected initial Join message"));
                }
            },
            Some(Err(err)) => return Err(err),
            None => return Err(Status::invalid_argument("Empty builder stream")),
        };

        if let Some(slot) = self.slots.get(&join.hostname).cloned() {
            slot.open_guest_tunnel(join.machine_id, inbound, Arc::clone(&self.vm_machine_ids))
        } else {
            self.open_passthrough_tunnel(join, inbound).await
        }
    }

    async fn build_log(
        &self,
        req: Request<Streaming<LogChunk>>,
    ) -> Result<Response<Empty>, Status> {
        let (stream, guest_err) = forward_client_stream(req.into_inner());
        let res = self.upstream.clone().build_log(stream).await;
        if let Some(err) = guest_err.lock().take() {
            return Err(err);
        }
        res
    }

    async fn build_result(
        &self,
        req: Request<Streaming<AddToStoreRequest>>,
    ) -> Result<Response<Empty>, Status> {
        let (stream, guest_err) = forward_client_stream(req.into_inner());
        let res = self.upstream.clone().build_result(stream).await;
        if let Some(err) = guest_err.lock().take() {
            return Err(err);
        }
        res
    }

    async fn build_step_update(&self, req: Request<StepUpdate>) -> Result<Response<Empty>, Status> {
        let mut msg = req.into_inner();
        self.rewrite_machine_id(&mut msg.machine_id)?;
        self.upstream.clone().build_step_update(msg).await
    }

    async fn request_presigned_url(
        &self,
        req: Request<PresignedUrlRequest>,
    ) -> Result<Response<PresignedUrlResponse>, Status> {
        let mut msg = req.into_inner();
        self.rewrite_machine_id(&mut msg.machine_id)?;
        self.upstream.clone().request_presigned_url(msg).await
    }

    async fn request_multipart_parts(
        &self,
        req: Request<MultipartPartsRequest>,
    ) -> Result<Response<MultipartPartsResponse>, Status> {
        let mut msg = req.into_inner();
        self.rewrite_machine_id(&mut msg.machine_id)?;
        self.upstream.clone().request_multipart_parts(msg).await
    }

    async fn notify_presigned_upload_complete(
        &self,
        req: Request<PresignedUploadComplete>,
    ) -> Result<Response<Empty>, Status> {
        let mut msg = req.into_inner();
        self.rewrite_machine_id(&mut msg.machine_id)?;
        self.upstream
            .clone()
            .notify_presigned_upload_complete(msg)
            .await
    }

    async fn complete_build(
        &self,
        req: Request<BuildResultInfo>,
    ) -> Result<Response<Empty>, Status> {
        let mut msg = req.into_inner();
        let build_id = msg.build_id.clone();
        let guest_machine_id = msg.machine_id.clone();
        let slot = self.rewrite_machine_id(&mut msg.machine_id)?;

        let res = self.upstream.clone().complete_build(msg).await;
        let finished = match &res {
            Ok(_) => true,
            Err(s) => match s.code() {
                Code::NotFound | Code::InvalidArgument | Code::FailedPrecondition => true,
                Code::Ok
                | Code::Cancelled
                | Code::Unknown
                | Code::DeadlineExceeded
                | Code::AlreadyExists
                | Code::PermissionDenied
                | Code::ResourceExhausted
                | Code::Aborted
                | Code::OutOfRange
                | Code::Unimplemented
                | Code::Internal
                | Code::Unavailable
                | Code::DataLoss
                | Code::Unauthenticated => false,
            },
        };

        if finished {
            match slot {
                Some(slot) => {
                    tracing::info!(vm = %slot.host_name(), %build_id, "Forwarded VM build completion");
                    slot.on_build_completed(&build_id);
                }
                None => self
                    .state
                    .remove_passthrough_build(&guest_machine_id, &build_id),
            }
        } else if let Some(slot) = slot {
            tracing::warn!(
                vm = %slot.host_name(),
                %build_id,
                err = ?res.as_ref().err(),
                "Upstream CompleteBuild failed transiently; keeping VM wanted for retry"
            );
        }
        res
    }
}
