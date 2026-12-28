use super::{wait_disabled, Defer, OpenTunnelStream, ProxyState, UpstreamClient};
use crate::config::VmConfig;
use crate::proto::{
    builder_request, runner_request, AbortMessage, BuildMessage, BuildResultInfo, BuildResultState,
    BuilderRequest, ConfigUpdate, JoinResponse, PingMessage, RunnerRequest, StepStatus, StepUpdate,
    VersionCheckRequest, PROTO_API_VERSION,
};
use anyhow::{bail, Context};
use backon::{ExponentialBuilder, Retryable};
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::AbortHandle;
use tokio_stream::StreamExt;
use tonic::{Request, Response, Status, Streaming};
use uuid::Uuid;

const UPSTREAM_PING_INTERVAL: Duration = Duration::from_secs(10);
const DEFAULT_STORE_DIR: &str = "/nix/store";
const RETRY_MIN_DELAY: Duration = Duration::from_secs(3);
const RETRY_MAX_DELAY: Duration = Duration::from_secs(60);

struct GuestSession {
    machine_id: String,
    outbound_tx: mpsc::Sender<Result<RunnerRequest, Status>>,
    latest_ping: Option<PingMessage>,
}

struct SlotInner {
    upstream_machine_id: Option<Uuid>,
    max_concurrent_downloads: u32,
    guest: Option<GuestSession>,
    pending_builds: HashMap<String, BuildMessage>,
    active_builds: HashSet<String>,
    boot_timer: Option<AbortHandle>,
}

impl SlotInner {
    fn has_builds(&self) -> bool {
        !self.pending_builds.is_empty() || !self.active_builds.is_empty()
    }

    fn abort_boot_timer(&mut self) {
        if let Some(handle) = self.boot_timer.take() {
            handle.abort();
        }
    }
}

pub(super) struct MachineSlot {
    vm: VmConfig,
    boot_timeout: Duration,
    upstream: UpstreamClient,
    state: Arc<ProxyState>,
    inner: Mutex<SlotInner>,
}

impl MachineSlot {
    pub(super) fn new(
        vm: VmConfig,
        boot_timeout: Duration,
        upstream: UpstreamClient,
        state: Arc<ProxyState>,
    ) -> Arc<Self> {
        Arc::new(Self {
            vm,
            boot_timeout,
            upstream,
            state,
            inner: Mutex::new(SlotInner {
                upstream_machine_id: None,
                max_concurrent_downloads: 5,
                guest: None,
                pending_builds: HashMap::new(),
                active_builds: HashSet::new(),
                boot_timer: None,
            }),
        })
    }

    pub(super) fn host_name(&self) -> &str {
        &self.vm.host_name
    }

    pub(super) fn upstream_machine_id(&self) -> Result<Uuid, Status> {
        self.inner
            .lock()
            .upstream_machine_id
            .ok_or_else(|| Status::unavailable("Upstream queue-runner is not connected"))
    }

    fn with_inner<R>(&self, f: impl FnOnce(&mut SlotInner) -> R) -> R {
        let (ret, wanted) = {
            let mut inner = self.inner.lock();
            let ret = f(&mut inner);
            (ret, inner.has_builds())
        };
        self.state.set_vm_wanted(&self.vm.host_name, wanted);
        ret
    }

    pub(super) async fn supervise(self: Arc<Self>, mut enabled_rx: watch::Receiver<bool>) {
        let retry = ExponentialBuilder::default()
            .with_min_delay(RETRY_MIN_DELAY)
            .with_max_delay(RETRY_MAX_DELAY)
            .with_jitter()
            .without_max_times();
        let host = &self.vm.host_name;

        loop {
            if !*enabled_rx.borrow_and_update() {
                tracing::debug!(%host, "Disabled; VM slot standby tunnel paused");
                if enabled_rx.changed().await.is_err() {
                    return;
                }
                continue;
            }

            tracing::info!(%host, systems = ?self.vm.systems, "Advertising VM slot to hydra-queue-runner");

            tokio::select! {
                () = wait_disabled(&mut enabled_rx) => {
                    tracing::info!(%host, "Disabled; closing VM slot upstream tunnel");
                }
                () = async {
                    loop {
                        let res = (|| self.run_once())
                            .retry(&retry)
                            .notify(|err, dur| {
                                tracing::warn!(%host, ?err, retry_in = ?dur, "VM slot upstream tunnel failed; retrying");
                            })
                            .await;
                        if let Err(err) = res {
                            tracing::error!(%host, ?err, "VM slot upstream loop failed");
                        } else {
                            tracing::warn!(%host, "VM slot upstream tunnel ended cleanly; reconnecting");
                        }
                        tokio::time::sleep(RETRY_MIN_DELAY).await;
                    }
                } => {}
            }
        }
    }

