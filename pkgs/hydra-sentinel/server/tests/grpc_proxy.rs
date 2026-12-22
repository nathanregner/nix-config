use futures_util::Stream;
use hydra_sentinel_server::{
    grpc::{GrpcProxy, GrpcProxyConfig},
    hydra::store::Store,
    model::{BuildMachine, BuildMachineSpec, MacAddress, System},
    proto::{
        AddToStoreRequest, BuildMessage, BuildResultInfo, BuildResultState, BuilderRequest, Empty,
        HasPathResponse, JoinMessage, JoinResponse, LogChunk, MultipartPartsRequest,
        MultipartPartsResponse, PROTO_API_VERSION, PresignedUploadComplete, PresignedUrlRequest,
        PresignedUrlResponse, RequisitesResponse, RunnerRequest, StepStatus, StepUpdate,
        VersionCheckRequest, VersionCheckResponse, add_to_store_request, builder_request,
        nix::store::v1::{StorePath, StorePaths},
        runner_request,
        runner_service_client::RunnerServiceClient,
        runner_service_server::{RunnerService, RunnerServiceServer},
    },
};
use parking_lot::Mutex;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Notify, mpsc};
use tokio_stream::StreamExt;
use tokio_stream::wrappers::{ReceiverStream, UnixListenerStream};
use tonic::transport::{Channel, Endpoint};
use tonic::{Request, Response, Status, Streaming};
use uuid::Uuid;

type TunnelStream = Pin<Box<dyn Stream<Item = Result<RunnerRequest, Status>> + Send>>;
type FetchStream = Pin<Box<dyn Stream<Item = Result<AddToStoreRequest, Status>> + Send>>;

struct TempSocketDir(PathBuf);

impl TempSocketDir {
    fn new() -> Self {
        let short = &Uuid::new_v4().simple().to_string()[..6];
        let dir = std::env::temp_dir().join(format!("s-{short}"));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempSocketDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Default)]
struct MockQueueRunnerState {
    /// hostname -> (machine_id, outbound sender)
    machines: Mutex<HashMap<String, (String, mpsc::Sender<Result<RunnerRequest, Status>>)>>,
    machine_notify: Notify,
    step_updates: Mutex<Vec<StepUpdate>>,
    completions: Mutex<Vec<BuildResultInfo>>,
    completion_notify: Notify,
}

#[derive(Clone)]
struct MockQueueRunner {
    state: Arc<MockQueueRunnerState>,
}

#[tonic::async_trait]
impl RunnerService for MockQueueRunner {
    type OpenTunnelStream = TunnelStream;
    type FetchPathsStream = FetchStream;

    async fn check_version(
        &self,
        req: Request<VersionCheckRequest>,
    ) -> Result<Response<VersionCheckResponse>, Status> {
        let req = req.into_inner();
        Ok(Response::new(VersionCheckResponse {
            compatible: req.version == PROTO_API_VERSION,
            server_version: PROTO_API_VERSION.to_string(),
        }))
    }

    async fn open_tunnel(
        &self,
        req: Request<Streaming<BuilderRequest>>,
    ) -> Result<Response<Self::OpenTunnelStream>, Status> {
        let mut inbound = req.into_inner();
        let join = match inbound.next().await {
            Some(Ok(BuilderRequest {
                message: Some(builder_request::Message::Join(j)),
            })) => j,
            _ => return Err(Status::invalid_argument("expected join")),
        };

        let hostname = join.hostname.clone();
        let machine_id = join.machine_id.clone();
        let (tx, rx) = mpsc::channel(32);
        tx.send(Ok(RunnerRequest {
            message: Some(runner_request::Message::Join(JoinResponse {
                machine_id: machine_id.clone(),
                max_concurrent_downloads: 6,
            })),
        }))
        .await
        .unwrap();

        self.state
            .machines
            .lock()
            .insert(hostname.clone(), (machine_id.clone(), tx));
        self.state.machine_notify.notify_waiters();

        let state = Arc::clone(&self.state);
        tokio::spawn(async move {
            while let Some(Ok(_)) = inbound.next().await {}
            let mut m = state.machines.lock();
            if m.get(&hostname).is_some_and(|(id, _)| *id == machine_id) {
                m.remove(&hostname);
            }
            drop(m);
            state.machine_notify.notify_waiters();
        });

        Ok(Response::new(Box::pin(ReceiverStream::new(rx))))
    }

    async fn build_log(
        &self,
        req: Request<Streaming<LogChunk>>,
    ) -> Result<Response<Empty>, Status> {
        let mut s = req.into_inner();
        while let Some(chunk) = s.next().await {
            let _ = chunk?;
        }
        Ok(Response::new(Empty {}))
    }

    async fn build_result(
        &self,
        req: Request<Streaming<AddToStoreRequest>>,
    ) -> Result<Response<Empty>, Status> {
        let mut s = req.into_inner();
        while let Some(msg) = s.next().await {
            let _ = msg?;
        }
        Ok(Response::new(Empty {}))
    }

