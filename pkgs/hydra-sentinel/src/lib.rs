pub mod builder;
pub mod config;
pub mod grpc;
pub mod proto;
pub mod wake;

use figment::{
    providers::{Env, Format, Json, Toml},
    Figment,
};
use grpc::ConnectionState;
use serde::de::DeserializeOwned;
use tokio::signal;
use tokio::sync::watch;
use tracing_subscriber::{prelude::*, util::SubscriberInitExt, EnvFilter};

pub fn init<C>(default_directive: &str) -> anyhow::Result<C>
where
    C: DeserializeOwned,
{
    tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer())
        .with(
            EnvFilter::builder()
                .with_default_directive(default_directive.parse()?)
                .from_env()
                .unwrap(),
        )
        .init();

    let figment = match std::env::args().nth(1) {
        Some(path) => {
            tracing::info!("Loading config from file {}", path);
            let path = std::path::Path::new(&path);
            let ext = path.extension().and_then(|ext| ext.to_str());
            ext.and_then(|ext| {
                Some(match ext {
                    "toml" => Figment::from(Toml::file(path)),
                    "json" => Figment::from(Json::file(path)),
                    _ => return None,
                })
            })
            .ok_or_else(|| anyhow::anyhow!("Unknown config format: {path:?}"))?
        }
        None => Figment::default(),
    };

    Ok(figment
        .merge(Env::prefixed("HYDRA_SENTINEL_"))
        .extract::<C>()?)
}

pub async fn shutdown_signal() {
    let ctrl_c = async {
        signal::ctrl_c()
            .await
            .expect("failed to install Ctrl+C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        signal::unix::signal(signal::unix::SignalKind::terminate())
            .expect("failed to install signal handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}

pub async fn run_keepawake(
    mut enabled_rx: watch::Receiver<bool>,
    mut connection_state_rx: watch::Receiver<ConnectionState>,
) {
    let mut awake_handle = None;
    loop {
        let keep_awake = match (
            *enabled_rx.borrow_and_update(),
            *connection_state_rx.borrow_and_update(),
        ) {
            (true, ConnectionState::Connected { keep_awake }) => keep_awake,
            (false, ConnectionState::Connected { keep_awake: _ })
            | (true | false, ConnectionState::Disconnected) => false,
        };

        if keep_awake != awake_handle.is_some() {
            if keep_awake {
                tracing::info!("Active build detected; acquiring keep-awake");
                match keepawake::Builder::default()
                    .display(false)
                    .idle(true)
                    .sleep(true)
                    .reason("Build queued")
                    .app_name("Nix Hydra Builder")
                    .app_reverse_domain("net.nregner.hydra-util")
                    .create()
                {
                    Ok(handle) => awake_handle = Some(handle),
                    Err(err) => tracing::warn!(?err, "Failed to acquire keep-awake"),
                }
            } else {
                tracing::info!("Builds idle; releasing keep-awake");
                awake_handle = None;
            }
        }

        tokio::select! {
            r = enabled_rx.changed() => { if r.is_err() { break; } }
            r = connection_state_rx.changed() => { if r.is_err() { break; } }
        }
    }
}
