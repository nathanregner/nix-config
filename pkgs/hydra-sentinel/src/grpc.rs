use crate::config::{Config, VmConfig};
use crate::proto::{
    AbortMessage, AddToStoreRequest, BuildMessage, BuildResultInfo, BuildResultState,
    BuilderRequest, ConfigUpdate, Empty, HasPathResponse, JoinResponse, LogChunk,
    MultipartPartsRequest, MultipartPartsResponse, PROTO_API_VERSION, PingMessage,
    PresignedUploadComplete, PresignedUrlRequest, PresignedUrlResponse, RequisitesResponse,
    RunnerRequest, SimplePingMessage, StepStatus, StepUpdate, VersionCheckRequest,
    VersionCheckResponse, builder_request,
    nix::store::v1::{StorePath, StorePaths},
    runner_request,
    runner_service_client::RunnerServiceClient,
    runner_service_server::{RunnerService, RunnerServiceServer},
};
use anyhow::{Context, bail};
use backon::{ExponentialBuilder, Retryable};
use futures_util::Stream;
use ipnet::IpNet;
use parking_lot::Mutex;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::Duration;
use tokio::net::{TcpListener, UnixListener};
use tokio::sync::{Notify, RwLock, mpsc, oneshot, watch};
use tokio::task::AbortHandle;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::{ReceiverStream, TcpListenerStream, UnixListenerStream};
use tonic::service::interceptor::InterceptedService;
use tonic::transport::{Channel, ClientTlsConfig, Endpoint};
use tonic::{Code, Request, Response, Status, Streaming};
use uuid::Uuid;

pub const MAX_GRPC_MESSAGE_SIZE: usize = 50 * 1024 * 1024;
const BACKWARDS_PING_INTERVAL: Duration = Duration::from_secs(30);
const UPSTREAM_PING_INTERVAL: Duration = Duration::from_secs(10);
const DEFAULT_STORE_DIR: &str = "/nix/store";
const RETRY_MIN_DELAY: Duration = Duration::from_secs(3);
const RETRY_MAX_DELAY: Duration = Duration::from_secs(60);

type OpenTunnelStream = Pin<Box<dyn Stream<Item = Result<RunnerRequest, Status>> + Send>>;
type FetchPathsStream = Pin<Box<dyn Stream<Item = Result<AddToStoreRequest, Status>> + Send>>;

#[derive(PartialEq, Eq, Clone, Copy, Debug)]
pub enum ConnectionState {
    Connected { keep_awake: bool },
    Disconnected,
}

#[derive(Default)]
struct ProxyStateInner {
    connected_slots: HashSet<String>,
    connected_passthrough: HashSet<u64>,
    slot_builds: HashMap<String, usize>,
    passthrough_builds: HashMap<u64, HashSet<String>>,
}

pub struct ProxyState {
    inner: Mutex<ProxyStateInner>,
    connection_state_tx: watch::Sender<ConnectionState>,
    wanted_vms_tx: watch::Sender<BTreeSet<String>>,
}

impl ProxyState {
    pub fn new(
        connection_state_tx: watch::Sender<ConnectionState>,
        wanted_vms_tx: watch::Sender<BTreeSet<String>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(ProxyStateInner::default()),
            connection_state_tx,
            wanted_vms_tx,
        })
    }

    fn publish(&self, inner: &ProxyStateInner) {
        let wanted: BTreeSet<String> = inner
            .slot_builds
            .iter()
            .filter_map(|(host, &count)| (count > 0).then(|| host.clone()))
            .collect();

        let keep_awake =
            !wanted.is_empty() || inner.passthrough_builds.values().any(|s| !s.is_empty());
        let connected =
            !inner.connected_slots.is_empty() || !inner.connected_passthrough.is_empty();

        let conn_state = if connected {
            ConnectionState::Connected { keep_awake }
        } else {
            ConnectionState::Disconnected
        };

        self.wanted_vms_tx.send_if_modified(|cur| {
            if *cur == wanted {
                false
            } else {
                *cur = wanted;
                true
            }
        });
        self.connection_state_tx.send_if_modified(|cur| {
            if *cur == conn_state {
                false
            } else {
                *cur = conn_state;
                true
            }
        });
    }

    fn set_slot_connected(&self, host: &str, connected: bool) {
        let mut inner = self.inner.lock();
        if connected {
            inner.connected_slots.insert(host.to_string());
        } else {
            inner.connected_slots.remove(host);
        }
        self.publish(&inner);
    }

    fn set_slot_build_count(&self, host: &str, count: usize) {
        let mut inner = self.inner.lock();
        if count == 0 {
            inner.slot_builds.remove(host);
        } else {
            inner.slot_builds.insert(host.to_string(), count);
        }
        self.publish(&inner);
    }

    fn set_passthrough_connected(&self, session_id: u64) {
        let mut inner = self.inner.lock();
        inner.connected_passthrough.insert(session_id);
        self.publish(&inner);
    }

    fn add_passthrough_build(&self, session_id: u64, build_id: String) {
        let mut inner = self.inner.lock();
        inner
            .passthrough_builds
            .entry(session_id)
            .or_default()
            .insert(build_id);
        self.publish(&inner);
    }

    fn remove_passthrough_build(&self, session_id: u64, build_id: &str) {
        let mut inner = self.inner.lock();
        if let Some(builds) = inner.passthrough_builds.get_mut(&session_id) {
            builds.remove(build_id);
            if builds.is_empty() {
                inner.passthrough_builds.remove(&session_id);
            }
        }
        self.publish(&inner);
    }

    fn remove_passthrough(&self, session_id: u64) {
        let mut inner = self.inner.lock();
        inner.connected_passthrough.remove(&session_id);
        inner.passthrough_builds.remove(&session_id);
        self.publish(&inner);
    }
}

#[derive(Debug, Clone)]
pub enum UpstreamAuthInterceptor {
    Token {
        token: tonic::metadata::MetadataValue<tonic::metadata::Ascii>,
    },
    Noop,
}

