use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, WebSocket, close_code};
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use tokio::{
    sync::mpsc,
    time::{Instant, interval_at, timeout},
};
use tokio_util::sync::CancellationToken;

use super::outbox::{Outbox, Queued};

const HEARTBEAT: Duration = Duration::from_secs(25);
/// Browsers answer each ping, so a longer silence means that the connection is dead.
const SILENCE_LIMIT: Duration = Duration::from_secs(60);
/// Page scripts cannot see pings, so they watch for this message.
const HEARTBEAT_MESSAGE: &str = r#"{"type":"heartbeat"}"#;

/// Serves until the browser is gone, the server stops or `ended` returns: the login is over.
pub async fn run(
    connection: WebSocket,
    outbox: Outbox,
    queued: mpsc::Receiver<Queued>,
    shutdown: CancellationToken,
    ended: impl Future,
) {
    let (sink, stream) = connection.split();

    tokio::select! {
        () = write(sink, queued, shutdown, ended) => {}
        () = read(stream) => {}
        () = beat(&outbox) => {}
        () = outbox.overflowed() => tracing::warn!("a browser reads too slowly"),
    }
}

async fn write(
    mut sink: impl Sink<Message> + Unpin,
    mut queued: mpsc::Receiver<Queued>,
    shutdown: CancellationToken,
    ended: impl Future,
) {
    tokio::pin!(ended);
    loop {
        let queued = tokio::select! {
            // A login that is over comes before the events that wait.
            biased;
            () = shutdown.cancelled() => return close(sink, close_code::AWAY, "server stops").await,
            _ = &mut ended => return close(sink, close_code::POLICY, "session ended").await,
            queued = queued.recv() => queued,
        };
        let Some(Queued { message, _room }) = queued else {
            return;
        };
        if sink.send(message).await.is_err() {
            return;
        }
    }
}

async fn close(mut sink: impl Sink<Message> + Unpin, code: u16, reason: &'static str) {
    let goodbye = CloseFrame {
        code,
        reason: reason.into(),
    };
    let _ = sink.send(Message::Close(Some(goodbye))).await;
}

/// The browser has nothing to say yet. Reading still answers its pings and close messages.
async fn read<E>(mut stream: impl Stream<Item = Result<Message, E>> + Unpin) {
    while let Ok(Some(Ok(_))) = timeout(SILENCE_LIMIT, stream.next()).await {}
}

async fn beat(outbox: &Outbox) {
    let mut ticks = interval_at(Instant::now() + HEARTBEAT, HEARTBEAT);
    loop {
        ticks.tick().await;
        outbox.push(Message::Ping(Default::default()));
        outbox.push(Message::text(HEARTBEAT_MESSAGE));
    }
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use futures_util::{FutureExt, stream};

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_heartbeat_is_queued_every_25_seconds() {
        let (outbox, mut queued) = Outbox::new();
        let beating = tokio::spawn(async move { beat(&outbox).await });
        let started = Instant::now();

        for beats in 1..=2 {
            let ping = queued.recv().await.unwrap().message;
            assert!(matches!(ping, Message::Ping(_)));
            let message = queued.recv().await.unwrap().message;
            assert_eq!(message, Message::text(HEARTBEAT_MESSAGE));
            assert_eq!(started.elapsed(), HEARTBEAT * beats);
        }
        beating.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn a_silent_browser_is_dropped_after_60_seconds() {
        let started = Instant::now();

        read(stream::pending::<Result<Message, Infallible>>()).await;

        assert_eq!(started.elapsed(), SILENCE_LIMIT);
    }

    #[test]
    fn a_stop_sends_a_close_message() {
        let mut sent = Vec::new();
        let sink = futures_util::sink::unfold(&mut sent, |sent, message| async move {
            sent.push(message);
            Ok::<_, Infallible>(sent)
        });
        let (_outbox, queued) = Outbox::new();
        let shutdown = CancellationToken::new();
        shutdown.cancel();

        write(
            Box::pin(sink),
            queued,
            shutdown,
            std::future::pending::<()>(),
        )
        .now_or_never()
        .unwrap();

        assert!(matches!(
            sent.as_slice(),
            [Message::Close(Some(frame))] if frame.code == close_code::AWAY
        ));
    }

    #[test]
    fn the_end_of_a_session_comes_before_waiting_events() {
        let mut sent = Vec::new();
        let sink = futures_util::sink::unfold(&mut sent, |sent, message| async move {
            sent.push(message);
            Ok::<_, Infallible>(sent)
        });
        let (outbox, queued) = Outbox::new();
        outbox.push(Message::text("event"));

        write(
            Box::pin(sink),
            queued,
            CancellationToken::new(),
            std::future::ready(()),
        )
        .now_or_never()
        .unwrap();

        assert!(matches!(
            sent.as_slice(),
            [Message::Close(Some(frame))] if frame.code == close_code::POLICY
        ));
    }
}
