//! 一条已建立的钉钉 Stream 会话：心跳、应答与来信转交；重连由共用的连接任务负责。

use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;
use tokio_util::sync::CancellationToken;

use super::api;

/// M0 实测：平台 30 分钟内未发送任何 ping，官方 SDK 由客户端主动保活。
/// 客户端每 30 秒发 WebSocket ping，75 秒内没有收到任何帧即视为连接已失效。
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(30);
const IDLE_LIMIT: Duration = Duration::from_secs(75);

/// 处理一条已建立的 WebSocket，返回断开原因（仅用于诊断日志）。
///
/// 平台的 `disconnect` 系统帧表示即将下线；收到后立即结束本次会话并重连，不等待服务端关闭。
pub(in crate::channels) async fn session<S>(
    socket: tokio_tungstenite::WebSocketStream<S>,
    cancel: &CancellationToken,
    inbound: &tokio::sync::mpsc::Sender<String>,
) -> &'static str
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let (mut sink, mut stream) = socket.split();
    let mut keepalive = tokio::time::interval(KEEPALIVE_INTERVAL);
    keepalive.tick().await;
    let mut last_seen = Instant::now();
    loop {
        tokio::select! {
            () = cancel.cancelled() => {
                let _ = sink.send(Message::Close(None)).await;
                return "cancelled";
            }
            _ = keepalive.tick() => {
                if last_seen.elapsed() >= IDLE_LIMIT {
                    return "idle";
                }
                if sink.send(Message::Ping(Vec::new().into())).await.is_err() {
                    return "ping_failed";
                }
            }
            frame = stream.next() => {
                last_seen = Instant::now();
                match frame {
                    Some(Ok(Message::Text(text))) => {
                        let Ok(frame) = serde_json::from_str::<Value>(&text) else {
                            continue;
                        };
                        // 机器人消息不重推：先交给按序处理的来信队列，再应答。队列满时在此等待，
                        // 由 WebSocket 读背压限制积压；来信任务已退出（连接关闭中）时只应答。
                        if frame["type"] == "CALLBACK"
                            && frame["headers"]["topic"] == api::BOT_TOPIC
                            && let Some(data) = frame["data"].as_str()
                        {
                            let _ = inbound.send(data.to_owned()).await;
                        }
                        match respond(&frame) {
                            Reply::Send(response) => {
                                if sink.send(Message::Text(response.to_string().into())).await.is_err() {
                                    return "send_failed";
                                }
                            }
                            Reply::Disconnect => return "platform_disconnect",
                            Reply::None => {}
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

enum Reply {
    Send(Value),
    Disconnect,
    None,
}

/// 按 Stream 协议应答服务端帧。机器人消息不重推，收到即应答（来信已在此前交给接纳队列）。
fn respond(frame: &Value) -> Reply {
    let headers = &frame["headers"];
    let message_id = headers["messageId"].clone();
    match (frame["type"].as_str(), headers["topic"].as_str()) {
        (Some("SYSTEM"), Some("ping")) => Reply::Send(json!({
            "code": 200,
            "headers": headers,
            "message": "OK",
            "data": frame["data"],
        })),
        (Some("SYSTEM"), Some("disconnect")) => Reply::Disconnect,
        (Some("CALLBACK"), _) => Reply::Send(json!({
            "code": 200,
            "headers": {"messageId": message_id, "contentType": "application/json"},
            "message": "OK",
            "data": json!({"response": null}).to_string(),
        })),
        (Some("EVENT"), _) => Reply::Send(json!({
            "code": 200,
            "headers": {"messageId": message_id, "contentType": "application/json"},
            "message": "OK",
            "data": json!({"status": "SUCCESS", "message": "success"}).to_string(),
        })),
        _ => Reply::None,
    }
}

pub(super) fn urlencode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(byte as char)
            }
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ping_echoes_headers_and_opaque_data() {
        let frame = json!({
            "type": "SYSTEM",
            "headers": {"topic": "ping", "messageId": "m1"},
            "data": "{\"opaque\":\"x\"}",
        });
        let Reply::Send(reply) = respond(&frame) else {
            panic!("ping must be answered");
        };
        assert_eq!(reply["code"], 200);
        assert_eq!(reply["headers"]["messageId"], "m1");
        assert_eq!(reply["data"], "{\"opaque\":\"x\"}");
    }

    #[test]
    fn bot_callback_is_acknowledged_with_null_response() {
        let frame = json!({
            "type": "CALLBACK",
            "headers": {"topic": api::BOT_TOPIC, "messageId": "m2"},
            "data": "{}",
        });
        let Reply::Send(reply) = respond(&frame) else {
            panic!("callback must be acknowledged");
        };
        assert_eq!(reply["headers"]["messageId"], "m2");
        assert_eq!(reply["data"], "{\"response\":null}");
    }

    #[test]
    fn disconnect_ends_session_and_ticket_is_url_encoded() {
        let frame = json!({"type": "SYSTEM", "headers": {"topic": "disconnect"}, "data": "{}"});
        assert!(matches!(respond(&frame), Reply::Disconnect));
        assert_eq!(urlencode("a+b/c="), "a%2Bb%2Fc%3D");
    }
}
