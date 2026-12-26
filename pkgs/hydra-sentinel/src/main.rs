use hydra_sentinel::{
    builder,
    config::Config,
    grpc::{ConnectionState, GrpcProxy, ProxyState},
    init, run_keepawake, shutdown_signal, wake,
};
use std::collections::BTreeSet;
use tokio::net::TcpListener;
use tokio::sync::{oneshot, watch};

#[cfg(feature = "tray-icon")]
mod app;

fn main() -> anyhow::Result<()> {
    let config = init::<Config>(&format!("{}=INFO", module_path!()))?;

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;

    let (connection_state_tx, connection_state_rx) = watch::channel(ConnectionState::Disconnected);
    let (wanted_vms_tx, wanted_vms_rx) = watch::channel(BTreeSet::new());
    let (enabled_tx, enabled_rx) = watch::channel(true);
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();

    let state = ProxyState::new(connection_state_tx, wanted_vms_tx);

    let (proxy, listener, _supervisors) = rt.block_on(async {
        let proxy = GrpcProxy::new(&config, state, enabled_rx.clone()).await?;
        let listener = TcpListener::bind(config.listen_addr).await?;
        let supervisors = proxy.spawn_supervisors();
        anyhow::Ok((proxy, listener, supervisors))
    })?;

    rt.spawn(async move {
        if let Err(err) = proxy.run_tcp(listener).await {
            tracing::error!(?err, "gRPC proxy exited with error");
        }
    });

    rt.spawn(run_keepawake(
        enabled_rx.clone(),
        connection_state_rx.clone(),
    ));

    if let Some(builder_cfg) = config.builder.clone() {
        rt.spawn(builder::run(builder_cfg, enabled_rx.clone()));
    }

    for vm in config.vms.clone() {
        rt.spawn(wake::run(
            vm,
            config.boot_timeout,
            enabled_rx.clone(),
            wanted_vms_rx.clone(),
        ));
    }

    let shutdown_enabled_tx = enabled_tx.clone();
    rt.spawn(async move {
        shutdown_signal().await;
        tracing::info!("Shutdown signal received; disabling builders and exiting");
        let _ = shutdown_enabled_tx.send(false);
        let _ = shutdown_tx.send(());
    });

    #[cfg(feature = "tray-icon")]
    {
        let _guard = rt.enter();
        app::run(shutdown_rx, connection_state_rx, enabled_tx)
    }

    #[cfg(not(feature = "tray-icon"))]
    {
        rt.block_on(async move {
            drop((connection_state_rx, enabled_tx));
            let _ = shutdown_rx.await;
            Ok(())
        })
    }
}
