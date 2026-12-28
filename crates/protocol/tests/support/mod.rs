//! Two sides joined by channels instead of a network. Not every test file uses every helper.
#![allow(dead_code)]

use std::{sync::Arc, time::Duration};

use data2dash_protocol::{
    Bytes, Failure, Handlers, Never, Peer, Request,
    limits::Timing,
    peer::Ended,
    transport::{Frame, Transport, TransportError},
};
use futures_util::{SinkExt, stream};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::{sync::mpsc, task::JoinHandle, time::timeout};
use tokio_util::sync::PollSender;
use uuid::Uuid;

pub const SECOND: Duration = Duration::from_secs(1);
pub const MINUTE: Duration = Duration::from_secs(60);

/// One end of the cable, for tests that play a broken or hostile side by hand.
pub struct Raw {
    pub sender: mpsc::Sender<Frame>,
    pub receiver: mpsc::Receiver<Frame>,
}

impl Raw {
    pub async fn send(&self, text: impl Into<String>) {
        let _ = self.sender.send(Frame::Text(text.into())).await;
    }

    pub async fn send_binary(&self, data: impl Into<Bytes>) {
        let _ = self.sender.send(Frame::Binary(data.into())).await;
    }

    /// The next JSON message.
    pub async fn receive(&mut self) -> serde_json::Value {
        loop {
            match self.receiver.recv().await.expect("the connection is open") {
                Frame::Text(text) => return serde_json::from_str(&text).unwrap(),
                Frame::Ping => {}
                other => panic!("{other:?} is not a message"),
            }
        }
    }
}

/// The cable holds one frame in each direction, like a slow network.
pub fn cable() -> (Transport, Raw) {
    let (to_raw, receiver) = mpsc::channel(1);
    let (sender, mut from_raw) = mpsc::channel::<Frame>(1);
    let sink = PollSender::new(to_raw).sink_map_err(|_| TransportError::Lost);
    let stream = stream::poll_fn(move |context| from_raw.poll_recv(context).map(|it| it.map(Ok)));
    (Transport::new(sink, stream), Raw { sender, receiver })
}

/// A connection whose other side is played by the test.
pub fn against_raw(handlers: Handlers) -> (Peer, Raw, JoinHandle<Ended>) {
    let (transport, raw) = cable();
    let (peer, connection) = Peer::new(transport, 1, Arc::new(handlers), Timing::default());
    (peer, raw, tokio::spawn(connection.run()))
}

/// Two connected sides.
pub struct Pair {
    pub left: Peer,
    pub right: Peer,
    pub left_ended: JoinHandle<Ended>,
    pub right_ended: JoinHandle<Ended>,
}

pub fn pair(left: Arc<Handlers>, right: Arc<Handlers>) -> Pair {
    let (left_transport, raw_left) = cable();
    let (right_transport, raw_right) = cable();
    tokio::spawn(forward(raw_left.receiver, raw_right.sender));
    tokio::spawn(forward(raw_right.receiver, raw_left.sender));
    let (left, left_connection) = Peer::new(left_transport, 1, left, Timing::default());
    let (right, right_connection) = Peer::new(right_transport, 1, right, Timing::default());
    Pair {
        left,
        right,
        left_ended: tokio::spawn(left_connection.run()),
        right_ended: tokio::spawn(right_connection.run()),
    }
}

async fn forward(mut from: mpsc::Receiver<Frame>, to: mpsc::Sender<Frame>) {
    while let Some(frame) = from.recv().await {
        if to.send(frame).await.is_err() {
            return;
        }
    }
}

/// A side that asks, connected to one with `handlers`.
pub fn asking(handlers: Handlers) -> Pair {
    pair(Arc::default(), Arc::new(handlers))
}

/// Fails instead of hanging.
pub async fn soon<T>(work: impl Future<Output = T>) -> T {
    timeout(5 * SECOND, work).await.expect("it ends soon")
}

/// Defines a request kind without fields that change its meaning.
macro_rules! kind {
    ($name:ident, $kind:literal, $event:ty, $answer:ty) => {
        #[derive(Debug, Default, Serialize, Deserialize)]
        pub struct $name {
            pub value: u64,
            #[serde(skip)]
            pub key: Option<Uuid>,
        }

        impl Request for $name {
            const KIND: &'static str = $kind;
            type Event = $event;
            type Answer = $answer;

            fn idempotency_key(&self) -> Option<Uuid> {
                self.key
            }
        }
    };
}

kind!(Double, "test.double", Never, u64);
kind!(Count, "test.count", u64, String);
kind!(Total, "test.total", Never, u64);
kind!(Wait, "test.wait", Never, ());
kind!(Flood, "test.flood", Never, ());

pub async fn double(request: Double) -> Result<u64, Failure> {
    Ok(request.value * 2)
}

pub fn decode<T: DeserializeOwned>(value: &serde_json::Value) -> T {
    serde_json::from_value(value.clone()).unwrap()
}
