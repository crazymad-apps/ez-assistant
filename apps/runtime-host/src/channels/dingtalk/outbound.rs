//! 钉钉投递：按分段形态选择消息模板（v0.35.0 F01 M3）。
//!
//! M0 实测文件不限扩展名、上限约 20MB，无扩展名时 `fileType` 填 `file`；发信没有原生引用，
//! 引用以一行摘要呈现。

use assistant_runtime::{ChannelRecipient, ChatFragmentKind, OutboundPart, OutboundQuote};
use serde_json::json;

use super::api::TokenCache;
use crate::channels::platform::SendFailure;

/// M0 实测：超过约 20MB 的媒体上传被平台网关拒绝。
pub(crate) const MAX_FILE_BYTES: u64 = 20 * 1024 * 1024;

/// 发送一个分段，返回平台回执（`processQueryKey`）。
pub(crate) async fn send(
    tokens: &mut TokenCache,
    recipient: &ChannelRecipient,
    kind: ChatFragmentKind,
    content: Vec<OutboundPart>,
    quote: Option<OutboundQuote>,
) -> Result<Option<String>, SendFailure> {
    let quote_line = quote.map(|quote| format!("「{}」", quote.summary));
    match kind {
        ChatFragmentKind::Text => {
            let mut text = content
                .iter()
                .filter_map(|part| match part {
                    OutboundPart::Text(text) => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            if let Some(line) = quote_line {
                text = format!("{line}\n{text}");
            }
            tokens
                .send_message(recipient, "sampleText", json!({"content": text}))
                .await
        }
        ChatFragmentKind::Image if quote_line.is_none() => {
            let [OutboundPart::Image { path, name }] = content.as_slice() else {
                return Err(SendFailure::Rejected("invalid_fragment".to_owned()));
            };
            let media_id = upload(tokens, "image", path, name, None).await?;
            tokens
                .send_message(recipient, "sampleImageMsg", json!({"photoURL": media_id}))
                .await
        }
        // 带引用的单图改用 Markdown，把引用摘要放在图片前。
        ChatFragmentKind::Image | ChatFragmentKind::Markdown => {
            let mut lines = Vec::new();
            if let Some(line) = &quote_line {
                lines.push(escape(line));
            }
            let mut title = None;
            for part in &content {
                match part {
                    OutboundPart::Text(text) => {
                        title.get_or_insert_with(|| text.chars().take(20).collect::<String>());
                        lines.push(escape(text));
                    }
                    OutboundPart::Image { path, name } => {
                        let media_id = upload(tokens, "image", path, name, None).await?;
                        lines.push(format!("![图片]({media_id})"));
                    }
                    OutboundPart::File { .. } => {
                        return Err(SendFailure::Rejected("invalid_fragment".to_owned()));
                    }
                }
            }
            tokens
                .send_message(
                    recipient,
                    "sampleMarkdown",
                    json!({"title": title.unwrap_or_else(|| "图片".to_owned()), "text": lines.join("\n\n")}),
                )
                .await
        }
        ChatFragmentKind::File => {
            let [
                OutboundPart::File {
                    path,
                    name,
                    size_bytes,
                },
            ] = content.as_slice()
            else {
                return Err(SendFailure::Rejected("invalid_fragment".to_owned()));
            };
            let media_id = upload(tokens, "file", path, name, Some(*size_bytes)).await?;
            let file_type = std::path::Path::new(name)
                .extension()
                .and_then(|e| e.to_str())
                .filter(|e| !e.is_empty())
                .unwrap_or("file")
                .to_owned();
            tokens
                .send_message(
                    recipient,
                    "sampleFile",
                    json!({"mediaId": media_id, "fileName": name, "fileType": file_type}),
                )
                .await
        }
    }
}

async fn upload(
    tokens: &mut TokenCache,
    media_type: &str,
    path: &str,
    name: &str,
    size_bytes: Option<u64>,
) -> Result<String, SendFailure> {
    let size = match size_bytes {
        Some(size) => size,
        None => tokio::fs::metadata(path)
            .await
            .map_err(|_| SendFailure::Rejected("file_missing".to_owned()))?
            .len(),
    };
    if size > MAX_FILE_BYTES {
        return Err(SendFailure::Rejected("file_too_large".to_owned()));
    }
    let bytes = tokio::fs::read(path)
        .await
        .map_err(|_| SendFailure::Rejected("file_missing".to_owned()))?;
    tokens.upload_media(media_type, bytes, name).await
}

/// Markdown 中按普通文字呈现：转义会被解释为格式的字符。
fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(
            c,
            '\\' | '*' | '_' | '`' | '[' | ']' | '#' | '>' | '!' | '|'
        ) {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_escapes_formatting_characters() {
        assert_eq!(escape("a*b_c [x]"), "a\\*b\\_c \\[x\\]");
    }
}
