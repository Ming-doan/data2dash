use std::{fs, path::PathBuf, sync::Mutex};

use data2dash_protocol::agents::{AgentStatus, TurnDone, TurnEvent};
use futures_util::future::BoxFuture;
use tokio::time::{Instant, timeout};

use super::*;
use crate::{agents::SessionId, wizard::config_store::AuthMethod};

const SOON: Duration = Duration::from_secs(5);

/// Does what the text of a turn says, and writes down what happens.
#[derive(Default)]
struct Fake {
    log: Mutex<Vec<String>>,
}

impl Fake {
    fn note(&self, line: String) {
        self.log.lock().unwrap().push(line);
    }

    fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }
}

impl AgentAdapter for Fake {
    fn check<'a>(&'a self, _login: &'a Login) -> BoxFuture<'a, Result<AgentStatus, AgentError>> {
        Box::pin(async { Err(AgentError::NotSupported) })
    }

    fn run(
        &self,
        turn: Turn,
        events: mpsc::Sender<AgentEvent>,
        stop: CancellationToken,
    ) -> BoxFuture<'_, Result<TurnDone, AgentError>> {
        Box::pin(async move {
            let session = turn.session.as_ref().map_or("new", |id| &id.0);
            self.note(format!("start {} {session}", turn.text));
            if turn.text == "lost" {
                return Err(AgentError::SessionLost);
            }
            let ready = AgentEvent::Ready {
                session: SessionId(format!("session-{}", turn.text)),
                version: "2.1.355".to_owned(),
                model: None,
            };
            let _ = events.send(ready).await;
            let (command, count) = turn.text.split_once(':').unwrap_or((&turn.text, "0"));
            match command {
                "tools" => {
                    for call in 0..count.parse().unwrap() {
                        let event = TurnEvent::ToolStarted {
                            call_id: call.to_string(),
                            tool: "run_query".to_owned(),
                            input: None,
                        };
                        let _ = events.send(AgentEvent::Progress(event)).await;
                    }
                }
                "flood" => loop {
                    let event = TurnEvent::Text {
                        block: 0,
                        text: "x".to_owned(),
                    };
                    tokio::select! {
                        _ = events.send(AgentEvent::Progress(event)) => {}
                        () = stop.cancelled() => break,
                    }
                },
                "hang" => stop.cancelled().await,
                _ => {}
            }
            if stop.is_cancelled() {
                // As long as it takes to end the programs.
                sleep(Duration::from_millis(100)).await;
                self.note(format!("gone {}", turn.text));
                return Err(AgentError::Cancelled);
            }
            Ok(TurnDone::default())
        })
    }

    fn delete_session<'a>(
        &'a self,
        login: &'a Login,
        session: &'a SessionId,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        self.note(format!("delete {} {}", login.method.as_str(), session.0));
        Box::pin(async { Ok(()) })
    }
}

struct Runner {
    folder: PathBuf,
    layout: DataLayout,
    fake: Arc<Fake>,
}

impl Runner {
    fn new() -> Self {
        let folder = std::env::temp_dir().join(format!("d2d-turns-test-{}", Uuid::now_v7()));
        let layout = DataLayout::init(&folder, None).unwrap();
        let runner = Self {
            folder,
            layout,
            fake: Arc::default(),
        };
        runner.sign_in(AuthMethod::ClaudePlan);
        runner
    }

    fn sign_in(&self, method: AuthMethod) {
        AiConfig::without_provider(method)
            .save(&self.layout)
            .unwrap();
    }

