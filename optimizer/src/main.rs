use std::net::SocketAddr;

use tokio::sync::watch;
use tracing_subscriber::EnvFilter;

/// The port the api calls (`FEATURES_SERVER_ENDPOINT`, on Railway's private network), as the Go
/// service before it.
const API_PORT: u16 = 8080;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .json()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .init();
    let config = optimizer::server::Config::from_env();
    if config.token.is_none() {
        tracing::warn!(event = "token_missing", "FEATURES_TOKEN is not set: every /v1 request is refused");
    }
    let app = optimizer::server::router(config);
    // The api's port, and Railway's PORT too when it injects another: its healthcheck calls that one.
    let mut ports = vec![API_PORT];
    if let Some(port) = std::env::var("PORT").ok().and_then(|p| p.parse::<u16>().ok()) {
        if port != API_PORT {
            ports.push(port);
        }
    }
    let (stop, stopped) = watch::channel(false);
    let mut servers = Vec::new();
    for port in ports.iter().copied() {
        let listener = bind(port).await;
        let app = app.clone();
        let mut stopped = stopped.clone();
        servers.push(tokio::spawn(async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = stopped.wait_for(|&s| s).await;
                })
                .await
                .expect("serve");
        }));
    }
    tracing::info!(event = "listening", ports = ?ports, version = optimizer::server::version());
    shutdown().await;
    let _ = stop.send(true);
    for server in servers {
        let _ = server.await;
    }
}

/// [::] takes IPv4 and IPv6 (Railway's private network is IPv6); a host without IPv6 gets 0.0.0.0.
async fn bind(port: u16) -> tokio::net::TcpListener {
    match tokio::net::TcpListener::bind(SocketAddr::from(([0u16; 8], port))).await {
        Ok(listener) => listener,
        Err(_) => tokio::net::TcpListener::bind(SocketAddr::from(([0u8; 4], port))).await.expect("bind"),
    }
}

/// Railway stops a deployment with SIGTERM; a terminal with Ctrl-C.
async fn shutdown() {
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = term => {}
    }
}
