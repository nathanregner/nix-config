use figment::{
    Figment,
    providers::{Env, Format, Json, Toml},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::BTreeSet;
use tokio::signal;
use tracing_subscriber::{EnvFilter, prelude::*, util::SubscriberInitExt};

/// Messages sent from hydra-sentinel-server to hydra-sentinel-client over WebSocket.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum ServerMessage {
    /// Set of hostnames (this machine and/or its hosted VMs) that currently have
    /// pending or active builds in Hydra. Empty means idle.
    Wanted(BTreeSet<String>),
}

impl<'m> TryFrom<&'m str> for ServerMessage {
    type Error = serde_json::Error;

    fn try_from(msg: &'m str) -> Result<Self, Self::Error> {
        serde_json::from_str(msg)
    }
}

impl From<ServerMessage> for String {
    fn from(val: ServerMessage) -> Self {
        serde_json::to_string(&val).expect("to be serializable")
    }
}

/// Messages sent from hydra-sentinel-client to hydra-sentinel-server over WebSocket.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum ClientMessage {
    /// Whether this client is enabled to accept builds.
    /// When false, the server unregisters this machine (and its VMs) from Hydra.
    Enabled(bool),
}

impl<'m> TryFrom<&'m str> for ClientMessage {
    type Error = serde_json::Error;

    fn try_from(msg: &'m str) -> Result<Self, Self::Error> {
        serde_json::from_str(msg)
    }
}

impl From<ClientMessage> for String {
    fn from(val: ClientMessage) -> Self {
        serde_json::to_string(&val).expect("to be serializable")
    }
}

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
