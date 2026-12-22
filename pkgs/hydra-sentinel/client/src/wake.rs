use crate::config::VmConfig;
use std::collections::BTreeSet;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::watch;

const PROBE_BYTE: [u8; 1] = [b'\n'];
const RECONNECT_DELAY: Duration = Duration::from_secs(2);
const STEADY_READ_TIMEOUT: Duration = Duration::from_secs(15);

/// Holds a persistent echo-keepalive TCP connection to `vm.wake_addr` (forwarded by vzvm
/// to the guest's vsock keepalive listener) whenever `enabled == true` and `wanted`
/// contains `vm.host_name`.
pub async fn run(
    vm: VmConfig,
    mut enabled_rx: watch::Receiver<bool>,
    mut wanted_rx: watch::Receiver<BTreeSet<String>>,
) {
    loop {
        if !is_wanted(&vm.host_name, &mut enabled_rx, &mut wanted_rx) {
            tokio::select! {
                r = enabled_rx.changed() => { if r.is_err() { return; } }
                r = wanted_rx.changed() => { if r.is_err() { return; } }
            }
            continue;
        }

        tracing::info!(
            vm = %vm.host_name,
            wake_addr = %vm.wake_addr,
            "Waking VM via keepalive TCP socket"
        );

        hold_while_wanted(&vm, &mut enabled_rx, &mut wanted_rx).await;

        tracing::info!(
            vm = %vm.host_name,
            wake_addr = %vm.wake_addr,
            "Released VM keepalive TCP socket"
        );
    }
}

fn is_wanted(
    vm_name: &str,
    enabled_rx: &mut watch::Receiver<bool>,
    wanted_rx: &mut watch::Receiver<BTreeSet<String>>,
) -> bool {
    *enabled_rx.borrow_and_update() && wanted_rx.borrow_and_update().contains(vm_name)
}

async fn hold_while_wanted(
    vm: &VmConfig,
    enabled_rx: &mut watch::Receiver<bool>,
    wanted_rx: &mut watch::Receiver<BTreeSet<String>>,
) {
    loop {
        if !is_wanted(&vm.host_name, enabled_rx, wanted_rx) {
            return;
        }

        let stream = tokio::select! {
            res = TcpStream::connect(vm.wake_addr) => match res {
                Ok(stream) => stream,
                Err(err) => {
                    tracing::warn!(
                        ?err,
                        vm = %vm.host_name,
                        wake_addr = %vm.wake_addr,
                        "Failed to connect to VM wake socket, retrying"
                    );
                    if !sleep_while_wanted(RECONNECT_DELAY, vm, enabled_rx, wanted_rx).await {
                        return;
                    }
                    continue;
                }
            },
            still_wanted = wait_until_unwanted(vm, enabled_rx, wanted_rx) => {
                if !still_wanted {
                    return;
                }
                continue;
            }
        };

        let _ = stream.set_nodelay(true);
        let still_wanted = drive_keepalive_stream(stream, vm, enabled_rx, wanted_rx).await;
        if !still_wanted {
            return;
        }

        tracing::warn!(
            vm = %vm.host_name,
            wake_addr = %vm.wake_addr,
            "VM keepalive socket dropped while still wanted; reconnecting"
        );
        if !sleep_while_wanted(RECONNECT_DELAY, vm, enabled_rx, wanted_rx).await {
            return;
        }
    }
}

async fn drive_keepalive_stream(
    mut stream: TcpStream,
    vm: &VmConfig,
    enabled_rx: &mut watch::Receiver<bool>,
    wanted_rx: &mut watch::Receiver<BTreeSet<String>>,
) -> bool {
    let initial_timeout = vm.boot_timeout.max(STEADY_READ_TIMEOUT);
    if !echo_once(&mut stream, initial_timeout, vm, enabled_rx, wanted_rx).await {
        return is_wanted(&vm.host_name, enabled_rx, wanted_rx);
    }
    tracing::info!(
        vm = %vm.host_name,
        wake_addr = %vm.wake_addr,
        "VM keepalive socket ready (initial echo received)"
    );

    let mut interval = tokio::time::interval(vm.wake_ping_interval);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    interval.tick().await;

    loop {
        tokio::select! {
            _ = interval.tick() => {
                if !echo_once(&mut stream, STEADY_READ_TIMEOUT, vm, enabled_rx, wanted_rx).await {
                    return is_wanted(&vm.host_name, enabled_rx, wanted_rx);
                }
            }
            still_wanted = wait_until_unwanted(vm, enabled_rx, wanted_rx) => {
                if !still_wanted {
                    return false;
                }
            }
        }
    }
}

async fn echo_once(
    stream: &mut TcpStream,
    timeout: Duration,
    vm: &VmConfig,
    enabled_rx: &mut watch::Receiver<bool>,
    wanted_rx: &mut watch::Receiver<BTreeSet<String>>,
) -> bool {
    let io_fut = async {
        stream.write_all(&PROBE_BYTE).await?;
        let mut buf = [0u8; 1];
        stream.read_exact(&mut buf).await?;
        Ok::<(), std::io::Error>(())
    };

    tokio::select! {
        res = tokio::time::timeout(timeout, io_fut) => {
            match res {
                Ok(Ok(())) => true,
                Ok(Err(err)) => {
                    tracing::debug!(?err, vm = %vm.host_name, "VM keepalive echo failed");
                    false
                }
                Err(_) => {
                    tracing::warn!(?timeout, vm = %vm.host_name, "VM keepalive echo timed out");
                    false
                }
            }
        }
        still_wanted = wait_until_unwanted(vm, enabled_rx, wanted_rx) => still_wanted,
    }
}

async fn sleep_while_wanted(
    delay: Duration,
    vm: &VmConfig,
    enabled_rx: &mut watch::Receiver<bool>,
    wanted_rx: &mut watch::Receiver<BTreeSet<String>>,
) -> bool {
    tokio::select! {
        _ = tokio::time::sleep(delay) => is_wanted(&vm.host_name, enabled_rx, wanted_rx),
        still_wanted = wait_until_unwanted(vm, enabled_rx, wanted_rx) => still_wanted,
    }
}

async fn wait_until_unwanted(
    vm: &VmConfig,
    enabled_rx: &mut watch::Receiver<bool>,
    wanted_rx: &mut watch::Receiver<BTreeSet<String>>,
) -> bool {
    loop {
        let enabled = *enabled_rx.borrow_and_update();
        if !enabled {
            // Drop immediately when disabled
            return false;
        }
        if wanted_rx.borrow_and_update().contains(&vm.host_name) {
            tokio::select! {
                r = enabled_rx.changed() => { if r.is_err() { return false; } }
                r = wanted_rx.changed() => { if r.is_err() { return false; } }
            }
            continue;
        }

        if vm.idle_grace.is_zero() {
            return false;
        }

        tokio::select! {
            _ = tokio::time::sleep(vm.idle_grace) => {
                if !is_wanted(&vm.host_name, enabled_rx, wanted_rx) {
                    return false;
                }
            }
            r = enabled_rx.changed() => {
                if r.is_err() || !*enabled_rx.borrow_and_update() {
                    return false;
                }
            }
            r = wanted_rx.changed() => {
                if r.is_err() {
                    return false;
                }
                if is_wanted(&vm.host_name, enabled_rx, wanted_rx) {
                    return true;
                }
            }
        }
    }
}
