use std::future::ready;

use data2dash_protocol::{
    limits::MAX_FRAME_BYTES,
    transport::{CloseReason, Frame, Transport, TransportError},
};
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::{
    client_async_with_config,
    tungstenite::{
        Error, Message,
        protocol::{CloseFrame, WebSocketConfig},
    },
};

use super::{BoxStream, ConnectError, ServerAddress};

const BUFFER_BYTES: usize = 128 * 1024;

pub async fn open(server: &ServerAddress, stream: BoxStream) -> Result<Transport, ConnectError> {
    let config = WebSocketConfig::default()
        .read_buffer_size(BUFFER_BYTES)
        .write_buffer_size(BUFFER_BYTES)
        .max_message_size(Some(MAX_FRAME_BYTES))
        .max_frame_size(Some(MAX_FRAME_BYTES));
    let (connection, _) = client_async_with_config(server.websocket_url(), stream, Some(config))
        .await
        .map_err(|error| match error {
            Error::Http(response) => ConnectError::Status(response.status().as_u16()),
            Error::Io(error) => ConnectError::Network(error),
            _ => ConnectError::NoWebsocket,
        })?;
    let (sink, stream) = connection.split();
    Ok(Transport::new(
        sink.sink_map_err(transport_error)
            .with(|frame| ready(Ok(message(frame)))),
        stream.filter_map(|message| {
            ready(match message {
                Ok(message) => frame(message).map(Ok),
                Err(error) => Some(Err(transport_error(error))),
            })
        }),
    ))
}

fn message(frame: Frame) -> Message {
    match frame {
        Frame::Text(text) => Message::text(text),
        Frame::Binary(data) => Message::Binary(data),
        Frame::Ping => Message::Ping(Default::default()),
        Frame::Pong => Message::Pong(Default::default()),
        Frame::Close(reason) => Message::Close(Some(CloseFrame {
            code: reason.code.into(),
            reason: reason.text.into(),
        })),
    }
}

fn frame(message: Message) -> Option<Frame> {
    Some(match message {
        Message::Text(text) => Frame::Text(text.as_str().to_owned()),
        Message::Binary(data) => Frame::Binary(data),
        Message::Ping(_) => Frame::Ping,
        Message::Pong(_) => Frame::Pong,
        Message::Close(reason) => Frame::Close(match reason {
            Some(frame) => CloseReason::new(frame.code.into(), frame.reason.as_str()),
            None => CloseReason::new(CloseReason::NO_CODE, ""),
        }),
        // Only for programs that write raw frames. Reading never returns it.
        Message::Frame(_) => return None,
    })
}

fn transport_error(error: Error) -> TransportError {
    match error {
        Error::Capacity(_) => TransportError::TooLarge,
        Error::Protocol(_) | Error::Utf8(_) => TransportError::Invalid,
        _ => TransportError::Lost,
    }
}