impl tonic::service::Interceptor for UpstreamAuthInterceptor {
    fn call(&mut self, mut request: Request<()>) -> Result<Request<()>, Status> {
        if let Self::Token { token } = self {
            request
                .metadata_mut()
                .insert("authorization", token.clone());
        }
        Ok(request)
    }
}

pub type UpstreamClient = RunnerServiceClient<InterceptedService<Channel, UpstreamAuthInterceptor>>;

#[derive(Clone)]
struct UpstreamSession {
    session_id: u64,
    machine_id: Uuid,
    client: UpstreamClient,
    max_concurrent_downloads: Arc<AtomicU32>,
}

struct GuestSession {
    session_id: u64,
    outbound_tx: mpsc::Sender<Result<RunnerRequest, Status>>,
    latest_ping: Option<PingMessage>,
}

struct SlotInner {
    next_session_id: u64,
    upstream: Option<UpstreamSession>,
    guest: Option<GuestSession>,
    pending_builds: HashMap<String, BuildMessage>,
    active_builds: HashSet<String>,
    boot_timer: Option<AbortHandle>,
}

struct MachineSlot {
    vm: VmConfig,
    boot_timeout: Duration,
    state: Arc<ProxyState>,
    upstream_ready: Notify,
    inner: Mutex<SlotInner>,
}

impl MachineSlot {
    fn new(vm: VmConfig, boot_timeout: Duration, state: Arc<ProxyState>) -> Arc<Self> {
        Arc::new(Self {
            vm,
            boot_timeout,
            state,
            upstream_ready: Notify::new(),
            inner: Mutex::new(SlotInner {
                next_session_id: 1,
                upstream: None,
                guest: None,
                pending_builds: HashMap::new(),
                active_builds: HashSet::new(),
                boot_timer: None,
            }),
        })
    }

    fn set_upstream(&self, machine_id: Uuid, client: UpstreamClient) -> UpstreamSession {
        let mut inner = self.inner.lock();
        let session_id = inner.next_session_id;
        inner.next_session_id += 1;
        let session = UpstreamSession {
            session_id,
            machine_id,
            client,
            max_concurrent_downloads: Arc::new(AtomicU32::new(5)),
        };
        inner.upstream = Some(session.clone());
        drop(inner);
        self.upstream_ready.notify_waiters();
        session
    }

    fn upstream_session(&self) -> Result<UpstreamSession, Status> {
        self.inner
            .lock()
            .upstream
            .clone()
            .ok_or_else(|| Status::unavailable("Upstream queue-runner is not connected"))
    }

