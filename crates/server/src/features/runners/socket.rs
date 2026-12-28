use std::future::ready;

use axum::extract::ws::{CloseFrame, Message, WebSocket};
use data2dash_protocol::transport::{CloseReason, Frame, Transport, TransportError};
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Error;

pub fn transport(connection: WebSocket) -> Transport {
    let (sink, stream) = connection.split();
    Transport::new(
        sink.sink_map_err(transport_error)
            .with(|frame| ready(Ok(message(frame)))),
        stream.map(|message| message.map(frame).map_err(transport_error)),
    )
}

fn message(frame: Frame) -> Message {
    match frame {
        Frame::Text(text) => Message::text(text),
        Frame::Binary(data) => Message::Binary(data),
        Frame::Ping => Message::Ping(Default::default()),
        Frame::Pong => Message::Pong(Default::default()),
        Frame::Close(reason) => Message::Close(Some(CloseFrame {
            code: reason.code,
            reason: reason.text.into(),
        })),
    }
}

fn frame(message: Message) -> Frame {
    match message {
        Message::Text(text) => Frame::Text(text.as_str().to_owned()),
        Message::Binary(data) => Frame::Binary(data),
        Message::Ping(_) => Frame::Ping,
        Message::Pong(_) => Frame::Pong,
        Message::Close(reason) => Frame::Close(match reason {
            Some(frame) => CloseReason::new(frame.code, frame.reason.as_str()),
            None => CloseReason::new(CloseReason::NO_CODE, ""),
        }),
    }
}

fn transport_error(error: axum::Error) -> TransportError {
    match error.into_inner().downcast_ref::<Error>() {
        Some(Error::Capacity(_)) => TransportError::TooLarge,
        Some(Error::Protocol(_) | Error::Utf8(_)) => TransportError::Invalid,
        _ => TransportError::Lost,
    }
}
