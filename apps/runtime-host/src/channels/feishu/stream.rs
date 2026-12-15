//! 一条已建立的飞书长连接会话：二进制帧编解码、业务心跳、分包合并与来信转交。
//!
//! 帧格式与处理方式取自官方 SDK；重连由共用的连接任务负责。

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use futures_util::{SinkExt, StreamExt};
use prost::Message as _;
use tokio_tungstenite::tungstenite::Message;
use tokio_util::sync::CancellationToken;

use super::api::StreamEndpoint;

const METHOD_CONTROL: i32 = 0;
const METHOD_DATA: i32 = 1;
/// 平台单个事件的分包数上限；超过视为无效帧。
const MAX_PARTS: usize = 256;

#[derive(Clone, PartialEq, prost::Message)]
struct Header {
    #[prost(string, required, tag = "1")]
    key: String,
    #[prost(string, required, tag = "2")]
    value: String,
}

#[derive(Clone, PartialEq, prost::Message)]
struct Frame {
    #[prost(uint64, required, tag = "1")]
    seq_id: u64,
    #[prost(uint64, required, tag = "2")]
    log_id: u64,
    #[prost(int32, required, tag = "3")]
    service: i32,
    #[prost(int32, required, tag = "4")]
    method: i32,
    #[prost(message, repeated, tag = "5")]
    headers: Vec<Header>,
    #[prost(string, optional, tag = "6")]
    payload_encoding: Option<String>,
    #[prost(string, optional, tag = "7")]
    payload_type: Option<String>,
    #[prost(bytes = "vec", optional, tag = "8")]
    payload: Option<Vec<u8>>,
    #[prost(string, optional, tag = "9")]
    log_id_new: Option<String>,
}

impl Frame {
    fn header(&self, key: &str) -> &str {
        self.headers
            .iter()
            .find(|header| header.key == key)
            .map_or("", |header| header.value.as_str())
    }

    fn number(&self, key: &str) -> usize {
        self.header(key).parse().unwrap_or_default()
    }

    fn ping(service: i32) -> Self {
        Self {
            service,
            method: METHOD_CONTROL,
            headers: vec![Header {
                key: "type".to_owned(),
                value: "ping".to_owned(),
            }],
            ..Self::default()
        }
    }

    /// 原帧带上结果即为确认。
    fn acknowledge(mut self) -> Self {
        self.payload = Some(br#"{"code":200}"#.to_vec());
        self
    }
}

/// 尚未收齐的分包，只在本次连接内有效。
#[derive(Default)]
struct Parts(HashMap<String, Vec<Option<Vec<u8>>>>);

impl Parts {
    /// 收齐一个事件时返回完整内容。
    fn push(&mut self, frame: &Frame) -> Option<Vec<u8>> {
        let payload = frame.payload.clone().unwrap_or_default();
        let (total, index) = (frame.number("sum"), frame.number("seq"));
        if total <= 1 {
            return Some(payload);
        }
        if total > MAX_PARTS || index >= total {
            return None;
        }
        let id = frame.header("message_id").to_owned();
        let parts = self.0.entry(id.clone()).or_default();
        parts.resize(total, None);
        parts[index] = Some(payload);
        if parts.iter().any(Option::is_none) {
            return None;
        }
        let parts = self.0.remove(&id)?;
        Some(parts.into_iter().flatten().flatten().collect())
    }
}

/// 处理一条已建立的 WebSocket，返回断开原因（仅用于诊断日志）。
pub(in crate::channels) async fn session<S>(
    socket: tokio_tungstenite::WebSocketStream<S>,
    endpoint: &StreamEndpoint,
    cancel: &CancellationToken,
    inbound: &tokio::sync::mpsc::Sender<String>,
) -> &'static str
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let (mut sink, mut stream) = socket.split();
    // 平台对每次心跳都有应答；超过两个周期没有任何帧即视为连接已失效。
    let idle_limit: Duration = endpoint.ping_interval * 2 + Duration::from_secs(10);
    let mut keepalive = tokio::time::interval(endpoint.ping_interval);
    let mut last_seen = Instant::now();
    let mut parts = Parts::default();
    loop {
        tokio::select! {
            () = cancel.cancelled() => {
                let _ = sink.send(Message::Close(None)).await;
                return "cancelled";
            }
            _ = keepalive.tick() => {
                if last_seen.elapsed() >= idle_limit {
                    return "idle";
                }
                let ping = Frame::ping(endpoint.service_id).encode_to_vec();
                if sink.send(Message::Binary(ping.into())).await.is_err() {
                    return "ping_failed";
                }
            }
            message = stream.next() => {
                last_seen = Instant::now();
                match message {
                    Some(Ok(Message::Binary(bytes))) => {
                        let Ok(frame) = Frame::decode(bytes) else {
                            continue;
                        };
                        if frame.method != METHOD_DATA || frame.header("type") != "event" {
                            continue;
                        }
                        let Some(payload) = parts.push(&frame) else {
                            continue;
                        };
                        // 先交给按序处理的来信队列，再确认；重复推送由 Runtime 的来信去重处理。
                        if let Ok(data) = String::from_utf8(payload) {
                            let _ = inbound.send(data).await;
                        }
                        let reply = frame.acknowledge().encode_to_vec();
                        if sink.send(Message::Binary(reply.into())).await.is_err() {
                            return "send_failed";
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => return "closed",
                    Some(Err(_)) => return "read_failed",
                    Some(Ok(_)) => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(total: usize, index: usize, payload: &str) -> Frame {
        let header = |key: &str, value: String| Header {
            key: key.to_owned(),
            value,
        };
        Frame {
            method: METHOD_DATA,
            headers: vec![
                header("message_id", "m1".to_owned()),
                header("sum", total.to_string()),
                header("seq", index.to_string()),
            ],
            payload: Some(payload.as_bytes().to_vec()),
            ..Frame::default()
        }
    }

    #[test]
    fn split_events_are_joined_in_order() {
        let mut parts = Parts::default();
        assert_eq!(parts.push(&part(1, 0, "whole")).unwrap(), b"whole");
        assert_eq!(parts.push(&part(2, 1, "b")), None);
        assert_eq!(parts.push(&part(2, 0, "a")).unwrap(), b"ab");
        assert_eq!(parts.push(&part(2, 5, "x")), None);
        assert!(parts.0.is_empty());
    }

    #[test]
    fn required_fields_are_encoded_even_when_zero() {
        // proto2 必填字段即使为零也要写出，否则平台拒收心跳。
        let bytes = Frame::ping(7).encode_to_vec();
        assert!(bytes.starts_with(&[8, 0, 16, 0, 24, 7, 32, 0]));
        assert_eq!(Frame::decode(bytes.as_slice()).unwrap(), Frame::ping(7));
    }
}
