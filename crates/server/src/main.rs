use std::{error::Error, process::ExitCode};

use data2dash_server::{
    app,
    config::Config,
    db,
    features::{self, accounts::Signup},
    logging,
    state::AppState,
};
use tokio::{
    net::TcpListener,
    signal::unix::{SignalKind, signal},
};
use tokio_util::sync::CancellationToken;

#[tokio::main]
async fn main() -> ExitCode {
    // `just gen` uses this. It needs no settings and no database.
    if std::env::args().nth(1).as_deref() == Some("openapi") {
        print_openapi();
        return ExitCode::SUCCESS;
    }
    logging::init();
    if let Err(error) = run().await {
        tracing::error!(%error, "the server stopped");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn print_openapi() {
    let json = features::openapi().to_pretty_json();
    println!(
        "{}",
        json.expect("the OpenAPI document can be written as JSON")
    );
}

async fn run() -> Result<(), Box<dyn Error>> {
    let config = Config::from_env()?;
    if let Some(dir) = &config.web_dir
        && !dir.join("index.html").is_file()
    {
        return Err("D2D_WEB_DIR has no index.html".into());
    }
    let db = db::connect(&config.database_url).await?;
    db::migrate(&db).await?;
    features::sources::fail_interrupted_discoveries(&db).await?;
    features::queries::fail_interrupted_runs(&db).await?;
    features::chats::fail_interrupted_turns(&db).await?;

    if matches!(&config.signup, Signup::Closed(allowed) if allowed.is_empty()) {
        tracing::warn!("sign-up is closed and the list of allowed addresses is empty");
    }

    let listener = TcpListener::bind(&config.listen_addr).await?;
    let state = AppState::new(db.clone(), config);
    tokio::spawn(cancel_on_signal(state.shutdown.clone())?);
    tracing::info!(address = %listener.local_addr()?, "listening");

    app::serve(listener, state).await?;
    db.close().await;
    tracing::info!("stopped");
    Ok(())
}

fn cancel_on_signal(
    shutdown: CancellationToken,
) -> std::io::Result<impl Future<Output = ()> + Send> {
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    Ok(async move {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
        tracing::info!("shutting down");
        shutdown.cancel();
    })
}
