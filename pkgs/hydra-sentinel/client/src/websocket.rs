use crate::{config::Config, rate_limiter::RateLimiter};
use backon::{ExponentialBuilder, Retryable};
use futures_util::{SinkExt, StreamExt};
use hydra_sentinel::{ClientMessage, ServerMessage, shutdown_signal};
use std::collections::BTreeSet;
use std::time::Duration;
use tokio::sync::{oneshot, watch};
use tokio_tungstenite::{connect_async, tungstenite::protocol::Message};

#[derive(PartialEq, Eq, Clone, Copy, Debug)]
pub enum ConnectionState {
    Connected { keep_awake: bool },
    Disconnected,
}

pub async fn connect(
    config: Config,
    shutdown: oneshot::Sender<()>,
    connection_state: watch::Sender<ConnectionState>,
    wanted_tx: watch::Sender<BTreeSet<String>>,
    enabled: watch::Receiver<bool>,
) -> anyhow::Result<()> {
    let reconnect = RateLimiter::new(Duration::from_secs(30));
    let conn_wanted_tx = wanted_tx.clone();
    let connection = async move {
        loop {
            reconnect
                .throttle(|| monitor(&config, &connection_state, &conn_wanted_tx, &enabled))
                .await?;
            let _ = conn_wanted_tx.send(BTreeSet::new());
        }
    };

    let shutdown_signal = shutdown_signal();
    let res = tokio::select! {
        r = connection => r,
        _ = shutdown_signal => Ok(()),
    };
    let _ = wanted_tx.send(BTreeSet::new());
    drop(shutdown);
    res
}

async fn monitor(
    config: &Config,
    connection_state: &watch::Sender<ConnectionState>,
    wanted_tx: &watch::Sender<BTreeSet<String>>,
    enabled: &watch::Receiver<bool>,
) -> anyhow::Result<()> {
    let (mut sender, mut receiver) = (|| async move {
        tracing::info!("Connecting to server: {}...", config.server_addr);
        let (stream, _response) = connect_async(format!(
            "ws://{}/ws?host_name={}",
            config.server_addr, config.host_name
        ))
        .await?;
        let _ = connection_state.send(ConnectionState::Connected { keep_awake: false });
        tracing::info!("Connected");
        anyhow::Ok(stream)
    })
    .retry(
        &ExponentialBuilder::default()
            .with_max_delay(Duration::from_secs(10))
            .without_max_times()
            .with_jitter(),
    )
    .notify(|err, dur| {
        tracing::warn!(?err, "Connect failed, retrying in {dur:?}");
        let _ = connection_state.send(ConnectionState::Disconnected);
        let _ = wanted_tx.send(BTreeSet::new());
    })
    .await?
    .split();

    let mut send_enabled = enabled.clone();
    let send = async move {
        // Report initial enabled state immediately upon connect
        let initial = *send_enabled.borrow_and_update();
        sender
            .send(Message::Text(
                String::from(ClientMessage::Enabled(initial)).into(),
            ))
            .await?;

        let mut interval = tokio::time::interval(config.heartbeat_interval);
        loop {
            tokio::select! {
                _ = interval.tick() => {
                    sender.send(Message::Ping(Default::default())).await?;
                }
                res = send_enabled.changed() => {
                    if res.is_err() {
                        break;
                    }
                    let is_enabled = *send_enabled.borrow_and_update();
                    tracing::info!(enabled = is_enabled, "Reporting enabled state to server");
                    sender
                        .send(Message::Text(
                            String::from(ClientMessage::Enabled(is_enabled)).into(),
                        ))
                        .await?;
                }
            }
        }
        anyhow::Ok(())
    };

    let recv = async move {
        while let Some(msg) = receiver.next().await {
            match msg? {
                Message::Text(msg) => match ServerMessage::try_from(msg.as_str()) {
                    Ok(ServerMessage::Wanted(wanted)) => {
                        let keep_awake = !wanted.is_empty();
                        let _ = wanted_tx.send(wanted);
                        let _ = connection_state.send(ConnectionState::Connected { keep_awake });
                    }
                    Err(err) => {
                        tracing::warn!(?msg, ?err, "Failed to parse server message");
                    }
                },
                Message::Close(_) => {
                    let _ = connection_state.send(ConnectionState::Disconnected);
                    let _ = wanted_tx.send(BTreeSet::new());
                    anyhow::bail!("Server closed connection");
                }
                Message::Ping(_) | Message::Pong(_) | Message::Frame(_) | Message::Binary(_) => {}
            };
        }

        Err(anyhow::anyhow!("End of stream"))
    };

    let mut ka_enabled = enabled.clone();
    let keep_awake = async move {
        let mut awake_handle = None;
        let mut connection_state = connection_state.subscribe();
        loop {
            let keep_awake = *ka_enabled.borrow()
                && matches!(
                    *connection_state.borrow(),
                    ConnectionState::Connected { keep_awake: true }
                );
            if keep_awake != awake_handle.is_some() {
                if keep_awake {
                    tracing::info!("Server requested keep-awake");
                    awake_handle = Some(
                        keepawake::Builder::default()
                            .display(false)
                            .idle(true)
                            .sleep(true)
                            .reason("Build queued")
                            .app_name("Nix Hydra Builder")
                            .app_reverse_domain("net.nregner.hydra-util")
                            .create()?,
                    );
                } else {
                    tracing::info!("Releasing keep-awake");
                    awake_handle = None;
                }
            }

            tokio::select! {
                r = ka_enabled.changed() => { if r.is_err() { break; } }
                r = connection_state.changed() => { if r.is_err() { break; } }
            };
        }
        anyhow::Ok(())
    };

    tokio::select! {
        r = send => r,
        r = recv => r,
        r = keep_awake => r,
    }
}
