use std::{
    error::Error,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Arc,
    time::Duration,
};

use data2dash_runner::{
    agents::{
        Agents, Chats, TurnLimits,
        claude::{ClaudeAdapter, ClaudeOptions},
        tools::ToolHost,
    },
    client::{Client, Status},
    connect::{Network, ProxySettings, ServerAddress, Trust},
    connectors::{built_in_with_oauth, source_secrets::SourceSecrets},
    credentials::StoredCredentials,
    features::{self, FeatureContext},
    files::{Files, store},
    health::{HealthServer, HealthState, check_health},
    identity::IdentityFiles,
    launcher::{Launcher, UserSwitch},
    layout::DataLayout,
    logging,
    net::SafeFetcher,
    projects::ProjectRegistry,
    queries::{Engine as QueryEngine, store::ResultStore},
    scripts::{ScriptRunner, UnavailableQueryExecutor, config_from_env},
    secrets::SecretStore,
    wizard::{self, Failure, config_store::AgentKind},
    worker::Worker,
};
use tokio::{
    signal::unix::{SignalKind, signal},
    sync::watch,
};
use tokio_util::sync::CancellationToken;

const DEFAULT_HEALTH_SOCKET: &str = "/run/data2dash/health.sock";

#[tokio::main]
async fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    if let Some(sub) = args.next() {
        if sub == "health" {
            return run_health().await;
        }
        let rest: Vec<String> = args.collect();
        if matches!(
            sub.as_str(),
            "wizard"
                | "pair"
                | "setup"
                | "login"
                | "config"
                | "revoke"
                | "update-agent"
                | "agent-check"
        ) {
            return match wizard::run_cli(&sub, &rest).await {
                Ok(()) => ExitCode::SUCCESS,
                Err(failure) => {
                    if let Failure::Other(reason) = &failure {
                        eprintln!("Error: {reason}");
                    }
                    ExitCode::from(failure.exit_code())
                }
            };
        }
        eprintln!("Unknown command: {sub}");
        return ExitCode::FAILURE;
    }

    logging::init();
    if let Err(error) = run().await {
        tracing::error!(%error, "the runner stopped");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

async fn run_health() -> ExitCode {
    let socket = std::env::var("D2D_HEALTH_SOCKET")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_HEALTH_SOCKET.to_owned());

    match check_health(Path::new(&socket)).await {
        Ok(status) => {
            if let Ok(json) = serde_json::to_string(&status) {
                println!("{json}");
            }
            if status.state == HealthState::Online {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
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
    let helper = optional("D2D_EXEC_HELPER").map(PathBuf::from);
    let health_socket = optional("D2D_HEALTH_SOCKET").map(PathBuf::from);

    let layout = DataLayout::init(Path::new(&folder), helper.as_deref())?;
    let identity_files = IdentityFiles::open(layout.root())?;
    let credentials = StoredCredentials::load(&server, identity_files, code.as_deref())?;
    let fingerprint = credentials.identity().public().fingerprint();
    tracing::info!(
        fingerprint,
        "the app must show the same fingerprint for this runner"
    );

    let identity = credentials.identity_arc();
    let secrets = Arc::new(SecretStore::open(&layout.secrets_dir())?);
    let source_secrets = Arc::new(SourceSecrets::new(secrets));
    let user_switch = helper
        .clone()
        .map_or(UserSwitch::CurrentUser, UserSwitch::Helper);
    let scripts = Arc::new(ScriptRunner::new(
        Launcher::new(layout.clone(), user_switch.clone()),
        config_from_env(),
        Arc::new(SafeFetcher::system()?),
        Arc::new(UnavailableQueryExecutor),
    ));
    let projects = Arc::new(ProjectRegistry::open(&layout, helper)?);
    let result_store = ResultStore::open(layout.results_dir())?;
    result_store.recover()?;
    clean_up_results_every_hour(result_store.clone());
    let queries = Arc::new(QueryEngine::new(result_store));
    let worker = Arc::new(Worker::new(Launcher::new(
        layout.clone(),
        user_switch.clone(),
    )));
    let files = Arc::new(Files::new(layout.clone(), Arc::clone(&projects), worker));
    files.recover();
    clean_up_every_hour(Arc::clone(&files));

    let (status_tx, status_rx) = watch::channel(Status::Connecting);
    let connectors = Arc::new(built_in_with_oauth(
        &files,
        Arc::clone(&source_secrets),
        status_rx.clone(),
    ));
    let tool_host = ToolHost::bind(
        &layout,
        Arc::clone(&queries),
        Arc::clone(&connectors),
        Arc::clone(&source_secrets),
        Arc::clone(&projects),
        status_rx.clone(),
    )?;
    let agents = Arc::new(open_agents(&layout, user_switch, tool_host)?);
    let _health_server = health_socket
        .map(|path| HealthServer::bind(&path, status_rx, fingerprint))
        .transpose()?;

    let handlers = features::handlers(FeatureContext {
        identity,
        source_secrets,
        projects,
        connectors,
        files,
        agents,
        scripts,
        queries: Arc::clone(&queries),
    });
    let client = Client::new(server, network, credentials, handlers);

    let stop = CancellationToken::new();
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let stopping = stop.clone();
    let stopping_queries = Arc::clone(&queries);
    tokio::spawn(async move {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
        stopping_queries.begin_shutdown();
        stopping.cancel();
    });
    let client_res = client.run(status_tx, stop).await;
    queries.wait_drained(Duration::from_secs(5)).await;
    client_res?;
    tracing::info!("stopped");
    Ok(())
}

fn clean_up_every_hour(files: Arc<Files>) {
    tokio::spawn(async move {
        let mut hour = tokio::time::interval(Duration::from_secs(60 * 60));
        loop {
            hour.tick().await;
            files.clean_up(store::now());
        }
    });
}

fn clean_up_results_every_hour(results: ResultStore) {
    tokio::spawn(async move {
        let mut hour = tokio::time::interval(Duration::from_secs(60 * 60));
        loop {
            hour.tick().await;
            results.cleanup();
        }
    });
}

fn open_agents(
    layout: &DataLayout,
    switch: UserSwitch,
    tool_host: Arc<ToolHost>,
) -> Result<Agents, Box<dyn Error>> {
    let launcher = Launcher::new(layout.clone(), switch);
    let claude = ClaudeAdapter::new(layout.clone(), launcher, ClaudeOptions::default());
    Ok(Agents::new(
        layout.clone(),
        Chats::open(layout)?,
        TurnLimits::default(),
        vec![(AgentKind::Claude, Arc::new(claude))],
    )
    .with_tools(tool_host))
}