    async fn wait_for_upstream(&self, timeout: Duration) -> Result<UpstreamSession, Status> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = self.upstream_ready.notified();
            if let Ok(session) = self.upstream_session() {
                return Ok(session);
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return self.upstream_session();
            }
        }
    }

    fn set_max_concurrent_downloads(&self, max_concurrent_downloads: u32) {
        let guest_tx = {
            let inner = self.inner.lock();
            if let Some(upstream) = &inner.upstream {
                upstream
                    .max_concurrent_downloads
                    .store(max_concurrent_downloads, Ordering::Relaxed);
            }
            inner.guest.as_ref().map(|g| g.outbound_tx.clone())
        };

        if let Some(tx) = guest_tx {
            let msg = RunnerRequest {
                message: Some(runner_request::Message::ConfigUpdate(ConfigUpdate {
                    max_concurrent_downloads,
                })),
            };
            let _ = tx.try_send(Ok(msg));
        }
    }

    fn on_upstream_disconnected(&self, session_id: u64) {
        let mut inner = self.inner.lock();
        if !inner
            .upstream
            .as_ref()
            .is_some_and(|u| u.session_id == session_id)
        {
            return;
        }
        inner.upstream = None;
        if let Some(handle) = inner.boot_timer.take() {
            handle.abort();
        }
        inner.pending_builds.clear();
        inner.active_builds.clear();
        // Dropping guest closes its OpenTunnel stream so the builder aborts active builds cleanly.
        inner.guest = None;
        drop(inner);
        self.state.set_slot_connected(&self.vm.host_name, false);
        self.state.set_slot_build_count(&self.vm.host_name, 0);
    }

    fn on_upstream_build(self: &Arc<Self>, msg: BuildMessage) {
        let build_id = msg.build_id.clone();
        let (send_connecting, arm_boot_timer, count) = {
            let mut inner = self.inner.lock();

            if let Some(guest) = inner.guest.as_ref() {
                let req = RunnerRequest {
                    message: Some(runner_request::Message::Build(msg.clone())),
                };
                match guest.outbound_tx.try_send(Ok(req)) {
                    Ok(()) => {
                        tracing::info!(
                            vm = %self.vm.host_name,
                            %build_id,
                            "Forwarded build directly to connected VM builder"
                        );
                        inner.active_builds.insert(build_id);
                        let count = inner.pending_builds.len() + inner.active_builds.len();
                        drop(inner);
                        self.state.set_slot_build_count(&self.vm.host_name, count);
                        return;
                    }
                    Err(err) => {
                        tracing::warn!(
                            vm = %self.vm.host_name,
                            %build_id,
                            ?err,
                            "VM builder tunnel send failed; falling back to wake/buffer"
                        );
                        inner.guest = None;
                    }
                }
            }

            tracing::info!(
                vm = %self.vm.host_name,
                %build_id,
                "VM builder offline; buffering build and requesting wake"
            );
            inner.pending_builds.insert(build_id.clone(), msg);
            let count = inner.pending_builds.len() + inner.active_builds.len();
            (inner.upstream.clone(), inner.boot_timer.is_none(), count)
        };

        self.state.set_slot_build_count(&self.vm.host_name, count);

        if let Some(upstream) = send_connecting {
            tokio::spawn(async move {
                let mut client = upstream.client.clone();
                if let Err(err) = client
                    .build_step_update(StepUpdate {
                        build_id: build_id.clone(),
                        machine_id: upstream.machine_id.to_string(),
                        step_status: StepStatus::Connecting as i32,
                    })
                    .await
                {
                    tracing::debug!(%build_id, ?err, "Failed to send Connecting step update");
                }
            });
        }

        if arm_boot_timer {
            let slot = Arc::clone(self);
            let timeout = self.boot_timeout;
            let handle = tokio::spawn(async move {
                tokio::time::sleep(timeout).await;
                slot.on_boot_timeout().await;
            })
            .abort_handle();

            let mut inner = self.inner.lock();
            if inner.guest.is_none()
                && !inner.pending_builds.is_empty()
                && inner.boot_timer.is_none()
            {
                inner.boot_timer = Some(handle);
            } else {
                handle.abort();
            }
        }
    }

    fn on_upstream_abort(&self, msg: AbortMessage) {
        let build_id = msg.build_id.clone();
        let (count, forward_tx) = {
            let mut inner = self.inner.lock();
            if inner.pending_builds.remove(&build_id).is_some() {
                tracing::info!(
                    vm = %self.vm.host_name,
                    %build_id,
                    "Aborted pending build before VM builder connected"
                );
                if inner.pending_builds.is_empty() {
                    if let Some(handle) = inner.boot_timer.take() {
                        handle.abort();
                    }
                }
                let count = inner.pending_builds.len() + inner.active_builds.len();
                (count, None)
            } else {
                inner.active_builds.remove(&build_id);
                let count = inner.pending_builds.len() + inner.active_builds.len();
                let tx = inner.guest.as_ref().map(|g| g.outbound_tx.clone());
                (count, tx)
            }
        };

        self.state.set_slot_build_count(&self.vm.host_name, count);

        if let Some(tx) = forward_tx {
            tracing::info!(vm = %self.vm.host_name, %build_id, "Forwarding abort to VM builder");
            let _ = tx.try_send(Ok(RunnerRequest {
                message: Some(runner_request::Message::Abort(msg)),
            }));
        }
    }

    fn on_guest_connected(
        &self,
        outbound_tx: mpsc::Sender<Result<RunnerRequest, Status>>,
    ) -> (u64, u32, Vec<BuildMessage>) {
        let (session_id, max_downloads, pending, count) = {
            let mut inner = self.inner.lock();
            let session_id = inner.next_session_id;
            inner.next_session_id += 1;

            if let Some(handle) = inner.boot_timer.take() {
                handle.abort();
            }

            let pending: Vec<BuildMessage> = inner.pending_builds.drain().map(|(_, m)| m).collect();
            for build in &pending {
                inner.active_builds.insert(build.build_id.clone());
            }

            inner.guest = Some(GuestSession {
                session_id,
                outbound_tx,
                latest_ping: None,
            });

            let max_downloads = inner
                .upstream
                .as_ref()
                .map_or(5, |u| u.max_concurrent_downloads.load(Ordering::Relaxed));
            let count = inner.pending_builds.len() + inner.active_builds.len();
            (session_id, max_downloads, pending, count)
        };

        self.state.set_slot_build_count(&self.vm.host_name, count);
        tracing::info!(
            vm = %self.vm.host_name,
            session_id,
            replayed_builds = pending.len(),
            "VM builder connected to proxy slot"
        );
        (session_id, max_downloads, pending)
    }

    fn on_guest_ping(&self, session_id: u64, ping: PingMessage) {
        let mut inner = self.inner.lock();
        if let Some(guest) = inner.guest.as_mut() {
            if guest.session_id == session_id {
                guest.latest_ping = Some(ping);
            }
        }
    }

    fn on_guest_disconnected(&self, session_id: u64) {
        let (orphaned, upstream, count) = {
            let mut inner = self.inner.lock();
            if !inner
                .guest
                .as_ref()
                .is_some_and(|g| g.session_id == session_id)
            {
                return;
            }
            inner.guest = None;
            let orphaned: Vec<String> = inner.active_builds.drain().collect();
            let count = inner.pending_builds.len();
            (orphaned, inner.upstream.clone(), count)
        };

        self.state.set_slot_build_count(&self.vm.host_name, count);

        if orphaned.is_empty() {
            tracing::info!(
                vm = %self.vm.host_name,
                session_id,
                "VM builder disconnected cleanly (idle)"
            );
            return;
        }

        tracing::warn!(
            vm = %self.vm.host_name,
            session_id,
            orphaned_count = orphaned.len(),
            "VM builder disconnected unexpectedly with active builds; reporting transient failure"
        );

        if let Some(upstream) = upstream {
            tokio::spawn(async move {
                report_transient_failures(
                    upstream,
                    orphaned,
                    "VM builder disconnected unexpectedly during build",
                )
                .await;
            });
        }
    }

    fn on_build_completed(&self, build_id: &str) {
        let count = {
            let mut inner = self.inner.lock();
            inner.pending_builds.remove(build_id);
            inner.active_builds.remove(build_id);
            inner.pending_builds.len() + inner.active_builds.len()
        };
        self.state.set_slot_build_count(&self.vm.host_name, count);
    }

    fn build_upstream_ping(&self, upstream_machine_id: Uuid) -> PingMessage {
        let inner = self.inner.lock();
        if let Some(mut ping) = inner.guest.as_ref().and_then(|g| g.latest_ping.clone()) {
            ping.machine_id = upstream_machine_id.to_string();
            return ping;
        }

        PingMessage {
            machine_id: upstream_machine_id.to_string(),
            load1: 0.0,
            load5: 0.0,
            load15: 0.0,
            mem_usage: 0,
            pressure: None,
            build_dir_free_percent: 100.0,
            store_free_percent: 100.0,
            current_substituting_path_count: 0,
            current_uploading_path_count: 0,
            current_downloading_path_count: 0,
        }
    }

    async fn on_boot_timeout(&self) {
        let (timed_out, upstream, count) = {
            let mut inner = self.inner.lock();
            inner.boot_timer = None;
            if inner.guest.is_some() || inner.pending_builds.is_empty() {
                return;
            }
            let timed_out: Vec<String> = inner.pending_builds.drain().map(|(id, _)| id).collect();
            let count = inner.active_builds.len();
            (timed_out, inner.upstream.clone(), count)
        };

        self.state.set_slot_build_count(&self.vm.host_name, count);

        tracing::error!(
            vm = %self.vm.host_name,
            count = timed_out.len(),
            boot_timeout = ?self.boot_timeout,
            "Timed out waiting for VM builder to connect; failing buffered builds as transient"
        );

        if let Some(upstream) = upstream {
            report_transient_failures(
                upstream,
                timed_out,
                "Timed out waiting for VM builder to wake",
            )
            .await;
        }
    }
}

