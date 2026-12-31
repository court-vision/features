use std::net::SocketAddr;
use std::sync::Arc;

use socket2::{Domain, Socket, Type};
use sport::pricing::{self, Model, Pricing};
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
    let mut config = optimizer::server::Config::from_env();
    if config.token.is_none() {
        tracing::warn!(event = "token_missing", "FEATURES_TOKEN is not set: every /v1 request is refused");
    }
    // before the engine, which measures its first build
    metrics_client::start(metrics_client::Settings {
        service: "features",
        url: std::env::var("METRICS_URL").ok(),
        token: std::env::var("METRICS_TOKEN").ok(),
        measures: &[&engine::service::BUILDS, &football::service::BUILDS, &baseball::service::BUILDS],
    });
    config.engine = start_engine();
    config.football = start_pricing(football::service::Model::bundled());
    config.baseball = start_pricing(baseball::service::Model::bundled());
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
    metrics_client::stop(std::time::Duration::from_secs(3));
}

/// The pricing engine, when the service has a database to read. It builds the newest stored
/// morning on start, then rebuilds when gofer calls `POST /v1/rerun`; it reads the analyst's
/// notes unless `ENGINE_ANALYST_LIVE` is `false`, as the data platform does while its analyst is
/// live.
fn start_engine() -> Option<Arc<engine::service::Engine>> {
    let Some(database_url) = std::env::var("DATABASE_URL").ok().filter(|u| !u.is_empty()) else {
        tracing::warn!(event = "engine_off", "DATABASE_URL is not set: the pricing engine does not run");
        return None;
    };
    let own = match engine::load::Weights::bundled() {
        Ok(own) => own,
        Err(e) => {
            tracing::error!(event = "engine_off", error = %e, "the bundled coefficients do not load");
            return None;
        }
    };
    let analyst_live = std::env::var("ENGINE_ANALYST_LIVE").map(|v| v != "false").unwrap_or(true);
    let settings = engine::service::Settings {
        database_url,
        analyst_live,
        retry: std::time::Duration::from_secs(30),
        today: None,
    };
    tracing::info!(event = "engine_on", analyst_live, coefficients = %own.read.version);
    let engine = Arc::new(engine::service::Engine::reading(own, settings));
    tokio::spawn(engine::service::run(engine.clone()));
    Some(engine)
}

/// Another sport's prices, from the same database: built on start, then again when gofer calls `POST /v1/rerun` with
/// the sport.
fn start_pricing<M: Model>(model: Result<M, String>) -> Option<Arc<Pricing<M>>> {
    let database_url = std::env::var("DATABASE_URL").ok().filter(|u| !u.is_empty())?;
    match model {
        Ok(model) => {
            let pricing = Arc::new(Pricing::new(model, database_url));
            tokio::spawn(pricing::start(pricing.clone()));
            Some(pricing)
        }
        Err(e) => {
            let sport = M::SPORT.key();
            tracing::error!(event = "prices_off", sport, error = %e, "the bundled coefficients do not load");
            None
        }
    }
}

/// [::] with IPV6_V6ONLY off takes IPv4 and IPv6 (Railway's private network is IPv6), whatever the
/// host's default; a host without IPv6 gets 0.0.0.0.
async fn bind(port: u16) -> tokio::net::TcpListener {
    let dual = || -> std::io::Result<Socket> {
        let socket = Socket::new(Domain::IPV6, Type::STREAM, None)?;
        socket.set_only_v6(false)?;
        socket.set_reuse_address(true)?;
        socket.bind(&SocketAddr::from(([0u16; 8], port)).into())?;
        Ok(socket)
    };
    let ipv4 = || -> std::io::Result<Socket> {
        let socket = Socket::new(Domain::IPV4, Type::STREAM, None)?;
        socket.set_reuse_address(true)?;
        socket.bind(&SocketAddr::from(([0u8; 4], port)).into())?;
        Ok(socket)
    };
    let socket = dual().or_else(|_| ipv4()).expect("bind");
    socket.listen(1024).expect("listen");
    socket.set_nonblocking(true).expect("nonblocking");
    tokio::net::TcpListener::from_std(socket.into()).expect("listener")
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
