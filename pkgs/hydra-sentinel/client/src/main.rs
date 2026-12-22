use crate::{config::Config, websocket::ConnectionState};
use std::collections::BTreeSet;
use tokio::sync::{oneshot, watch};

#[cfg(feature = "tray-icon")]
mod app;
mod builder;
mod config;
mod forward;
mod rate_limiter;
mod wake;
mod websocket;

fn main() -> anyhow::Result<()> {
    let config = hydra_sentinel::init::<Config>(&format!("{}=INFO", module_path!()))?;

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let (connection_state_tx, connection_state_rx) = watch::channel(ConnectionState::Disconnected);
    let (wanted_tx, wanted_rx) = watch::channel(BTreeSet::new());
    let (enabled_tx, enabled_rx) = watch::channel(true);
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();

    if let Some(builder_cfg) = config.builder.clone() {
        rt.spawn(builder::run(
            config.host_name.clone(),
            builder_cfg,
            enabled_rx.clone(),
            wanted_rx.clone(),
        ));
    }

    for vm in config.vms.clone() {
        rt.spawn(wake::run(vm.clone(), enabled_rx.clone(), wanted_rx.clone()));

        if let (Some(listen_addr), Some(target_addr)) =
            (vm.forward_listen_addr, vm.forward_target_addr)
        {
            let vm_name = vm.host_name;
            let allowed_ips = vm.allowed_ips;
            rt.spawn(async move {
                if let Err(err) = forward::run(vm_name, listen_addr, target_addr, allowed_ips).await
                {
                    tracing::error!(?err, "VM TCP forwarder exited with error");
                }
            });
        }
    }

    rt.spawn(websocket::connect(
        config,
        shutdown_tx,
        connection_state_tx,
        wanted_tx,
        enabled_rx,
    ));

    rt.block_on(
        #[cfg(feature = "tray-icon")]
        async move {
            app::run(shutdown_rx, connection_state_rx, enabled_tx)
        },
        #[cfg(not(feature = "tray-icon"))]
        async move {
            drop((connection_state_rx, enabled_tx));
            let _ = shutdown_rx.await;
            Ok(())
        },
    )
}