async fn report_transient_failures(
    upstream: UpstreamSession,
    build_ids: Vec<String>,
    error_msg: &'static str,
) {
    let mut client = upstream.client.clone();
    for build_id in build_ids {
        let info = BuildResultInfo {
            build_id: build_id.clone(),
            machine_id: upstream.machine_id.to_string(),
            import_time_ms: 0,
            build_time_ms: 0,
            upload_time_ms: 0,
            result_state: BuildResultState::TransientFailure as i32,
            output_infos: HashMap::new(),
            error_msg: Some(error_msg.to_string()),
        };
        if let Err(err) = client.complete_build(info).await {
            tracing::error!(%build_id, ?err, "Failed to report transient failure to upstream");
        }
    }
}

fn configure_endpoint(endpoint: Endpoint) -> Endpoint {
    endpoint
        .http2_keep_alive_interval(Duration::from_secs(20))
        .keep_alive_timeout(Duration::from_secs(20))
        .keep_alive_while_idle(true)
}

async fn connect_upstream(
    upstream_addr: &str,
    auth_file: Option<&PathBuf>,
) -> anyhow::Result<UpstreamClient> {
    let channel = if let Some(path) = upstream_addr.strip_prefix("unix://") {
        let path = path.to_owned();
        configure_endpoint(Endpoint::from_static("http://[::]:50051"))
            .connect_with_connector(tower::service_fn(move |_: tonic::transport::Uri| {
                let path = path.clone();
                async move {
                    Ok::<_, std::io::Error>(hyper_util::rt::TokioIo::new(
                        tokio::net::UnixStream::connect(&path).await?,
                    ))
                }
            }))
            .await
            .context("connecting to upstream unix socket")?
    } else if upstream_addr.starts_with("https://") {
        let uri: http::Uri = upstream_addr.parse()?;
        let host = uri
            .host()
            .ok_or_else(|| anyhow::anyhow!("upstream HTTPS endpoint missing host"))?;
        let tls = ClientTlsConfig::new()
            .domain_name(host)
            .with_enabled_roots();
        configure_endpoint(
            Channel::builder(upstream_addr.parse()?)
                .tls_config(tls)
                .context("configuring upstream TLS")?,
        )
        .connect()
        .await
        .context("connecting to upstream over HTTPS")?
    } else {
        configure_endpoint(Channel::builder(upstream_addr.parse()?))
            .connect()
            .await
            .context("connecting to upstream over HTTP")?
    };

    let interceptor = if let Some(path) = auth_file {
        let token = tokio::fs::read_to_string(path)
            .await
            .context("reading upstream authorization token")?;
        let value = format!("Bearer {}", token.trim())
            .parse()
            .context("parsing upstream authorization header")?;
        UpstreamAuthInterceptor::Token { token: value }
    } else {
        UpstreamAuthInterceptor::Noop
    };

    Ok(RunnerServiceClient::with_interceptor(channel, interceptor)
        .max_decoding_message_size(MAX_GRPC_MESSAGE_SIZE)
        .max_encoding_message_size(MAX_GRPC_MESSAGE_SIZE))
}

#[derive(Clone)]
enum GuestRoute {
    Managed(Arc<MachineSlot>),
    PassThrough {
        session_id: u64,
        upstream_machine_id: String,
        client: UpstreamClient,
    },
}

#[derive(Clone)]
pub struct GrpcProxy {
    state: Arc<ProxyState>,
    enabled_rx: watch::Receiver<bool>,
    upstream_addr: String,
    upstream_auth_file: Option<PathBuf>,
    expected_downstream_auth: Option<String>,
    allowed_ips: Vec<IpNet>,
    slots: Arc<HashMap<String, Arc<MachineSlot>>>,
    guest_routing: Arc<Mutex<HashMap<String, GuestRoute>>>,
    shared_client: Arc<RwLock<Option<UpstreamClient>>>,
    next_passthrough_id: Arc<AtomicU64>,
}

impl GrpcProxy {
    pub async fn new(
        config: &Config,
        state: Arc<ProxyState>,
        enabled_rx: watch::Receiver<bool>,
    ) -> anyhow::Result<Self> {
        let expected_downstream_auth = if let Some(path) = &config.downstream_authorization_file {
            let token = tokio::fs::read_to_string(path)
                .await
                .context("reading downstream authorization token")?;
            Some(format!("Bearer {}", token.trim()))
        } else {
            None
        };

        let mut slots = HashMap::new();
        for vm in &config.vms {
            // Validate JoinMessage overrides upfront against Hydra's proto schema
            let _ = vm.to_join_message(Uuid::nil())?;
            let boot_timeout = vm.effective_boot_timeout(config.boot_timeout);
            slots.insert(
                vm.host_name.clone(),
                MachineSlot::new(vm.clone(), boot_timeout, Arc::clone(&state)),
            );
        }

        Ok(Self {
            state,
            enabled_rx,
            upstream_addr: config.queue_runner_addr.clone(),
            upstream_auth_file: config.upstream_authorization_file.clone(),
            expected_downstream_auth,
            allowed_ips: config.allowed_ips.clone(),
            slots: Arc::new(slots),
            guest_routing: Arc::new(Mutex::new(HashMap::new())),
            shared_client: Arc::new(RwLock::new(None)),
            next_passthrough_id: Arc::new(AtomicU64::new(1)),
        })
    }