    fn agents(&self, limits: TurnLimits) -> Arc<Agents> {
        let chats = Chats::open(&self.layout).unwrap();
        let fake: Arc<dyn AgentAdapter> = self.fake.clone();
        let adapters = vec![(AgentKind::Claude, fake)];
        Arc::new(Agents::new(self.layout.clone(), chats, limits, adapters))
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

fn message(chat_id: Uuid, text: &str) -> RunTurn {
    RunTurn {
        turn_id: Uuid::now_v7(),
        chat_id,
        project_id: Uuid::nil(),
        text: text.to_owned(),
        user_id: None,
        context: None,
        tool_groups: Vec::new(),
    }
}

fn start(agents: &Arc<Agents>, text: &str) -> (RunningTurn, CancellationToken) {
    let stop = CancellationToken::new();
    let turn = agents.start(message(Uuid::now_v7(), text), stop.clone());
    (turn, stop)
}

async fn finish(mut turn: RunningTurn) -> (Vec<TurnEvent>, Result<TurnDone, AgentError>) {
    let mut events = Vec::new();
    timeout(SOON, async {
        while let Some(event) = turn.events.recv().await {
            events.push(event);
        }
        let result = turn.result().await;
        (events, result)
    })
    .await
    .expect("the turn ends")
}

async fn answer(agents: &Arc<Agents>, turn: RunTurn) -> Result<TurnDone, AgentError> {
    finish(agents.start(turn, CancellationToken::new())).await.1
}

async fn started(turn: &mut RunningTurn) {
    let event = timeout(SOON, turn.events.recv()).await.unwrap();
    assert_eq!(event, Some(TurnEvent::Started { model: None }));
}

#[tokio::test]
async fn stops_after_the_time_limit() {
    let runner = Runner::new();
    let agents = runner.agents(TurnLimits {
        time: Duration::from_millis(100),
        ..TurnLimits::default()
    });

    let (turn, _) = start(&agents, "hang");
    let (_, result) = finish(turn).await;

    assert_eq!(result, Err(AgentError::TimeLimit));
    assert_eq!(runner.fake.log().last().unwrap(), "gone hang");
}

#[tokio::test]
async fn stops_at_the_51st_tool_call() {
    let runner = Runner::new();
    let agents = runner.agents(TurnLimits::default());
    let calls = |events: &[TurnEvent]| {
        let started = |event: &&TurnEvent| matches!(event, TurnEvent::ToolStarted { .. });
        events.iter().filter(started).count()
    };

    let (turn, _) = start(&agents, "tools:50");
    let (events, result) = finish(turn).await;
    assert_eq!((calls(&events), result), (50, Ok(TurnDone::default())));

    let (turn, _) = start(&agents, "tools:51");
    let (events, result) = finish(turn).await;
    assert_eq!((calls(&events), result), (50, Err(AgentError::ToolLimit)));
}

#[tokio::test]
async fn runs_two_turns_and_the_third_waits() {
    let runner = Runner::new();
    let agents = runner.agents(TurnLimits::default());
    let (mut first, stop_first) = start(&agents, "hang");
    let (mut second, _) = start(&agents, "hang");
    started(&mut first).await;
    started(&mut second).await;

    let (mut third, stop_third) = start(&agents, "ok");
    let waiting = timeout(SOON, third.events.recv()).await.unwrap();
    assert_eq!(waiting, Some(TurnEvent::Waiting));
    assert!(!runner.fake.log().contains(&"start ok new".to_owned()));

    stop_first.cancel();
    assert_eq!(finish(first).await.1, Err(AgentError::Cancelled));
    assert_eq!(finish(third).await.1, Ok(TurnDone::default()));
    drop(stop_third);
}

#[tokio::test]
async fn the_eleventh_turn_is_refused() {
    let runner = Runner::new();
    let agents = runner.agents(TurnLimits::default());
    let mut turns: Vec<_> = (0..10).map(|_| start(&agents, "hang")).collect();
    for (turn, _) in &mut turns {
        // Started or waiting. Both have taken their place.
        timeout(SOON, turn.events.recv()).await.unwrap().unwrap();
    }

    let (eleventh, _) = start(&agents, "hang");
    assert_eq!(finish(eleventh).await.1, Err(AgentError::Busy));

    for (turn, stop) in turns {
        stop.cancel();
        assert_eq!(finish(turn).await.1, Err(AgentError::Cancelled));
    }
}

#[tokio::test]
async fn one_turn_for_each_chat() {
    let runner = Runner::new();
    let agents = runner.agents(TurnLimits::default());
    let chat = Uuid::now_v7();
    let stop = CancellationToken::new();
    let mut first = agents.start(message(chat, "hang"), stop.clone());
    started(&mut first).await;

    let second = answer(&agents, message(chat, "ok")).await;
    assert_eq!(second, Err(AgentError::ChatBusy));
    assert_eq!(agents.delete_session(chat).await, Err(AgentError::ChatBusy));

    stop.cancel();
    finish(first).await.1.unwrap_err();
    answer(&agents, message(chat, "ok")).await.unwrap();
}

#[tokio::test]
async fn a_slot_is_free_only_after_the_process_is_gone() {
    let runner = Runner::new();
    let agents = runner.agents(TurnLimits {
        at_once: 1,
        ..TurnLimits::default()
    });
    let (mut first, stop) = start(&agents, "hang");
    started(&mut first).await;
    let (second, _) = start(&agents, "ok");

    stop.cancel();
    // Like the protocol, which drops a handler soon after a cancel.
    drop(first);
    assert_eq!(finish(second).await.1, Ok(TurnDone::default()));

    assert_eq!(
        runner.fake.log(),
        ["start hang new", "gone hang", "start ok new"]
    );
}

#[tokio::test]
async fn dropping_the_events_ends_the_turn() {
    let runner = Runner::new();
    let agents = runner.agents(TurnLimits::default());
    let (mut turn, _stop) = start(&agents, "hang");
    started(&mut turn).await;

    drop(turn);

    let deadline = Instant::now() + SOON;
    while !runner.fake.log().contains(&"gone hang".to_owned()) {
        assert!(Instant::now() < deadline);
        sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn resumes_with_a_new_agents_value_on_the_same_folder() {
    let runner = Runner::new();
    let chat = Uuid::now_v7();
    let first = runner.agents(TurnLimits::default());
    answer(&first, message(chat, "one")).await.unwrap();
    drop(first);

    let after_restart = runner.agents(TurnLimits::default());
    answer(&after_restart, message(chat, "two")).await.unwrap();
    assert_eq!(
        answer(&after_restart, message(chat, "lost")).await,
        Err(AgentError::SessionLost)
    );
    answer(&after_restart, message(chat, "three"))
        .await
        .unwrap();

    assert_eq!(
        runner.fake.log(),
        [
            "start one new",
            "start two session-one",
            "start lost session-two",
            "start three new",
        ]
    );
}

#[tokio::test]
async fn another_login_starts_over() {
    let runner = Runner::new();
    let agents = runner.agents(TurnLimits::default());
    let chat = Uuid::now_v7();
    answer(&agents, message(chat, "one")).await.unwrap();

    runner.sign_in(AuthMethod::AnthropicConsole);
    assert_eq!(
        answer(&agents, message(chat, "two")).await,
        Err(AgentError::SessionLost)
    );
    answer(&agents, message(chat, "three")).await.unwrap();

    assert_eq!(
        runner.fake.log(),
        [
            "start one new",
            "delete claude-plan session-one",
            "start three new",
        ]
    );
}

#[tokio::test]
async fn another_project_is_refused() {
    let runner = Runner::new();
    let agents = runner.agents(TurnLimits::default());
    let chat = Uuid::now_v7();
    answer(&agents, message(chat, "one")).await.unwrap();

    let mut other = message(chat, "two");
    other.project_id = Uuid::now_v7();

    let refused = answer(&agents, other).await.unwrap_err();
    assert_eq!(refused.code(), "invalid_request");
    assert_eq!(runner.fake.log(), ["start one new"]);
}

#[tokio::test]
async fn a_deleted_session_is_forgotten() {
    let runner = Runner::new();
    let agents = runner.agents(TurnLimits::default());
    let chat = Uuid::now_v7();
    answer(&agents, message(chat, "one")).await.unwrap();

    agents.delete_session(chat).await.unwrap();
    agents.delete_session(chat).await.unwrap();
    answer(&agents, message(chat, "two")).await.unwrap();

    assert_eq!(
        runner.fake.log(),
        [
            "start one new",
            "delete claude-plan session-one",
            "start two new",
        ]
    );
}

#[tokio::test]
async fn the_time_limit_works_while_nobody_reads() {
    let runner = Runner::new();
    let agents = runner.agents(TurnLimits {
        time: Duration::from_millis(200),
        ..TurnLimits::default()
    });
    let (turn, _stop) = start(&agents, "flood");
    let RunningTurn { events, done } = turn;

    let result = timeout(SOON, done).await.unwrap().unwrap();

    assert_eq!(result, Err(AgentError::TimeLimit));
    assert_eq!(runner.fake.log().last().unwrap(), "gone flood");
    drop(events);
}
