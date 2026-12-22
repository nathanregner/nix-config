use futures_util::Stream;
use hydra_sentinel::{
    config::{Config, VmConfig, WakeTarget},
    grpc::{ConnectionState, GrpcProxy, ProxyState},
    proto::{
        AbortMessage, AddToStoreRequest, BuildMessage, BuildResultInfo, BuildResultState,
        BuilderRequest, Empty, HasPathResponse, JoinMessage, JoinResponse, LogChunk,
        MultipartPartsRequest, MultipartPartsResponse, PROTO_API_VERSION, PresignedUploadComplete,
        PresignedUrlRequest, PresignedUrlResponse, RequisitesResponse, RunnerRequest, StepStatus,
        StepUpdate, VersionCheckRequest, VersionCheckResponse, add_to_store_request,
        builder_request,
        nix::store::v1::{StorePath, StorePaths},
        runner_request,
        runner_service_client::RunnerServiceClient,
        runner_service_server::{RunnerService, RunnerServiceServer},
    },
    wake,
};
use parking_lot::Mutex;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Notify, mpsc, watch};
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
        let dir = std::env::temp_dir().join(format!("p-{short}"));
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

fn sample_join(hostname: &str, machine_id: &str, systems: &[&str]) -> JoinMessage {
    JoinMessage {
        machine_id: machine_id.to_string(),
        systems: systems.iter().map(|s| s.to_string()).collect(),
        hostname: hostname.to_string(),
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
    }
}