    /// Spawns a background upstream standby supervisor for every configured VM slot.
    pub fn spawn_supervisors(&self) -> Vec<AbortHandle> {
        self.slots
            .values()
            .map(|slot| {
                let proxy = self.clone();
                let slot = Arc::clone(slot);
                tokio::spawn(async move {
                    proxy.supervise_slot(slot).await;
                })
                .abort_handle()
            })
            .collect()
    }

    async fn supervise_slot(&self, slot: Arc<MachineSlot>) {
        let host = slot.vm.host_name.clone();
        let mut enabled_rx = self.enabled_rx.clone();

        loop {
            if !*enabled_rx.borrow_and_update() {
                tracing::debug!(%host, "Disabled; VM slot standby tunnel paused");
                if enabled_rx.changed().await.is_err() {
                    return;
                }
                continue;
            }

            tracing::info!(%host, systems = ?slot.vm.systems, "Advertising VM slot to hydra-queue-runner");

            let run_fut = self.run_slot_loop(Arc::clone(&slot));
            let wait_disabled = async {
                loop {
                    if !*enabled_rx.borrow_and_update() {
                        return;
                    }
                    if enabled_rx.changed().await.is_err() {
                        return;
                    }
                }
            };

            tokio::select! {
                () = run_fut => {}
                () = wait_disabled => {
                    tracing::info!(%host, "Disabled; closing VM slot upstream tunnel");
                }
            }
        }
    }

    async fn run_slot_loop(&self, slot: Arc<MachineSlot>) {
        let retry = ExponentialBuilder::default()
            .with_min_delay(RETRY_MIN_DELAY)
            .with_max_delay(RETRY_MAX_DELAY)
            .with_jitter()
            .without_max_times();

        let host = slot.vm.host_name.clone();
        loop {
            let slot_ref = &slot;
            let res = (|| async move { self.run_slot_once(Arc::clone(slot_ref)).await })
                .retry(&retry)
                .notify(|err, dur| {
                    tracing::warn!(%host, ?err, retry_in = ?dur, "VM slot upstream tunnel failed; retrying");
                })
                .await;

            if let Err(err) = res {
                tracing::error!(%host, ?err, "VM slot upstream loop failed");
                tokio::time::sleep(RETRY_MIN_DELAY).await;
            } else {
                tracing::warn!(%host, "VM slot upstream tunnel ended cleanly; reconnecting");
                tokio::time::sleep(RETRY_MIN_DELAY).await;
            }
        }
    }

    async fn run_slot_once(&self, slot: Arc<MachineSlot>) -> anyhow::Result<()> {
        let mut client =
            connect_upstream(&self.upstream_addr, self.upstream_auth_file.as_ref()).await?;
        let machine_id = Uuid::new_v4();

        let version_resp = client
            .check_version(Request::new(VersionCheckRequest {
                version: PROTO_API_VERSION.to_string(),
                machine_id: machine_id.to_string(),
                hostname: slot.vm.host_name.clone(),
                store_dir: DEFAULT_STORE_DIR.to_string(),
            }))
            .await
            .context("CheckVersion RPC failed")?
            .into_inner();

        if !version_resp.compatible {
            bail!(
                "incompatible protocol version for {}: sentinel={}, queue-runner={}",
                slot.vm.host_name,
                PROTO_API_VERSION,
                version_resp.server_version
            );
        }

        let (cancel_tx, mut cancel_rx) = oneshot::channel::<()>();
        let session = slot.set_upstream(machine_id, client.clone());
        let _guard = SlotUpstreamGuard {
            slot: Arc::clone(&slot),
            session_id: session.session_id,
            _cancel_tx: cancel_tx,
        };

        let join_msg = slot.vm.to_join_message(machine_id)?;
        let ping_slot = Arc::clone(&slot);

        let outbound = async_stream::stream! {
            yield BuilderRequest {
                message: Some(builder_request::Message::Join(join_msg)),
            };

            let mut interval = tokio::time::interval(UPSTREAM_PING_INTERVAL);
            loop {
                tokio::select! {
                    _ = &mut cancel_rx => break,
                    _ = interval.tick() => {
                        let ping = ping_slot.build_upstream_ping(machine_id);
                        yield BuilderRequest {
                            message: Some(builder_request::Message::Ping(ping)),
                        };
                    }
                }
            }
        };

        let mut inbound = client
            .open_tunnel(Request::new(outbound))
            .await
            .context("OpenTunnel RPC failed")?
            .into_inner();

        let mut consecutive_failures = 0u32;
        while let Some(item) = inbound.next().await {
            match item.map(|r| r.message) {
                Ok(Some(msg)) => {
                    consecutive_failures = 0;
                    match msg {
                        runner_request::Message::Join(j) => {
                            tracing::info!(
                                vm = %slot.vm.host_name,
                                machine_id = %j.machine_id,
                                max_concurrent_downloads = j.max_concurrent_downloads,
                                "Registered VM slot with hydra-queue-runner"
                            );
                            self.state.set_slot_connected(&slot.vm.host_name, true);
                            slot.set_max_concurrent_downloads(j.max_concurrent_downloads);
                        }
                        runner_request::Message::ConfigUpdate(c) => {
                            slot.set_max_concurrent_downloads(c.max_concurrent_downloads);
                        }
                        runner_request::Message::Ping(_) => {}
                        runner_request::Message::Build(b) => {
                            slot.on_upstream_build(b);
                        }
                        runner_request::Message::Abort(a) => {
                            slot.on_upstream_abort(a);
                        }
                    }
                }
                Ok(None) => {
                    consecutive_failures = 0;
                }
                Err(err) => {
                    consecutive_failures += 1;
                    tracing::error!(
                        vm = %slot.vm.host_name,
                        ?err,
                        consecutive_failures,
                        "Upstream stream delivery failed"
                    );
                    if consecutive_failures >= 10 {
                        bail!(
                            "upstream stream failed {consecutive_failures} consecutive times: {err}"
                        );
                    }
                }
            }
        }

        Ok(())
    }

