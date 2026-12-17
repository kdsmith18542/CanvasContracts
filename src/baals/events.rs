//! Subscription to a BaaLS node's WebSocket chain-event stream.
//!
//! The node serves events on `ws://127.0.0.1:{ws_port}` (port reported by
//! `/api/v1/health`). Clients send `{"type":"subscribe","channel":C}` for the
//! `blocks`, `transactions` or `mempool` channel and receive
//! `{"type":"event","channel":C,"event":{...}}` frames. BaaLS defines a
//! `ContractEvent` on the `transactions` channel but does not broadcast it
//! yet, so contract-emitted events are not delivered here today.

use crate::error::{CanvasError, CanvasResult};
use std::net::TcpStream;
use std::time::Duration;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

/// Channels the BaaLS WebSocket server accepts.
pub const CHANNELS: [&str; 4] = ["blocks", "transactions", "mempool", "contracts"];

/// One event from the node, e.g. `{"NewBlock": {...}}` on `blocks`.
#[derive(Debug, Clone, PartialEq)]
pub struct ChainEvent {
    pub channel: String,
    pub event: serde_json::Value,
}

/// An open, subscribed event stream.
pub struct EventSubscription {
    socket: WebSocket<MaybeTlsStream<TcpStream>>,
    channels: Vec<String>,
}

fn ws_error(error: impl std::fmt::Display) -> CanvasError {
    CanvasError::Baals(format!("BaaLS event stream error: {}", error))
}

impl EventSubscription {
    /// Connects to `url` and subscribes to every channel, failing if the node
    /// refuses any of them.
    pub fn connect(url: &str, channels: &[String]) -> CanvasResult<Self> {
        if channels.is_empty() {
            return Err(CanvasError::Baals(
                "subscribe to at least one channel (blocks, transactions, mempool, contracts)"
                    .to_string(),
            ));
        }
        if let Some(unknown) = channels.iter().find(|c| !CHANNELS.contains(&c.as_str())) {
            return Err(CanvasError::Baals(format!(
                "unknown BaaLS event channel `{}` (expected blocks, transactions, mempool or contracts)",
                unknown
            )));
        }
        let (socket, _) = tungstenite::connect(url).map_err(|e| {
            CanvasError::Baals(format!("cannot open BaaLS event stream {}: {}", url, e))
        })?;
        let mut subscription = Self {
            socket,
            channels: Vec::new(),
        };
        subscription.set_read_timeout(Some(Duration::from_secs(10)))?;
        for channel in channels {
            let request = serde_json::json!({"type": "subscribe", "channel": channel});
            subscription
                .socket
                .send(Message::Text(request.to_string().into()))
                .map_err(ws_error)?;
            loop {
                let frame = subscription.read_json()?.ok_or_else(|| {
                    CanvasError::Baals("BaaLS event stream closed while subscribing".to_string())
                })?;
                match frame.get("type").and_then(|t| t.as_str()) {
                    Some("subscribed") if frame["channel"] == channel.as_str() => break,
                    Some("error") => {
                        return Err(CanvasError::Baals(format!(
                            "BaaLS refused subscription to `{}`: {}",
                            channel,
                            frame["error"].as_str().unwrap_or("unknown error")
                        )))
                    }
                    // Events for channels already subscribed may arrive first.
                    _ => continue,
                }
            }
            subscription.channels.push(channel.clone());
        }
        subscription.set_read_timeout(None)?;
        Ok(subscription)
    }

    /// Channels this subscription receives.
    pub fn channels(&self) -> &[String] {
        &self.channels
    }

    /// Sets how long [`EventSubscription::next_event`] blocks; `None` waits
    /// indefinitely. A timeout surfaces as an error.
    pub fn set_read_timeout(&mut self, timeout: Option<Duration>) -> CanvasResult<()> {
        match self.socket.get_mut() {
            MaybeTlsStream::Plain(stream) => stream.set_read_timeout(timeout).map_err(ws_error),
            _ => Err(CanvasError::Baals(
                "unsupported BaaLS event stream transport".to_string(),
            )),
        }
    }