#[tokio::test]
async fn vm_wake_buffer_replay_and_passthrough_keepawake_and_disable() {
    let dir = TempSocketDir::new();
    let qr_path = dir.path("u.sock");
    let proxy_path = dir.path("p.sock");
    let wake_path = dir.path("w.sock");

    // Mock upstream hydra-queue-runner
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

    // Mock vzvm vsock echo keepalive socket
    let active_wake_conns = Arc::new(AtomicUsize::new(0));
    let wake_notify = Arc::new(Notify::new());
    let wake_listener = UnixListener::bind(&wake_path).unwrap();
    let h_wake_srv = {
        let active_wake_conns = Arc::clone(&active_wake_conns);
        let wake_notify = Arc::clone(&wake_notify);
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = wake_listener.accept().await {
                active_wake_conns.fetch_add(1, Ordering::SeqCst);
                wake_notify.notify_waiters();
                let active = Arc::clone(&active_wake_conns);
                let notify = Arc::clone(&wake_notify);
                tokio::spawn(async move {
                    let mut buf = [0u8; 16];
                    while let Ok(n) = stream.read(&mut buf).await {
                        if n == 0 || stream.write_all(&buf[..n]).await.is_err() {
                            break;
                        }
                    }
                    active.fetch_sub(1, Ordering::SeqCst);
                    notify.notify_waiters();
                });
            }
        })
    };

    let vm: VmConfig = serde_json::from_value(serde_json::json!({
        "hostName": "enceladus-linux-vm",
        "systems": ["aarch64-linux"],
        "wakeAddr": format!("unix://{}", wake_path.display()),
        "maxJobs": 8,
        "cpuCount": 8,
    }))
    .unwrap();
    assert_eq!(vm.wake_addr, WakeTarget::Unix(wake_path.clone()));

    let config = Config {
        queue_runner_addr: format!("unix://{}", qr_path.display()),
        listen_addr: "127.0.0.1:0".parse().unwrap(),
        allowed_ips: vec![],
        boot_timeout: Duration::from_secs(10),
        upstream_authorization_file: None,
        downstream_authorization_file: None,
        builder: None,
        vms: vec![vm.clone()],
    };

    let (conn_tx, mut conn_rx) = watch::channel(ConnectionState::Disconnected);
    let (wanted_tx, wanted_rx) = watch::channel(BTreeSet::new());
    let (enabled_tx, enabled_rx) = watch::channel(true);

    let state = ProxyState::new(conn_tx, wanted_tx);
    let proxy = GrpcProxy::new(&config, state, enabled_rx.clone())
        .await
        .unwrap();
    let supervisors = proxy.spawn_supervisors();
    let proxy_listener = UnixListener::bind(&proxy_path).unwrap();
    let h_proxy = tokio::spawn(async move {
        let _ = proxy.run_unix(proxy_listener).await;
    });
    let h_wake = tokio::spawn(wake::run(
        vm,
        config.boot_timeout,
        enabled_rx.clone(),
        wanted_rx,
    ));

    // 1. Wait for VM standby slot to register with queue-runner -> Connected { keep_awake: false }
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if qr_state.machines.lock().contains_key("enceladus-linux-vm")
                && *conn_rx.borrow() == (ConnectionState::Connected { keep_awake: false })
            {
                break;
            }
            tokio::select! {
                _ = qr_state.machine_notify.notified() => {}
                _ = conn_rx.changed() => {}
            }
        }
    })
    .await
    .expect("VM slot registered with queue-runner");

    assert_eq!(active_wake_conns.load(Ordering::SeqCst), 0);

    // 2. Dispatch a build to sleeping VM -> wakes echo socket & requests keepawake
    let (vm_upstream_id, vm_tx) = qr_state
        .machines
        .lock()
        .get("enceladus-linux-vm")
        .cloned()
        .unwrap();
    let vm_build_id = Uuid::new_v4().to_string();
    vm_tx
        .send(Ok(RunnerRequest {
            message: Some(runner_request::Message::Build(sample_build(&vm_build_id))),
        }))
        .await
        .unwrap();

    tokio::time::timeout(Duration::from_secs(5), async {
        while active_wake_conns.load(Ordering::SeqCst) == 0 {
            wake_notify.notified().await;
        }
    })
    .await
    .expect("wake socket opened");
    assert_eq!(
        *conn_rx.borrow(),
        ConnectionState::Connected { keep_awake: true }
    );

    // 3. VM builder connects -> buffered build replayed, RPCs rewritten & proxied, wake released on complete
    let mut vm_client = connect_unix_client(&proxy_path).await;
    let vm_guest_id = Uuid::new_v4().to_string();
    let (vtx, vrx) = mpsc::channel(8);
    vtx.send(BuilderRequest {
        message: Some(builder_request::Message::Join(sample_join(
            "enceladus-linux-vm",
            &vm_guest_id,
            &["aarch64-linux"],
        ))),
    })
    .await
    .unwrap();

    let mut vm_stream = vm_client
        .open_tunnel(ReceiverStream::new(vrx))
        .await
        .unwrap()
        .into_inner();
    let _join = vm_stream.next().await.unwrap().unwrap();
    match vm_stream.next().await.unwrap().unwrap().message {
        Some(runner_request::Message::Build(b)) => assert_eq!(b.build_id, vm_build_id),
        other => panic!("expected replayed build, got {other:?}"),
    }

    vm_client
        .build_step_update(StepUpdate {
            build_id: vm_build_id.clone(),
            machine_id: vm_guest_id.clone(),
            step_status: StepStatus::Building as i32,
        })
        .await
        .unwrap();

    vm_client
        .complete_build(BuildResultInfo {
            build_id: vm_build_id.clone(),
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

    assert_eq!(qr_state.completions.lock()[0].machine_id, vm_upstream_id);

    tokio::time::timeout(Duration::from_secs(5), async {
        while active_wake_conns.load(Ordering::SeqCst) != 0 {
            wake_notify.notified().await;
        }
    })
    .await
    .expect("wake socket released after build finished");
    assert_eq!(
        *conn_rx.borrow(),
        ConnectionState::Connected { keep_awake: false }
    );

    // 4. Local host builder connects via transparent pass-through -> snoops builds for keepawake
    let mut local_client = connect_unix_client(&proxy_path).await;
    let local_id = Uuid::new_v4().to_string();
    let (ltx, lrx) = mpsc::channel(8);
    ltx.send(BuilderRequest {
        message: Some(builder_request::Message::Join(sample_join(
            "enceladus",
            &local_id,
            &["aarch64-darwin"],
        ))),
    })
    .await
    .unwrap();

    let mut local_stream = local_client
        .open_tunnel(ReceiverStream::new(lrx))
        .await
        .unwrap()
        .into_inner();
    let _local_join = local_stream.next().await.unwrap().unwrap();

    let (_, local_tx) = qr_state.machines.lock().get("enceladus").cloned().unwrap();
    let local_build_id = Uuid::new_v4().to_string();
    local_tx
        .send(Ok(RunnerRequest {
            message: Some(runner_request::Message::Build(sample_build(
                &local_build_id,
            ))),
        }))
        .await
        .unwrap();

    match local_stream.next().await.unwrap().unwrap().message {
        Some(runner_request::Message::Build(b)) => assert_eq!(b.build_id, local_build_id),
        other => panic!("expected pass-through build, got {other:?}"),
    }
    assert_eq!(
        *conn_rx.borrow(),
        ConnectionState::Connected { keep_awake: true }
    );

    local_tx
        .send(Ok(RunnerRequest {
            message: Some(runner_request::Message::Abort(AbortMessage {
                build_id: local_build_id,
            })),
        }))
        .await
        .unwrap();
    let _abort = local_stream.next().await.unwrap().unwrap();
    assert_eq!(
        *conn_rx.borrow(),
        ConnectionState::Connected { keep_awake: false }
    );

    // 5. Disabling tray immediately unregisters BOTH the VM slot and local pass-through builder
    enabled_tx.send(false).unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if qr_state.machines.lock().is_empty()
                && *conn_rx.borrow() == ConnectionState::Disconnected
            {
                break;
            }
            tokio::select! {
                _ = qr_state.machine_notify.notified() => {}
                _ = conn_rx.changed() => {}
            }
        }
    })
    .await
    .expect("all slots and pass-through builders unregistered when disabled");

    for h in supervisors {
        h.abort();
    }
    h_wake.abort();
    h_proxy.abort();
    h_wake_srv.abort();
    h_qr.abort();
}