    async fn shared_upstream(&self) -> Result<UpstreamClient, Status> {
        if let Some(client) = self.shared_client.read().await.clone() {
            return Ok(client);
        }
        let mut guard = self.shared_client.write().await;
        if let Some(client) = guard.clone() {
            return Ok(client);
        }
        let client = connect_upstream(&self.upstream_addr, self.upstream_auth_file.as_ref())
            .await
            .map_err(|e| Status::unavailable(format!("failed to connect to queue-runner: {e}")))?;
        *guard = Some(client.clone());
        Ok(client)
    }

    fn resolve_guest_upstream(
        &self,
        guest_machine_id: &str,
    ) -> Result<(String, UpstreamClient, GuestRoute), Status> {
        let route = self
            .guest_routing
            .lock()
            .get(guest_machine_id)
            .cloned()
            .ok_or_else(|| Status::not_found("Unknown builder machine_id"))?;

        match &route {
            GuestRoute::Managed(slot) => {
                let upstream = slot.upstream_session()?;
                Ok((upstream.machine_id.to_string(), upstream.client, route))
            }
            GuestRoute::PassThrough {
                upstream_machine_id,
                client,
                ..
            } => Ok((upstream_machine_id.clone(), client.clone(), route)),
        }
    }

    fn authorize<T>(&self, req: &Request<T>) -> Result<(), Status> {
        if !self.allowed_ips.is_empty() {
            let remote = req.remote_addr().map(|a| a.ip());
            let allowed =
                remote.is_some_and(|ip| self.allowed_ips.iter().any(|cidr| cidr.contains(&ip)));
            if !allowed {
                tracing::warn!(
                    ?remote,
                    "Rejected gRPC builder connection from disallowed IP"
                );
                return Err(Status::permission_denied("client IP is not allowed"));
            }
        }

        if let Some(expected) = &self.expected_downstream_auth {
            let provided = req
                .metadata()
                .get("authorization")
                .and_then(|v| v.to_str().ok());
            if provided != Some(expected.as_str()) {
                return Err(Status::unauthenticated("invalid authorization token"));
            }
        }

        Ok(())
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
        let service = RunnerServiceServer::new(self)
            .max_decoding_message_size(MAX_GRPC_MESSAGE_SIZE)
            .max_encoding_message_size(MAX_GRPC_MESSAGE_SIZE);

        tonic::transport::Server::builder()
            .add_service(service)
            .serve_with_incoming(incoming)
            .await
            .context("gRPC proxy server failed")?;
        Ok(())
    }
}

struct SlotUpstreamGuard {
    slot: Arc<MachineSlot>,
    session_id: u64,
    _cancel_tx: oneshot::Sender<()>,
}

impl Drop for SlotUpstreamGuard {
    fn drop(&mut self) {
        self.slot.on_upstream_disconnected(self.session_id);
    }
}

struct PassThroughGuard {
    state: Arc<ProxyState>,
    routing: Arc<Mutex<HashMap<String, GuestRoute>>>,
    machine_id: String,
    session_id: u64,
}

impl Drop for PassThroughGuard {
    fn drop(&mut self) {
        self.state.remove_passthrough(self.session_id);
        let mut routing = self.routing.lock();
        if matches!(
            routing.get(&self.machine_id),
            Some(GuestRoute::PassThrough { session_id, .. }) if *session_id == self.session_id
        ) {
            routing.remove(&self.machine_id);
        }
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
        self.authorize(&req)?;
        let req = req.into_inner();
        let mut client = self.shared_upstream().await?;
        client.check_version(req).await
    }