    async fn build_step_update(&self, req: Request<StepUpdate>) -> Result<Response<Empty>, Status> {
        self.state.step_updates.lock().push(req.into_inner());
        Ok(Response::new(Empty {}))
    }

    async fn complete_build(
        &self,
        req: Request<BuildResultInfo>,
    ) -> Result<Response<Empty>, Status> {
        self.state.completions.lock().push(req.into_inner());
        self.state.completion_notify.notify_waiters();
        Ok(Response::new(Empty {}))
    }

    async fn fetch_requisites(
        &self,
        req: Request<StorePaths>,
    ) -> Result<Response<RequisitesResponse>, Status> {
        Ok(Response::new(RequisitesResponse {
            requisites: req.into_inner().paths,
        }))
    }

    async fn has_path(
        &self,
        _req: Request<StorePath>,
    ) -> Result<Response<HasPathResponse>, Status> {
        Ok(Response::new(HasPathResponse { has_path: true }))
    }

    async fn fetch_paths(
        &self,
        _req: Request<StorePaths>,
    ) -> Result<Response<Self::FetchPathsStream>, Status> {
        let (tx, rx) = mpsc::channel(4);
        tx.send(Ok(AddToStoreRequest {
            content: Some(add_to_store_request::Content::NarChunk(b"nar".to_vec())),
        }))
        .await
        .unwrap();
        Ok(Response::new(Box::pin(ReceiverStream::new(rx))))
    }

    async fn request_presigned_url(
        &self,
        _req: Request<PresignedUrlRequest>,
    ) -> Result<Response<PresignedUrlResponse>, Status> {
        Ok(Response::new(PresignedUrlResponse { inner: vec![] }))
    }

    async fn request_multipart_parts(
        &self,
        _req: Request<MultipartPartsRequest>,
    ) -> Result<Response<MultipartPartsResponse>, Status> {
        Ok(Response::new(MultipartPartsResponse { parts: vec![] }))
    }

    async fn notify_presigned_upload_complete(
        &self,
        _req: Request<PresignedUploadComplete>,
    ) -> Result<Response<Empty>, Status> {
        Ok(Response::new(Empty {}))
    }
}

async fn connect_unix_client(path: &Path) -> RunnerServiceClient<Channel> {
    let path = path.to_owned();
    let channel = Endpoint::from_static("http://[::]:50051")
        .connect_with_connector(tower::service_fn(move |_: tonic::transport::Uri| {
            let path = path.clone();
            async move {
                Ok::<_, std::io::Error>(hyper_util::rt::TokioIo::new(
                    UnixStream::connect(&path).await?,
                ))
            }
        }))
        .await
        .unwrap();
    RunnerServiceClient::new(channel)
}

fn spec(host_name: &str, systems: &[System]) -> BuildMachineSpec {
    serde_json::from_value(serde_json::json!({
        "hostName": host_name,
        "systems": systems,
        "pingInterval": 1,
    }))
    .unwrap()
}

fn sample_build(build_id: &str) -> BuildMessage {
    BuildMessage {
        build_id: build_id.to_string(),
        drv: Some(StorePath {
            path: "00000000000000000000000000000000-test.drv".to_string(),
        }),
        max_log_size: 1024,
        max_silent_time: 60,
        build_timeout: 300,
        max_output_size: 0,
        presigned_url_opts: None,
        resolved_drv: None,
    }
}