#[tokio::test]
async fn vm_boot_timeout_and_abort_while_waking_release_wake_socket() {
    let dir = TempSocketDir::new();
    let qr_path = dir.path("u.sock");
    let proxy_path = dir.path("p.sock");
    let wake_path = dir.path("w.sock");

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

    let active_wake_conns = Arc::new(AtomicUsize::new(0));
    let wake_notify = Arc::new(Notify::new());
    let wake_listener = UnixListener::bind(&wake_path).unwrap();
    let h_wake_srv = {
        let active_wake_conns = Arc::clone(&active_wake_conns);
        let wake_notify = Arc::clone(&wake_notify);
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = wake_listener.accept().await {
                active_wake_conns.fetch_add(1, Ordering::SeqCst);
                wake_notify.notify_waiters();
                let active = Arc::clone(&active_wake_conns);
                let notify = Arc::clone(&wake_notify);
                tokio::spawn(async move {
                    let mut buf = [0u8; 16];
                    while let Ok(n) = stream.read(&mut buf).await {
                        if n == 0 || stream.write_all(&buf[..n]).await.is_err() {
                            break;
                        }
                    }
                    active.fetch_sub(1, Ordering::SeqCst);
                    notify.notify_waiters();
                });
            }
        })
    };

    let vm: VmConfig = serde_json::from_value(serde_json::json!({
        "hostName": "enceladus-linux-vm",
        "systems": ["aarch64-linux"],
        "wakeAddr": format!("unix://{}", wake_path.display()),
        "bootTimeout": "250ms",
    }))
    .unwrap();

    let config = Config {
        queue_runner_addr: format!("unix://{}", qr_path.display()),
        listen_addr: "127.0.0.1:0".parse().unwrap(),
        allowed_ips: vec![],
        boot_timeout: Duration::from_secs(10),
        upstream_authorization_file: None,
        downstream_authorization_file: None,
        builder: None,
        vms: vec![vm.clone()],
    };

    let (conn_tx, _conn_rx) = watch::channel(ConnectionState::Disconnected);
    let (wanted_tx, wanted_rx) = watch::channel(BTreeSet::new());
    let (_enabled_tx, enabled_rx) = watch::channel(true);

    let state = ProxyState::new(conn_tx, wanted_tx);
    let proxy = GrpcProxy::new(&config, state, enabled_rx.clone())
        .await
        .unwrap();
    let supervisors = proxy.spawn_supervisors();
    let proxy_listener = UnixListener::bind(&proxy_path).unwrap();
    let h_proxy = tokio::spawn(async move {
        let _ = proxy.run_unix(proxy_listener).await;
    });
    let h_wake = tokio::spawn(wake::run(
        vm,
        config.boot_timeout,
        enabled_rx,
        wanted_rx,
    ));

    tokio::time::timeout(Duration::from_secs(5), async {
        while !qr_state.machines.lock().contains_key("enceladus-linux-vm") {
            qr_state.machine_notify.notified().await;
        }
    })
    .await
    .expect("VM slot registered");

    let (_, vm_tx) = qr_state
        .machines
        .lock()
        .get("enceladus-linux-vm")
        .cloned()
        .unwrap();

    // Case A: Abort while waking releases wake socket immediately without TransientFailure
    let abort_id = Uuid::new_v4().to_string();
    vm_tx
        .send(Ok(RunnerRequest {
            message: Some(runner_request::Message::Build(sample_build(&abort_id))),
        }))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while active_wake_conns.load(Ordering::SeqCst) == 0 {
            wake_notify.notified().await;
        }
    })
    .await
    .expect("wake opened for abort test");

    vm_tx
        .send(Ok(RunnerRequest {
            message: Some(runner_request::Message::Abort(AbortMessage {
                build_id: abort_id,
            })),
        }))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while active_wake_conns.load(Ordering::SeqCst) != 0 {
            wake_notify.notified().await;
        }
    })
    .await
    .expect("wake released after abort");
    assert!(qr_state.completions.lock().is_empty());

    // Case B: Boot timeout reports TransientFailure and releases wake socket
    let timeout_id = Uuid::new_v4().to_string();
    vm_tx
        .send(Ok(RunnerRequest {
            message: Some(runner_request::Message::Build(sample_build(&timeout_id))),
        }))
        .await
        .unwrap();

    tokio::time::timeout(Duration::from_secs(5), async {
        while qr_state.completions.lock().is_empty() {
            qr_state.completion_notify.notified().await;
        }
    })
    .await
    .expect("boot timeout completion reported");

    {
        let completions = qr_state.completions.lock();
        assert_eq!(completions.len(), 1);
        assert_eq!(completions[0].build_id, timeout_id);
        assert_eq!(
            completions[0].result_state,
            BuildResultState::TransientFailure as i32
        );
    }

    tokio::time::timeout(Duration::from_secs(5), async {
        while active_wake_conns.load(Ordering::SeqCst) != 0 {
            wake_notify.notified().await;
        }
    })
    .await
    .expect("wake released after boot timeout");

    for h in supervisors {
        h.abort();
    }
    h_wake.abort();
    h_proxy.abort();
    h_wake_srv.abort();
    h_qr.abort();
}