    async fn open_tunnel(
        &self,
        req: Request<Streaming<BuilderRequest>>,
    ) -> Result<Response<Self::OpenTunnelStream>, Status> {
        self.authorize(&req)?;
        if !*self.enabled_rx.borrow() {
            return Err(Status::failed_precondition(
                "hydra-sentinel is currently disabled",
            ));
        }

        let mut inbound = req.into_inner();
        let join = match inbound.next().await {
            Some(Ok(BuilderRequest {
                message: Some(builder_request::Message::Join(j)),
            })) => j,
            Some(Ok(_)) => return Err(Status::invalid_argument("Expected initial Join message")),
            Some(Err(err)) => return Err(err),
            None => return Err(Status::invalid_argument("Empty builder stream")),
        };

        let guest_machine_id = join.machine_id.clone();

        // Managed lazy VM slot
        if let Some(slot) = self.slots.get(&join.hostname).cloned() {
            let upstream = slot.wait_for_upstream(Duration::from_secs(5)).await?;
            let (outbound_tx, outbound_rx) = mpsc::channel::<Result<RunnerRequest, Status>>(128);

            outbound_tx
                .send(Ok(RunnerRequest {
                    message: Some(runner_request::Message::Join(JoinResponse {
                        machine_id: guest_machine_id.clone(),
                        max_concurrent_downloads: upstream
                            .max_concurrent_downloads
                            .load(Ordering::Relaxed),
                    })),
                }))
                .await
                .map_err(|_| Status::internal("failed to enqueue JoinResponse"))?;

            self.guest_routing.lock().insert(
                guest_machine_id.clone(),
                GuestRoute::Managed(Arc::clone(&slot)),
            );

            let (session_id, _max_downloads, pending_builds) =
                slot.on_guest_connected(outbound_tx.clone());

            for build in pending_builds {
                tracing::info!(
                    vm = %slot.vm.host_name,
                    session_id,
                    build_id = %build.build_id,
                    "Replaying buffered build to newly connected VM builder"
                );
                if outbound_tx
                    .send(Ok(RunnerRequest {
                        message: Some(runner_request::Message::Build(build)),
                    }))
                    .await
                    .is_err()
                {
                    slot.on_guest_disconnected(session_id);
                    self.guest_routing.lock().remove(&guest_machine_id);
                    return Err(Status::aborted(
                        "VM builder disconnected while replaying builds",
                    ));
                }
            }

            let routing = Arc::clone(&self.guest_routing);
            let routed_id = guest_machine_id.clone();
            tokio::spawn(async move {
                let mut ping_interval = tokio::time::interval(BACKWARDS_PING_INTERVAL);
                loop {
                    tokio::select! {
                        _ = ping_interval.tick() => {
                            let ping = RunnerRequest {
                                message: Some(runner_request::Message::Ping(SimplePingMessage {
                                    message: "ping".to_string(),
                                })),
                            };
                            if outbound_tx.send(Ok(ping)).await.is_err() {
                                break;
                            }
                        }
                        msg = inbound.next() => match msg {
                            Some(Ok(BuilderRequest { message: Some(builder_request::Message::Ping(p)) })) => {
                                slot.on_guest_ping(session_id, p);
                            }
                            Some(Ok(_)) => {}
                            Some(Err(err)) => {
                                tracing::debug!(vm = %slot.vm.host_name, session_id, ?err, "VM builder tunnel stream error");
                                break;
                            }
                            None => break,
                        }
                    }
                }
                slot.on_guest_disconnected(session_id);
                routing.lock().remove(&routed_id);
            });

            return Ok(Response::new(
                Box::pin(ReceiverStream::new(outbound_rx)) as Self::OpenTunnelStream
            ));
        }

        // Local host builder (or any unconfigured builder): transparent pass-through
        let hostname = join.hostname.clone();
        tracing::info!(
            %hostname,
            machine_id = %guest_machine_id,
            "Proxying builder transparently to hydra-queue-runner"
        );
        let mut client = connect_upstream(&self.upstream_addr, self.upstream_auth_file.as_ref())
            .await
            .map_err(|e| Status::unavailable(format!("failed to connect to queue-runner: {e}")))?;

        let (up_tx, up_rx) = mpsc::channel::<BuilderRequest>(32);
        up_tx
            .send(BuilderRequest {
                message: Some(builder_request::Message::Join(join)),
            })
            .await
            .map_err(|_| Status::internal("failed to forward JoinMessage"))?;

        let mut upstream_stream = client
            .open_tunnel(ReceiverStream::new(up_rx))
            .await?
            .into_inner();

        let session_id = self.next_passthrough_id.fetch_add(1, Ordering::Relaxed);
        self.guest_routing.lock().insert(
            guest_machine_id.clone(),
            GuestRoute::PassThrough {
                session_id,
                upstream_machine_id: guest_machine_id.clone(),
                client,
            },
        );

        let (down_tx, down_rx) = mpsc::channel::<Result<RunnerRequest, Status>>(128);
        let (stop_tx, mut stop_rx) = oneshot::channel::<()>();

        // Pump downstream -> upstream (closes upstream stream when disabled or guest disconnects)
        let mut enabled_in = self.enabled_rx.clone();
        let hostname_in = hostname.clone();
        tokio::spawn(async move {
            loop {
                if !*enabled_in.borrow_and_update() {
                    break;
                }
                tokio::select! {
                    _ = &mut stop_rx => break,
                    r = enabled_in.changed() => {
                        if r.is_err() || !*enabled_in.borrow_and_update() {
                            break;
                        }
                    }
                    msg = inbound.next() => match msg {
                        Some(Ok(msg)) => {
                            if up_tx.send(msg).await.is_err() {
                                break;
                            }
                        }
                        Some(Err(err)) => {
                            tracing::debug!(hostname = %hostname_in, ?err, "Pass-through builder inbound error");
                            break;
                        }
                        None => break,
                    }
                }
            }
        });

        // Pump upstream -> downstream while snooping active builds for keepawake + tray status
        let state_out = Arc::clone(&self.state);
        let routing_out = Arc::clone(&self.guest_routing);
        let routed_id = guest_machine_id.clone();
        let mut enabled_out = self.enabled_rx.clone();
        tokio::spawn(async move {
            let _stop_tx = stop_tx;
            let _guard = PassThroughGuard {
                state: Arc::clone(&state_out),
                routing: routing_out,
                machine_id: routed_id,
                session_id,
            };

            loop {
                if !*enabled_out.borrow_and_update() {
                    tracing::info!(%hostname, "Disabled; closing pass-through upstream tunnel");
                    break;
                }
                tokio::select! {
                    _ = down_tx.closed() => break,
                    r = enabled_out.changed() => {
                        if r.is_err() || !*enabled_out.borrow_and_update() {
                            tracing::info!(%hostname, "Disabled; closing pass-through upstream tunnel");
                            break;
                        }
                    }
                    item = upstream_stream.next() => match item {
                        Some(Ok(req)) => {
                            match &req.message {
                                Some(runner_request::Message::Join(_)) => {
                                    tracing::info!(%hostname, "Pass-through builder registered with hydra-queue-runner");
                                    state_out.set_passthrough_connected(session_id);
                                }
                                Some(runner_request::Message::Build(b)) => {
                                    state_out.add_passthrough_build(session_id, b.build_id.clone());
                                }
                                Some(runner_request::Message::Abort(a)) => {
                                    state_out.remove_passthrough_build(session_id, &a.build_id);
                                }
                                _ => {}
                            }
                            if down_tx.send(Ok(req)).await.is_err() {
                                break;
                            }
                        }
                        Some(Err(status)) => {
                            let _ = down_tx.send(Err(status)).await;
                            break;
                        }
                        None => break,
                    }
                }
            }
        });

        Ok(Response::new(
            Box::pin(ReceiverStream::new(down_rx)) as Self::OpenTunnelStream
        ))
    }