    fn read_json(&mut self) -> CanvasResult<Option<serde_json::Value>> {
        loop {
            match self.socket.read() {
                Ok(Message::Text(text)) => {
                    return serde_json::from_str(text.as_str())
                        .map(Some)
                        .map_err(|e| ws_error(format!("invalid frame: {}", e)))
                }
                Ok(Message::Close(_)) => {
                    // tungstenite queues the close reply; send it so the node
                    // sees a clean close instead of waiting for one.
                    let _ = self.socket.flush();
                    return Ok(None);
                }
                Ok(_) => continue,
                Err(tungstenite::Error::ConnectionClosed)
                | Err(tungstenite::Error::AlreadyClosed) => return Ok(None),
                Err(e) => return Err(ws_error(e)),
            }
        }
    }

    /// Blocks until the next chain event; `Ok(None)` once the node closes the
    /// stream. Error frames from the node are returned as errors.
    pub fn next_event(&mut self) -> CanvasResult<Option<ChainEvent>> {
        while let Some(frame) = self.read_json()? {
            match frame.get("type").and_then(|t| t.as_str()) {
                Some("event") => {
                    return Ok(Some(ChainEvent {
                        channel: frame["channel"].as_str().unwrap_or_default().to_string(),
                        event: frame["event"].clone(),
                    }))
                }
                Some("error") => {
                    return Err(CanvasError::Baals(format!(
                        "BaaLS event stream error: {}",
                        frame["error"].as_str().unwrap_or("unknown error")
                    )))
                }
                _ => continue,
            }
        }
        Ok(None)
    }

    /// Closes the stream.
    pub fn close(mut self) -> CanvasResult<()> {
        match self.socket.close(None) {
            Ok(()) | Err(tungstenite::Error::ConnectionClosed) => Ok(()),
            Err(e) => Err(ws_error(e)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unknown_or_empty_channels_before_connecting() {
        assert!(EventSubscription::connect("ws://127.0.0.1:9", &[]).is_err());
        let err = EventSubscription::connect("ws://127.0.0.1:9", &["logs".to_string()])
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("unknown BaaLS event channel"), "{err}");
    }

    #[test]
    fn subscribes_and_reads_events_from_a_server() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut ws = tungstenite::accept(stream).unwrap();
            let request: serde_json::Value =
                serde_json::from_str(ws.read().unwrap().to_text().unwrap()).unwrap();
            assert_eq!(request["type"], "subscribe");
            assert_eq!(request["channel"], "blocks");
            ws.send(Message::Text(
                r#"{"type":"subscribed","channel":"blocks"}"#.into(),
            ))
            .unwrap();
            ws.send(Message::Text(
                r#"{"type":"event","channel":"blocks","event":{"NewBlock":{"hash":"aa","height":3,"timestamp":1,"tx_count":0}}}"#.into(),
            ))
            .unwrap();
            ws.close(None).unwrap();
            let _ = ws.read();
        });

        let mut sub =
            EventSubscription::connect(&format!("ws://{}", addr), &["blocks".to_string()]).unwrap();
        assert_eq!(sub.channels(), ["blocks".to_string()]);
        let event = sub.next_event().unwrap().unwrap();
        assert_eq!(event.channel, "blocks");
        assert_eq!(event.event["NewBlock"]["height"], 3);
        assert!(sub.next_event().unwrap().is_none());
        server.join().unwrap();
    }

    #[test]
    fn refused_subscription_is_an_error() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut ws = tungstenite::accept(stream).unwrap();
            let _ = ws.read().unwrap();
            ws.send(Message::Text(r#"{"type":"error","error":"nope"}"#.into()))
                .unwrap();
            let _ = ws.read();
        });
        let err = EventSubscription::connect(&format!("ws://{}", addr), &["mempool".to_string()])
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("nope"), "{err}");
        server.join().unwrap();
    }
}