    async fn run_once(self: &Arc<Self>) -> anyhow::Result<()> {
        let mut client = self.upstream.clone();
        let machine_id = Uuid::new_v4();

        let version_resp = client
            .check_version(Request::new(VersionCheckRequest {
                version: PROTO_API_VERSION.to_string(),
                machine_id: machine_id.to_string(),
                hostname: self.vm.host_name.clone(),
                store_dir: DEFAULT_STORE_DIR.to_string(),
            }))
            .await
            .context("CheckVersion RPC failed")?
            .into_inner();

        if !version_resp.compatible {
            bail!(
                "incompatible protocol version for {}: sentinel={}, queue-runner={}",
                self.vm.host_name,
                PROTO_API_VERSION,
                version_resp.server_version
            );
        }

        let (cancel_tx, mut cancel_rx) = oneshot::channel::<()>();
        {
            let mut inner = self.inner.lock();
            inner.upstream_machine_id = Some(machine_id);
            inner.max_concurrent_downloads = 5;
        }
        let slot = Arc::clone(self);
        let _guard = Defer::new(move || {
            drop(cancel_tx);
            slot.on_upstream_disconnected(machine_id);
        });

        let join_msg = self.vm.to_join_message(machine_id)?;
        let ping_slot = Arc::clone(self);
        let outbound = async_stream::stream! {
            yield BuilderRequest { message: Some(builder_request::Message::Join(join_msg)) };
            let mut interval = tokio::time::interval(UPSTREAM_PING_INTERVAL);
            loop {
                tokio::select! {
                    _ = &mut cancel_rx => break,
                    _ = interval.tick() => {
                        yield BuilderRequest {
                            message: Some(builder_request::Message::Ping(
                                ping_slot.build_upstream_ping(machine_id),
                            )),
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

        while let Some(item) = inbound.next().await {
            let Some(msg) = item.context("upstream OpenTunnel stream error")?.message else {
                continue;
            };
            match msg {
                runner_request::Message::Join(j) => {
                    tracing::info!(
                        vm = %self.vm.host_name,
                        machine_id = %j.machine_id,
                        max_concurrent_downloads = j.max_concurrent_downloads,
                        "Registered VM slot with hydra-queue-runner"
                    );
                    self.state.set_connected(&self.vm.host_name, true);
                    self.set_max_concurrent_downloads(j.max_concurrent_downloads);
                }
                runner_request::Message::ConfigUpdate(c) => {
                    self.set_max_concurrent_downloads(c.max_concurrent_downloads);
                }
                runner_request::Message::Ping(_) => {}
                runner_request::Message::Build(b) => self.on_upstream_build(b),
                runner_request::Message::Abort(a) => self.on_upstream_abort(a),
            }
        }

        Ok(())
    }

    pub(super) fn open_guest_tunnel(
        self: Arc<Self>,
        guest_machine_id: String,
        mut inbound: Streaming<BuilderRequest>,
        vm_machine_ids: Arc<Mutex<HashMap<String, Arc<MachineSlot>>>>,
    ) -> Result<Response<OpenTunnelStream>, Status> {
        let _ = self.upstream_machine_id()?;

        let (outbound_tx, mut outbound_rx) = mpsc::channel::<Result<RunnerRequest, Status>>(128);
        let (max_downloads, pending_builds) = self.with_inner(|inner| {
            inner.abort_boot_timer();
            let pending: Vec<BuildMessage> = inner.pending_builds.drain().map(|(_, m)| m).collect();
            for build in &pending {
                inner.active_builds.insert(build.build_id.clone());
            }
            inner.guest = Some(GuestSession {
                machine_id: guest_machine_id.clone(),
                outbound_tx,
                latest_ping: None,
            });
            (inner.max_concurrent_downloads, pending)
        });

        vm_machine_ids
            .lock()
            .insert(guest_machine_id.clone(), Arc::clone(&self));

        tracing::info!(
            vm = %self.vm.host_name,
            replayed_builds = pending_builds.len(),
            "VM builder connected to proxy slot"
        );

        let cleanup_slot = Arc::clone(&self);
        let cleanup_id = guest_machine_id.clone();
        let guard = Defer::new(move || {
            cleanup_slot.on_guest_disconnected(&cleanup_id);
            vm_machine_ids.lock().remove(&cleanup_id);
        });

        let outbound = async_stream::stream! {
            let _guard = guard;

            yield Ok(RunnerRequest {
                message: Some(runner_request::Message::Join(JoinResponse {
                    machine_id: guest_machine_id.clone(),
                    max_concurrent_downloads: max_downloads,
                })),
            });

            for build in pending_builds {
                tracing::info!(vm = %self.vm.host_name, build_id = %build.build_id, "Replaying buffered build");
                yield Ok(RunnerRequest {
                    message: Some(runner_request::Message::Build(build)),
                });
            }

            loop {
                tokio::select! {
                    msg = outbound_rx.recv() => match msg {
                        Some(req) => yield req,
                        None => break,
                    },
                    msg = inbound.next() => match msg {
                        Some(Ok(BuilderRequest { message })) => match message {
                            Some(builder_request::Message::Ping(p)) => {
                                let mut inner = self.inner.lock();
                                if let Some(guest) = inner.guest.as_mut() {
                                    if guest.machine_id == guest_machine_id {
                                        guest.latest_ping = Some(p);
                                    }
                                }
                            }
                            Some(builder_request::Message::Join(_)) | None => {}
                        },
                        Some(Err(err)) => {
                            tracing::debug!(vm = %self.vm.host_name, ?err, "VM builder tunnel stream error");
                            break;
                        }
                        None => break,
                    }
                }
            }
        };

        Ok(Response::new(Box::pin(outbound) as OpenTunnelStream))
    }

    pub(super) fn on_build_completed(&self, build_id: &str) {
        self.with_inner(|inner| {
            inner.pending_builds.remove(build_id);
            inner.active_builds.remove(build_id);
        });
    }

    fn set_max_concurrent_downloads(&self, max_concurrent_downloads: u32) {
        let guest_tx = {
            let mut inner = self.inner.lock();
            inner.max_concurrent_downloads = max_concurrent_downloads;
            inner.guest.as_ref().map(|g| g.outbound_tx.clone())
        };
        if let Some(tx) = guest_tx {
            let _ = tx.try_send(Ok(RunnerRequest {
                message: Some(runner_request::Message::ConfigUpdate(ConfigUpdate {
                    max_concurrent_downloads,
                })),
            }));
        }
    }

    fn on_upstream_disconnected(&self, machine_id: Uuid) {
        let changed = self.with_inner(|inner| {
            if inner.upstream_machine_id != Some(machine_id) {
                return false;
            }
            inner.upstream_machine_id = None;
            inner.abort_boot_timer();
            inner.pending_builds.clear();
            inner.active_builds.clear();
            inner.guest = None;
            true
        });
        if changed {
            self.state.set_connected(&self.vm.host_name, false);
        }
    }

    fn on_upstream_build(self: &Arc<Self>, msg: BuildMessage) {
        let build_id = msg.build_id.clone();
        let notify_connecting = self.with_inner(|inner| {
            if let Some(guest) = inner.guest.as_ref() {
                let req = RunnerRequest {
                    message: Some(runner_request::Message::Build(msg.clone())),
                };
                match guest.outbound_tx.try_send(Ok(req)) {
                    Ok(()) => {
                        tracing::info!(vm = %self.vm.host_name, %build_id, "Forwarded build to VM builder");
                        inner.active_builds.insert(build_id.clone());
                        return None;
                    }
                    Err(err) => {
                        tracing::warn!(vm = %self.vm.host_name, %build_id, ?err, "VM tunnel send failed; buffering build");
                        inner.guest = None;
                    }
                }
            }

            tracing::info!(vm = %self.vm.host_name, %build_id, "VM offline; buffering build and requesting wake");
            inner.pending_builds.insert(build_id.clone(), msg);

            if inner.boot_timer.is_none() {
                let slot = Arc::clone(self);
                let timeout = self.boot_timeout;
                inner.boot_timer = Some(
                    tokio::spawn(async move {
                        tokio::time::sleep(timeout).await;
                        slot.on_boot_timeout().await;
                    })
                    .abort_handle(),
                );
            }

            inner.upstream_machine_id
        });

        if let Some(upstream_id) = notify_connecting {
            let mut client = self.upstream.clone();
            tokio::spawn(async move {
                let _ = client
                    .build_step_update(StepUpdate {
                        build_id,
                        machine_id: upstream_id.to_string(),
                        step_status: StepStatus::Connecting as i32,
                    })
                    .await;
            });
        }
    }

    fn on_upstream_abort(&self, msg: AbortMessage) {
        let build_id = msg.build_id.clone();
        let forward_tx = self.with_inner(|inner| {
            if inner.pending_builds.remove(&build_id).is_some() {
                tracing::info!(vm = %self.vm.host_name, %build_id, "Aborted pending build before VM connected");
                if inner.pending_builds.is_empty() {
                    inner.abort_boot_timer();
                }
                return None;
            }
            inner.active_builds.remove(&build_id);
            inner.guest.as_ref().map(|g| g.outbound_tx.clone())
        });

        if let Some(tx) = forward_tx {
            tracing::info!(vm = %self.vm.host_name, %build_id, "Forwarding abort to VM builder");
            let _ = tx.try_send(Ok(RunnerRequest {
                message: Some(runner_request::Message::Abort(msg)),
            }));
        }
    }

    fn on_guest_disconnected(&self, guest_machine_id: &str) {
        let Some((orphaned, upstream_id)) = self.with_inner(|inner| {
            if !inner
                .guest
                .as_ref()
                .is_some_and(|g| g.machine_id == guest_machine_id)
            {
                return None;
            }
            inner.guest = None;
            let orphaned: Vec<String> = inner.active_builds.drain().collect();
            Some((orphaned, inner.upstream_machine_id))
        }) else {
            return;
        };

        if orphaned.is_empty() {
            tracing::info!(vm = %self.vm.host_name, "VM builder disconnected cleanly (idle)");
            return;
        }

        tracing::warn!(
            vm = %self.vm.host_name,
            orphaned_count = orphaned.len(),
            "VM builder disconnected with active builds; reporting transient failure"
        );
        if let Some(upstream_id) = upstream_id {
            tokio::spawn(report_transient_failures(
                self.upstream.clone(),
                upstream_id,
                orphaned,
                "VM builder disconnected unexpectedly during build",
            ));
        }
    }

    fn build_upstream_ping(&self, upstream_machine_id: Uuid) -> PingMessage {
        if let Some(mut ping) = self
            .inner
            .lock()
            .guest
            .as_ref()
            .and_then(|g| g.latest_ping.clone())
        {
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
        let Some((timed_out, upstream_id)) = self.with_inner(|inner| {
            inner.boot_timer = None;
            if inner.guest.is_some() || inner.pending_builds.is_empty() {
                return None;
            }
            let timed_out: Vec<String> = inner.pending_builds.drain().map(|(id, _)| id).collect();
            Some((timed_out, inner.upstream_machine_id))
        }) else {
            return;
        };

        tracing::error!(
            vm = %self.vm.host_name,
            count = timed_out.len(),
            boot_timeout = ?self.boot_timeout,
            "Timed out waiting for VM builder; failing buffered builds as transient"
        );
        if let Some(upstream_id) = upstream_id {
            report_transient_failures(
                self.upstream.clone(),
                upstream_id,
                timed_out,
                "Timed out waiting for VM builder to wake",
            )
            .await;
        }
    }
}

async fn report_transient_failures(
    mut client: UpstreamClient,
    machine_id: Uuid,
    build_ids: Vec<String>,
    error_msg: &'static str,
) {
    for build_id in build_ids {
        let info = BuildResultInfo {
            build_id: build_id.clone(),
            machine_id: machine_id.to_string(),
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