#[tokio::test]
async fn multi_machine_proxy_wakes_buffers_replays_and_honors_disable() {
    let dir = TempSocketDir::new();
    let qr_path = dir.path("qr.sock");
    let proxy_path = dir.path("px.sock");

    let qr_state = Arc::new(MockQueueRunnerState::default());
    let qr_listener = UnixListener::bind(&qr_path).unwrap();
    let qr_srv = MockQueueRunner {
        state: Arc::clone(&qr_state),
    };
    let h_qr = tokio::spawn(async move {
        let _ = tonic::transport::Server::builder()
            .add_service(RunnerServiceServer::new(qr_srv))
            .serve_with_incoming(UnixListenerStream::new(qr_listener))
            .await;
    });

    let mac: MacAddress = serde_json::from_str("\"60:3e:5f:4e:4e:bc\"").unwrap();
    let machines = vec![BuildMachine {
        spec: spec("enceladus", &[System::Aarch64Darwin]),
        vms: vec![spec("enceladus-linux-vm", &[System::Aarch64Linux])],
        mac_address: Some(mac),
    }];
    let store = Arc::new(Store::new(Duration::from_secs(60), machines.clone()));

    let proxy_listener = UnixListener::bind(&proxy_path).unwrap();
    let proxy = GrpcProxy::new(
        GrpcProxyConfig {
            upstream_addr: format!("unix://{}", qr_path.display()),
            allowed_ips: vec![],
            boot_timeout: Duration::from_secs(10),
            upstream_authorization_file: None,
            downstream_authorization_file: None,
            build_machines: machines,
        },
        Arc::clone(&store),
    )
    .await
    .unwrap();
    let supervisors = proxy.spawn_supervisors();
    let h_proxy = tokio::spawn(async move {
        let _ = proxy.run_unix(proxy_listener).await;
    });

    // Wait for both enceladus and enceladus-linux-vm slots to register with queue-runner
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let m = qr_state.machines.lock();
            if m.contains_key("enceladus") && m.contains_key("enceladus-linux-vm") {
                break;
            }
            drop(m);
            qr_state.machine_notify.notified().await;
        }
    })
    .await
    .expect("both slots registered with queue-runner");

    let (vm_upstream_id, vm_tx) = qr_state
        .machines
        .lock()
        .get("enceladus-linux-vm")
        .cloned()
        .unwrap();

    // Queue runner dispatches a build to the sleeping VM
    let build_id = Uuid::new_v4().to_string();
    vm_tx
        .send(Ok(RunnerRequest {
            message: Some(runner_request::Message::Build(sample_build(&build_id))),
        }))
        .await
        .unwrap();

    // Store should immediately mark VM wanted and schedule WoL for enceladus
    let mut sub = store.subscribe();
    tokio::time::timeout(Duration::from_secs(5), async {
        while store.wanted_for_host("enceladus").is_empty() {
            sub.changed().await.unwrap();
        }
    })
    .await
    .expect("VM marked wanted");

    assert_eq!(
        store.wanted_for_host("enceladus"),
        BTreeSet::from(["enceladus-linux-vm".to_string()])
    );
    assert_eq!(store.machines_to_wake(), vec![mac]);

    // Simulate enceladus waking and connecting over WS
    let handle = store.connect("enceladus", Instant::now()).unwrap();
    assert!(store.machines_to_wake().is_empty());

    // Simulate enceladus-linux-vm builder booting and connecting to proxy
    let mut vm_builder = connect_unix_client(&proxy_path).await;
    let vm_guest_id = Uuid::new_v4().to_string();
    let (tx, rx) = mpsc::channel(8);
    tx.send(BuilderRequest {
        message: Some(builder_request::Message::Join(JoinMessage {
            machine_id: vm_guest_id.clone(),
            systems: vec!["aarch64-linux".to_string()],
            hostname: "enceladus-linux-vm".to_string(),
            cpu_count: 8,
            bogomips: 1000.0,
            speed_factor: 1.0,
            max_jobs: 8,
            build_dir_avail_threshold: 10.0,
            store_avail_threshold: 10.0,
            load1_threshold: 8.0,
            cpu_psi_threshold: 75.0,
            mem_psi_threshold: 80.0,
            io_psi_threshold: None,
            total_mem: 8 * 1024 * 1024 * 1024,
            supported_features: vec![],
            mandatory_features: vec![],
            cgroups: true,
            substituters: vec![],
            use_substitutes: true,
            nix_version: "nix-test".to_string(),
        })),
    })
    .await
    .unwrap();

    let mut vm_stream = vm_builder
        .open_tunnel(ReceiverStream::new(rx))
        .await
        .unwrap()
        .into_inner();
    let _join = vm_stream.next().await.unwrap().unwrap();
    match vm_stream.next().await.unwrap().unwrap().message {
        Some(runner_request::Message::Build(b)) => assert_eq!(b.build_id, build_id),
        other => panic!("expected replayed build, got {other:?}"),
    }

    vm_builder
        .build_step_update(StepUpdate {
            build_id: build_id.clone(),
            machine_id: vm_guest_id.clone(),
            step_status: StepStatus::Building as i32,
        })
        .await
        .unwrap();

    vm_builder
        .complete_build(BuildResultInfo {
            build_id: build_id.clone(),
            machine_id: vm_guest_id.clone(),
            import_time_ms: 1,
            build_time_ms: 2,
            upload_time_ms: 3,
            result_state: BuildResultState::Success as i32,
            output_infos: HashMap::new(),
            error_msg: None,
        })
        .await
        .unwrap();

    // Machine ID rewritten and wanted cleared
    let completions = qr_state.completions.lock();
    assert_eq!(completions.len(), 1);
    assert_eq!(completions[0].machine_id, vm_upstream_id);
    drop(completions);
    assert!(store.wanted_for_host("enceladus").is_empty());

    // Disabling enceladus should unregister both enceladus and enceladus-linux-vm from queue-runner
    handle.set_enabled(false);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if qr_state.machines.lock().is_empty() {
                break;
            }
            qr_state.machine_notify.notified().await;
        }
    })
    .await
    .expect("both slots unregistered when disabled");

    for h in supervisors {
        h.abort();
    }
    h_proxy.abort();
    h_qr.abort();
}
