use std::{error::Error, path::Path, process::ExitCode};

use data2dash_protocol::identity::PairingCode;
use data2dash_runner::{
    client::{Client, Status},
    connect::{Network, ProxySettings, ServerAddress, Trust},
    credentials::StoredCredentials,
    features,
    identity::IdentityFiles,
};
use tokio::{
    signal::unix::{SignalKind, signal},
    sync::watch,
};
use tokio_util::sync::CancellationToken;
use tracing::{Level, level_filters::LevelFilter};
use tracing_subscriber::{
    EnvFilter, filter::filter_fn, layer::SubscriberExt, util::SubscriberInitExt,
};

#[tokio::main]
async fn main() -> ExitCode {
    init_logs();
    if let Err(error) = run().await {
        tracing::error!(%error, "the runner stopped");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

async fn run() -> Result<(), Box<dyn Error>> {
    let variable = |name: &str| std::env::var(name).ok();
    let optional = |name| variable(name).filter(|value| !value.trim().is_empty());
    let server = variable("D2D_SERVER_URL").ok_or("D2D_SERVER_URL is required")?;
    let network = Network {
        proxy: ProxySettings::read(variable)?,
        trust: Trust::system()?,
    };
    let server = ServerAddress::parse(&server)?;
    let folder = optional("D2D_DATA_DIR").ok_or("D2D_DATA_DIR is required")?;
    let code = optional("D2D_PAIRING_CODE");
    let code = code
        .map(|typed| PairingCode::parse(&typed))
        .transpose()
        .map_err(|error| format!("D2D_PAIRING_CODE is not valid: {error}"))?;

    let files = IdentityFiles::open(Path::new(&folder))?;
    let credentials = StoredCredentials::load(&server, files, code)?;
    tracing::info!(
        fingerprint = credentials.identity().public().fingerprint(),
        "the app must show the same fingerprint for this runner"
    );
    let client = Client::new(server, network, credentials, features::handlers());

    let stop = CancellationToken::new();
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let stopping = stop.clone();
    tokio::spawn(async move {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
        stopping.cancel();
    });
    client
        .run(watch::Sender::new(Status::Connecting), stop)
        .await?;
    tracing::info!("stopped");
    Ok(())
}

/// Logs on standard output, at the levels of `D2D_LOG`. Libraries write messages and logins at the
/// debug and trace levels, so they never get below `info`.
fn init_logs() {
    let filter = EnvFilter::builder()
        .with_default_directive(LevelFilter::INFO.into())
        .parse_lossy(std::env::var("D2D_LOG").unwrap_or_default());
    tracing_subscriber::registry()
        .with(filter)
        .with(filter_fn(|event| {
            event.target().starts_with("data2dash") || *event.level() <= Level::INFO
        }))
        .with(tracing_subscriber::fmt::layer())
        .init();
}
