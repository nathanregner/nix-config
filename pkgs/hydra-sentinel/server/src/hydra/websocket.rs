use super::store::{BuilderHandle, Store};
use crate::error::AppError;
use axum::extract::connect_info::ConnectInfo;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::response::IntoResponse;
use futures_util::{sink::SinkExt, stream::StreamExt};
use hydra_sentinel::{ClientMessage, ServerMessage};
use serde::Deserialize;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Deserialize)]
pub struct Params {
    host_name: String,
}

pub async fn connect(
    ws: WebSocketUpgrade,
    State(store): State<Arc<Store>>,
    Query(Params { host_name }): Query<Params>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
) -> Result<impl IntoResponse, AppError> {
    let handle = store.connect(&host_name, Instant::now())?;

    tracing::info!("{host_name:?}@{addr} connected");
    Ok(ws.on_upgrade(move |socket| async move {
        match handle_socket(store, &host_name, addr, socket, Arc::new(handle)).await {
            Ok(()) => tracing::info!("{host_name:?}@{addr} disconnected cleanly"),
            Err(err) => tracing::error!(?err, "{host_name:?}@{addr} disconnected"),
        }
    }))
}

#[tracing::instrument(skip_all, fields(%host_name, %who))]
async fn handle_socket(
    store: Arc<Store>,
    host_name: &str,
    who: SocketAddr,
    socket: WebSocket,
    handle: Arc<BuilderHandle>,
) -> Result<(), AppError> {
    let (mut sender, mut receiver) = socket.split();
    sender.send(Message::Ping(Default::default())).await?;

    let send_handle = handle.clone();
    let send_task = async move {
        let mut sub = store.subscribe();
        let mut last_sent = None;
        loop {
            let wanted = send_handle.wanted();
            if last_sent.as_ref() != Some(&wanted) {
                if !wanted.is_empty() {
                    tracing::info!(?wanted, "requesting builder/VM stay awake");
                }
                sender
                    .send(Message::text::<String>(
                        ServerMessage::Wanted(wanted.clone()).into(),
                    ))
                    .await?;
                last_sent = Some(wanted);
            }

            tokio::select! {
                r = sub.changed() => r?,
                _ = tokio::time::sleep(Duration::from_secs(30)) => {
                    // Periodic resend keeps client state converged across any edge cases
                    last_sent = None;
                }
            }
        }
        #[allow(unreachable_code)]
        Ok(())
    };

    let recv_handle = handle;
    let recv_task = async move {
        while let Some(Ok(msg)) = receiver.next().await {
            match msg {
                Message::Text(text) => {
                    recv_handle.heartbeat(Instant::now())?;
                    match ClientMessage::try_from(text.as_str()) {
                        Ok(ClientMessage::Enabled(enabled)) => {
                            recv_handle.set_enabled(enabled);
                        }
                        Err(err) => {
                            tracing::warn!(%text, ?err, "Failed to parse client message");
                        }
                    }
                }
                Message::Binary(_) | Message::Ping(_) | Message::Pong(_) => {
                    tracing::trace!("{host_name} sent heartbeat");
                    recv_handle.heartbeat(Instant::now())?;
                }
                Message::Close(_) => {
                    tracing::trace!("{host_name} closed connection");
                    break;
                }
            };
        }
        Ok(())
    };

    tokio::select! {
        r = send_task => r,
        r = recv_task => r,
    }
}
