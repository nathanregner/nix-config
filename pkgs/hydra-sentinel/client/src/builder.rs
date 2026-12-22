use crate::config::BuilderConfig;
use std::collections::BTreeSet;
use std::time::Duration;
use tokio::process::{Child, Command};
use tokio::sync::watch;

const RESPAWN_DELAY: Duration = Duration::from_secs(2);
const GRACEFUL_STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// Spawns and supervises the local `hydra-builder` process on demand whenever
/// `enabled == true` and `wanted` contains `host_name`.
///
/// - When `enabled` flips to `false`, the child is terminated immediately (SIGTERM -> SIGKILL).
/// - When `wanted` drains while still `enabled`, the child stays warm for `config.idle_timeout`
///   before being terminated gracefully.
pub async fn run(
    host_name: String,
    config: BuilderConfig,
    mut enabled_rx: watch::Receiver<bool>,
    mut wanted_rx: watch::Receiver<BTreeSet<String>>,
) {
    let mut child: Option<Child> = None;

    loop {
        let enabled = *enabled_rx.borrow_and_update();
        let wanted = wanted_rx.borrow_and_update().contains(&host_name);

        if enabled && wanted {
            if child.is_none() {
                match spawn_builder(&config) {
                    Ok(c) => {
                        tracing::info!(
                            cmd = %config.command,
                            pid = c.id(),
                            "Spawned local hydra-builder"
                        );
                        child = Some(c);
                    }
                    Err(err) => {
                        tracing::error!(?err, cmd = %config.command, "Failed to spawn hydra-builder");
                        tokio::select! {
                            _ = tokio::time::sleep(RESPAWN_DELAY) => {}
                            r = enabled_rx.changed() => { if r.is_err() { break; } }
                            r = wanted_rx.changed() => { if r.is_err() { break; } }
                        }
                        continue;
                    }
                }
            }

            let c = child.as_mut().expect("child spawned above");
            tokio::select! {
                status = c.wait() => {
                    tracing::warn!(?status, "Local hydra-builder exited while wanted; restarting soon");
                    child = None;
                    tokio::select! {
                        _ = tokio::time::sleep(RESPAWN_DELAY) => {}
                        r = enabled_rx.changed() => { if r.is_err() { break; } }
                        r = wanted_rx.changed() => { if r.is_err() { break; } }
                    }
                }
                r = enabled_rx.changed() => {
                    if r.is_err() { break; }
                }
                r = wanted_rx.changed() => {
                    if r.is_err() { break; }
                }
            }
            continue;
        }

        // Disabled -> stop immediately
        if !enabled {
            if let Some(c) = child.take() {
                tracing::info!("Client disabled; stopping local hydra-builder immediately");
                stop_child(c).await;
            }
            tokio::select! {
                r = enabled_rx.changed() => { if r.is_err() { break; } }
                r = wanted_rx.changed() => { if r.is_err() { break; } }
            }
            continue;
        }

        // Enabled but idle: keep child warm for idle_timeout before stopping
        if let Some(c) = child.as_mut() {
            if config.idle_timeout.is_zero() {
                let c = child.take().expect("child present");
                tracing::info!("Build queue idle; stopping local hydra-builder");
                stop_child(c).await;
                continue;
            }

            tracing::debug!(
                idle_timeout = ?config.idle_timeout,
                "Build queue idle; keeping local hydra-builder warm"
            );
            tokio::select! {
                _ = tokio::time::sleep(config.idle_timeout) => {
                    if let Some(c) = child.take() {
                        tracing::info!("Idle timeout elapsed; stopping local hydra-builder");
                        stop_child(c).await;
                    }
                }
                status = c.wait() => {
                    tracing::info!(?status, "Local hydra-builder exited while idle");
                    child = None;
                }
                r = enabled_rx.changed() => {
                    if r.is_err() { break; }
                }
                r = wanted_rx.changed() => {
                    if r.is_err() { break; }
                }
            }
        } else {
            tokio::select! {
                r = enabled_rx.changed() => { if r.is_err() { break; } }
                r = wanted_rx.changed() => { if r.is_err() { break; } }
            }
        }
    }

    if let Some(c) = child.take() {
        stop_child(c).await;
    }
}

fn spawn_builder(config: &BuilderConfig) -> std::io::Result<Child> {
    Command::new(&config.command)
        .args(&config.args)
        .envs(&config.env)
        .kill_on_drop(true)
        .spawn()
}

async fn stop_child(mut child: Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        // Send SIGTERM so hydra-builder aborts active Nix daemon builds cleanly before exiting.
        let _ = Command::new("/bin/kill")
            .args(["-TERM", &pid.to_string()])
            .status()
            .await;
    }

    match tokio::time::timeout(GRACEFUL_STOP_TIMEOUT, child.wait()).await {
        Ok(Ok(status)) => {
            tracing::debug!(?status, "Local hydra-builder stopped cleanly");
        }
        Ok(Err(err)) => {
            tracing::warn!(?err, "Error waiting for local hydra-builder exit");
        }
        Err(_) => {
            tracing::warn!("Local hydra-builder did not exit after SIGTERM; sending SIGKILL");
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
    }
}