    async fn build_log(
        &self,
        req: Request<Streaming<LogChunk>>,
    ) -> Result<Response<Empty>, Status> {
        self.authorize(&req)?;
        let mut client = self.shared_upstream().await?;
        let mut in_stream = req.into_inner();
        let (tx, rx) = mpsc::channel::<LogChunk>(64);
        let (err_tx, mut err_rx) = oneshot::channel::<Status>();

        let pump = tokio::spawn(async move {
            while let Some(item) = in_stream.next().await {
                match item {
                    Ok(chunk) => {
                        if tx.send(chunk).await.is_err() {
                            return;
                        }
                    }
                    Err(status) => {
                        let _ = err_tx.send(status);
                        return;
                    }
                }
            }
        });

        let res = tokio::select! {
            res = client.build_log(ReceiverStream::new(rx)) => res,
            Ok(guest_err) = &mut err_rx => Err(guest_err),
        };
        pump.abort();
        res
    }

    async fn build_result(
        &self,
        req: Request<Streaming<AddToStoreRequest>>,
    ) -> Result<Response<Empty>, Status> {
        self.authorize(&req)?;
        let mut client = self.shared_upstream().await?;
        let mut in_stream = req.into_inner();
        let (tx, rx) = mpsc::channel::<AddToStoreRequest>(32);
        let (err_tx, mut err_rx) = oneshot::channel::<Status>();

        let pump = tokio::spawn(async move {
            while let Some(item) = in_stream.next().await {
                match item {
                    Ok(msg) => {
                        if tx.send(msg).await.is_err() {
                            return;
                        }
                    }
                    Err(status) => {
                        let _ = err_tx.send(status);
                        return;
                    }
                }
            }
        });

        let res = tokio::select! {
            res = client.build_result(ReceiverStream::new(rx)) => res,
            Ok(guest_err) = &mut err_rx => Err(guest_err),
        };
        pump.abort();
        res
    }

    async fn build_step_update(&self, req: Request<StepUpdate>) -> Result<Response<Empty>, Status> {
        self.authorize(&req)?;
        let mut msg = req.into_inner();
        let (upstream_id, mut client, _) = self.resolve_guest_upstream(&msg.machine_id)?;
        msg.machine_id = upstream_id;
        client.build_step_update(msg).await
    }

    async fn complete_build(
        &self,
        req: Request<BuildResultInfo>,
    ) -> Result<Response<Empty>, Status> {
        self.authorize(&req)?;
        let mut msg = req.into_inner();
        let build_id = msg.build_id.clone();
        let (upstream_id, mut client, route) = self.resolve_guest_upstream(&msg.machine_id)?;
        msg.machine_id = upstream_id;

        let res = client.complete_build(msg).await;
        let finished = match &res {
            Ok(_) => true,
            Err(status)
                if matches!(
                    status.code(),
                    Code::NotFound | Code::InvalidArgument | Code::FailedPrecondition
                ) =>
            {
                true
            }
            Err(_) => false,
        };

        if finished {
            match route {
                GuestRoute::Managed(slot) => {
                    tracing::info!(vm = %slot.vm.host_name, %build_id, "Forwarded VM build completion");
                    slot.on_build_completed(&build_id);
                }
                GuestRoute::PassThrough { session_id, .. } => {
                    self.state.remove_passthrough_build(session_id, &build_id);
                }
            }
        } else if let GuestRoute::Managed(slot) = route {
            tracing::warn!(
                vm = %slot.vm.host_name,
                %build_id,
                err = ?res.as_ref().err(),
                "Upstream CompleteBuild failed transiently; keeping VM wanted for retry"
            );
        }
        res
    }

    async fn fetch_requisites(
        &self,
        req: Request<StorePaths>,
    ) -> Result<Response<RequisitesResponse>, Status> {
        self.authorize(&req)?;
        let mut client = self.shared_upstream().await?;
        client.fetch_requisites(req.into_inner()).await
    }

    async fn has_path(&self, req: Request<StorePath>) -> Result<Response<HasPathResponse>, Status> {
        self.authorize(&req)?;
        let mut client = self.shared_upstream().await?;
        client.has_path(req.into_inner()).await
    }

    async fn fetch_paths(
        &self,
        req: Request<StorePaths>,
    ) -> Result<Response<Self::FetchPathsStream>, Status> {
        self.authorize(&req)?;
        let mut client = self.shared_upstream().await?;
        let stream = client.fetch_paths(req.into_inner()).await?.into_inner();
        Ok(Response::new(Box::pin(stream) as Self::FetchPathsStream))
    }

    async fn request_presigned_url(
        &self,
        req: Request<PresignedUrlRequest>,
    ) -> Result<Response<PresignedUrlResponse>, Status> {
        self.authorize(&req)?;
        let mut msg = req.into_inner();
        let (upstream_id, mut client, _) = self.resolve_guest_upstream(&msg.machine_id)?;
        msg.machine_id = upstream_id;
        client.request_presigned_url(msg).await
    }

    async fn request_multipart_parts(
        &self,
        req: Request<MultipartPartsRequest>,
    ) -> Result<Response<MultipartPartsResponse>, Status> {
        self.authorize(&req)?;
        let mut msg = req.into_inner();
        let (upstream_id, mut client, _) = self.resolve_guest_upstream(&msg.machine_id)?;
        msg.machine_id = upstream_id;
        client.request_multipart_parts(msg).await
    }

    async fn notify_presigned_upload_complete(
        &self,
        req: Request<PresignedUploadComplete>,
    ) -> Result<Response<Empty>, Status> {
        self.authorize(&req)?;
        let mut msg = req.into_inner();
        let (upstream_id, mut client, _) = self.resolve_guest_upstream(&msg.machine_id)?;
        msg.machine_id = upstream_id;
        client.notify_presigned_upload_complete(msg).await
    }
}
