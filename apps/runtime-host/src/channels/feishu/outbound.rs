//! 飞书投递：按分段形态选择消息类型；引用使用平台原生回复。

use assistant_runtime::{ChannelRecipient, ChatFragmentKind, OutboundPart, OutboundQuote};
use serde_json::{Value, json};

use super::api::Client;
use crate::channels::platform::SendFailure;

const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;
const MAX_FILE_BYTES: u64 = 30 * 1024 * 1024;

/// 发送一个分段，返回平台消息 ID。
pub(in crate::channels) async fn send(
    client: &mut Client,
    recipient: &ChannelRecipient,
    kind: ChatFragmentKind,
    content: Vec<OutboundPart>,
    quote: Option<OutboundQuote>,
) -> Result<Option<String>, SendFailure> {
    let (msg_type, body) = match kind {
        ChatFragmentKind::Text => {
            let text = content
                .iter()
                .filter_map(|part| match part {
                    OutboundPart::Text(text) => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            ("text", json!({"text": text}))
        }
        ChatFragmentKind::Image => {
            let [OutboundPart::Image { path, name }] = content.as_slice() else {
                return Err(invalid_fragment());
            };
            let key = upload(client, true, path, name).await?;
            ("image", json!({"image_key": key}))
        }
        ChatFragmentKind::Markdown => ("post", post(client, &content).await?),
        ChatFragmentKind::File => {
            let [OutboundPart::File { path, name, .. }] = content.as_slice() else {
                return Err(invalid_fragment());
            };
            let key = upload(client, false, path, name).await?;
            ("file", json!({"file_key": key}))
        }
    };
    let reply_to = quote.and_then(|quote| quote.remote_message_id);
    let sent = client
        .send_message(recipient, reply_to.as_deref(), msg_type, &body)
        .await;
    match sent {
        // 被引用的消息可能已撤回；平台明确拒绝时内容没有发出，改为不带引用发送。
        Err(SendFailure::Rejected(_)) if reply_to.is_some() => {
            client.send_message(recipient, None, msg_type, &body).await
        }
        sent => sent,
    }
}

/// 图文消息：每项文字或图片各占一段，保持原顺序。
async fn post(client: &mut Client, content: &[OutboundPart]) -> Result<Value, SendFailure> {
    let mut paragraphs = Vec::new();
    for part in content {
        paragraphs.push(match part {
            OutboundPart::Text(text) => json!([{"tag": "text", "text": text}]),
            OutboundPart::Image { path, name } => {
                let key = upload(client, true, path, name).await?;
                json!([{"tag": "img", "image_key": key}])
            }
            OutboundPart::File { .. } => return Err(invalid_fragment()),
        });
    }
    Ok(json!({"zh_cn": {"title": "", "content": paragraphs}}))
}

async fn upload(
    client: &mut Client,
    image: bool,
    path: &str,
    name: &str,
) -> Result<String, SendFailure> {
    let missing = |_| SendFailure::Rejected("file_missing".to_owned());
    let size = tokio::fs::metadata(path).await.map_err(missing)?.len();
    if size == 0 {
        return Err(SendFailure::Rejected("file_empty".to_owned()));
    }
    let limit = if image {
        MAX_IMAGE_BYTES
    } else {
        MAX_FILE_BYTES
    };
    if size > limit {
        return Err(SendFailure::Rejected("file_too_large".to_owned()));
    }
    let bytes = tokio::fs::read(path).await.map_err(missing)?;
    client.upload(image, bytes, name).await
}

fn invalid_fragment() -> SendFailure {
    SendFailure::Rejected("invalid_fragment".to_owned())
}
