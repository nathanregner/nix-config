use anyhow::Context;
use axum::{Router, routing::get};
use hydra_sentinel::shutdown_signal;
use hydra_sentinel_server::{
    config::Config,
    github,
    grpc::{GrpcProxy, GrpcProxyConfig},
    hydra::{
        self,
        client::HydraClient,
        store::{Store, wake_builders},
    },
    middleware::allowed_ips,
};
use listenfd::ListenFd;
use reqwest::StatusCode;
use secrecy::SecretString;
use std::{future::IntoFuture, net::SocketAddr, sync::Arc, time::Duration};
use tokio::net::TcpListener;
use tower_http::timeout::TimeoutLayer;
use tower_http::trace::{DefaultMakeSpan, TraceLayer};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let config = hydra_sentinel::init::<Config>(&format!("{}=INFO", module_path!()))?;

    let store = Arc::new(Store::new(
        config.heartbeat_timeout,
        config.build_machines.clone(),
    ));

    let mut app = Router::new()
        .route(
            "/ws",
            get(hydra::websocket::connect).route_layer(axum::middleware::from_fn_with_state(
                config.allowed_ips.clone(),
                allowed_ips,
            )),
        )
        .with_state(store.clone());

    if let (Some(secret_file), Some(hydra_url)) =
        (&config.github_webhook_secret_file, &config.hydra_base_url)
    {
        let github_webhook_secret = std::fs::read_to_string(secret_file)
            .map(SecretString::from)
            .context("Failed to read github webhook secret")?;
        let hydra_client = HydraClient::new(hydra_url.clone());
        app = app.merge(
            Router::new()
                .route("/webhook", github::webhook::handler(github_webhook_secret))
                .with_state(hydra_client),
        );
    }

    let app = app.layer((
        TraceLayer::new_for_http().make_span_with(DefaultMakeSpan::default()),
        TimeoutLayer::with_status_code(StatusCode::REQUEST_TIMEOUT, Duration::from_secs(10)),
    ));

    let mut listenfd = ListenFd::from_env();
    let listener = match listenfd.take_tcp_listener(0)? {
        Some(listener) => {
            listener.set_nonblocking(true)?;
            TcpListener::from_std(listener)?
        }
        None => TcpListener::bind(config.listen_addr).await?,
    };

    tracing::info!("HTTP/WS server listening on {}", listener.local_addr()?);
    let serve = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .into_future();

    let grpc_store = store.clone();
    let grpc_fut = async move {
        if let Some(grpc_addr) = config.grpc_listen_addr {
            let upstream_addr = config
                .queue_runner_addr
                .clone()
                .context("queueRunnerAddr is required when grpcListenAddr is set")?;
            let grpc_listener = TcpListener::bind(grpc_addr)
                .await
                .with_context(|| format!("binding gRPC proxy on {grpc_addr}"))?;
            let proxy = GrpcProxy::new(
                GrpcProxyConfig {
                    upstream_addr,
                    allowed_ips: config.allowed_ips.clone(),
                    boot_timeout: config.boot_timeout,
                    upstream_authorization_file: config.upstream_authorization_file.clone(),
                    downstream_authorization_file: config.downstream_authorization_file.clone(),
                    build_machines: config.build_machines.clone(),
                },
                grpc_store,
            )
            .await?;
            let _supervisors = proxy.spawn_supervisors();
            proxy.run_tcp(grpc_listener).await?;
        } else {
            std::future::pending::<()>().await;
        }
        anyhow::Ok(())
    };

    let wake_task = wake_builders(store);

    tokio::select! {
        r = serve => { r?; },
        r = grpc_fut => { r?; },
        r = wake_task => { r?; },
    };
    Ok(())
}
