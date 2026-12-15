//! 一条连接的来信处理：配对码匹配、主人筛选、附件下载与 Runtime 接纳。
//!
//! 每条连接一个来信任务，按到达顺序逐条处理（2026-12-01 用户确认）：附件下载完成后才处理下一条，
//! 大文件会让后续消息晚到但顺序不乱。平台不重推机器人消息，Host 退出时队列中未处理的来信丢失，
//! 与断线等同。

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use assistant_protocol::{AssistantChannelId, AssistantChatInputPart, AssistantId};
use assistant_runtime::{
    ChannelAcceptance, ChannelGroup, ChannelInbound, ChannelQuote, ChannelSenderClass,
    StagedBlobUpload,
};
use futures_util::StreamExt;
use sha2::Digest;
use tokio::{io::AsyncWriteExt, sync::mpsc};

use super::{
    Shared,
    platform::{Incoming, IncomingGroup, Item, PlatformClient},
};

/// 配对码有效期与允许的错误次数。
pub(super) const PAIRING_TTL: Duration = Duration::from_secs(10 * 60);
const PAIRING_MAX_FAILURES: u32 = 5;
/// 单个来信附件上限，与内置 IM 上传一致。
const MAX_ATTACHMENT_BYTES: u64 = 1024 * 1024 * 1024;
const DOWNLOAD_ATTEMPTS: u32 = 3;

/// 仅内存的配对码；Host 重启即失效。
pub(super) struct Pairing {
    pub(super) code: String,
    pub(super) expires_at: Instant,
    pub(super) failures: u32,
}

/// 配对码匹配的结果。
#[derive(Debug, Eq, PartialEq)]
enum PairingOutcome {
    /// 没有有效配对码，或正文不像配对码：按普通来信处理。
    NotPairing,
    Matched,
    Mismatched,
}

pub(super) struct InboundTask {
    pub(super) shared: Arc<Shared>,
    pub(super) channel_id: AssistantChannelId,
    pub(super) client: PlatformClient,
    /// 平台中文名，用于回复和附件占位文字。
    pub(super) platform: &'static str,
    pub(super) staging: PathBuf,
    /// 已查到的联系人姓名和群名；查询失败不缓存，下次来信再查。
    pub(super) names: HashMap<String, String>,
}

impl InboundTask {
    /// 处理来信直到连接任务关闭发送端。
    pub(super) async fn run(mut self, mut frames: mpsc::Receiver<String>) {
        while let Some(data) = frames.recv().await {
            let Some(incoming) = self.client.parse(&data).await else {
                eprintln!(
                    "event=channel_message_unparsed channel_id={}",
                    self.channel_id
                );
                continue;
            };
            self.handle(incoming).await;
        }
    }

    async fn handle(&mut self, incoming: Incoming) {
        let channel_id = self.channel_id.clone();
        let message_id = incoming.message_id.clone();
        let Some(sender) = incoming.sender_account.clone() else {
            eprintln!(
                "event=channel_message_ignored channel_id={channel_id} message_id={message_id} reason=no_account"
            );
            return;
        };
        let group = match &incoming.group {
            None => None,
            Some(group) if group.mentioned => match self.open_group(group).await {
                Some(registered) => Some((group.account.clone(), registered)),
                None => return,
            },
            Some(_) => {
                eprintln!(
                    "event=channel_message_ignored channel_id={channel_id} message_id={message_id} reason=not_mentioned"
                );
                return;
            }
        };
        // 配对码只在单聊中识别。
        let pairing = match group {
            Some(_) => PairingOutcome::NotPairing,
            None => self.match_pairing(&incoming),
        };
        match pairing {
            PairingOutcome::Matched => {
                self.complete_pairing(sender, incoming.sender_name).await;
                return;
            }
            PairingOutcome::Mismatched => {
                self.reply(&sender, "配对码无效，请在助理设置中重新获取。")
                    .await;
                return;
            }
            PairingOutcome::NotPairing => {}
        }
        // 先按主人绑定与接待设置预判，只为主人和可接待的联系人下载附件；Runtime 接纳时再次判定。
        let class = match self
            .shared
            .runtime
            .classify_channel_sender(&self.channel_id, &sender)
            .await
        {
            Ok(class) => class,
            Err(error) => {
                eprintln!(
                    "event=channel_message_classify_failed channel_id={channel_id} message_id={message_id} error={error}"
                );
                return;
            }
        };
        let (assistant_id, is_owner) = match (class, &group) {
            (ChannelSenderClass::Owner(assistant_id), _) => (assistant_id, true),
            (ChannelSenderClass::Contact(assistant_id), _) => (assistant_id, false),
            // 群成员能否得到回复只看群是否启用，与「接待联系人」无关。
            (ChannelSenderClass::Ignored, Some((_, group))) => (group.assistant_id.clone(), false),
            (ChannelSenderClass::Ignored, None) => {
                eprintln!(
                    "event=channel_message_ignored channel_id={channel_id} message_id={message_id} reason=not_received"
                );
                return;
            }
        };
        let mut sender_name = incoming.sender_name.clone();
        if sender_name.trim().is_empty() && !is_owner {
            sender_name = self.contact_name(&sender).await;
        }
        let mut parts = Vec::new();
        if let (Some((_, group)), Some((quoted_id, _))) = (&group, &incoming.quote) {
            parts = self.group_quote(group, quoted_id, incoming.quoted).await;
        }
        parts.extend(
            self.input_parts(&assistant_id, &message_id, incoming.items)
                .await,
        );
        if parts.is_empty() {
            parts.push(AssistantChatInputPart::Text {
                text: "[只 @ 了助理]".to_owned(),
            });
        }
        let accepted = self
            .shared
            .runtime
            .accept_channel_message(ChannelInbound {
                channel_id: self.channel_id.clone(),
                sender_account: sender,
                sender_name,
                group_account: group.map(|(account, _)| account),
                remote_message_id: incoming.message_id.clone(),
                parts,
                quote: incoming
                    .quote
                    .map(|(remote_message_id, text)| ChannelQuote {
                        remote_message_id,
                        text,
                    }),
            })
            .await;
        match accepted {
            Ok(ChannelAcceptance::Accepted(message)) => eprintln!(
                "event=channel_message_accepted channel_id={channel_id} message_id={message_id} chat_message_id={}",
                message.message_id
            ),
            Ok(ChannelAcceptance::NotOwner) => eprintln!(
                "event=channel_message_ignored channel_id={channel_id} message_id={message_id} reason=not_received"
            ),
            Err(error) => eprintln!(
                "event=channel_message_accept_failed channel_id={channel_id} message_id={message_id} error={error}"
            ),
        }
    }

    /// 登记有人 @ 了助理的群；停用的群不再处理。
    async fn open_group(&mut self, incoming: &IncomingGroup) -> Option<ChannelGroup> {
        let account = &incoming.account;
        let name = if incoming.name.trim().is_empty() {
            self.group_name(account).await
        } else {
            incoming.name.clone()
        };
        let group = match self
            .shared
            .runtime
            .register_channel_group(&self.channel_id, account, &name)
            .await
        {
            Ok(group) => group,
            Err(error) => {
                eprintln!(
                    "event=channel_group_register_failed channel_id={} error={error}",
                    self.channel_id
                );
                return None;
            }
        };
        if group.enabled {
            return Some(group);
        }
        eprintln!(
            "event=channel_message_ignored channel_id={} reason=group_disabled",
            self.channel_id
        );
        None
    }

    /// 群里被引用的消息可能没有 @ 过助理，本地没有记录时读取原文并标明是引用。
    async fn group_quote(
        &mut self,
        group: &ChannelGroup,
        quoted_id: &str,
        quoted: Option<Vec<Item>>,
    ) -> Vec<AssistantChatInputPart> {
        let quote = |text: &str| AssistantChatInputPart::Text {
            text: format!("「引用」{text}"),
        };
        match self
            .shared
            .runtime
            .has_group_message(group, self.client.platform(), quoted_id)
            .await
        {
            Ok(true) => return Vec::new(),
            Ok(false) => {}
            Err(error) => eprintln!(
                "event=channel_quote_lookup_failed channel_id={} error={error}",
                self.channel_id
            ),
        }
        let items = match quoted {
            Some(items) => Some(items),
            None => self.client.quoted_items(quoted_id).await,
        };
        let Some(items) = items else {
            return vec![quote("[原文未能读取]")];
        };
        let mut parts = Vec::new();
        for part in self
            .input_parts(&group.assistant_id, quoted_id, items)
            .await
        {
            match part {
                AssistantChatInputPart::Text { text } => parts.push(quote(&text)),
                attachment => parts.extend([quote(""), attachment]),
            }
        }
        parts
    }

    /// 把来信内容转成 IM 输入，附件在原位置下载。
    async fn input_parts(
        &mut self,
        assistant_id: &AssistantId,
        message_id: &str,
        items: Vec<Item>,
    ) -> Vec<AssistantChatInputPart> {
        let mut parts = Vec::new();
        for item in items {
            parts.push(match item {
                Item::Text(text) => AssistantChatInputPart::Text { text },
                Item::Image { resource } => {
                    let name = format!("{}图片", self.platform);
                    match self
                        .fetch(assistant_id, message_id, &resource, &name, true)
                        .await
                    {
                        Some((file_id, true)) => AssistantChatInputPart::Image { file_id },
                        Some((file_id, false)) => AssistantChatInputPart::File { file_id },
                        None => AssistantChatInputPart::Text {
                            text: "[图片未能取得]".to_owned(),
                        },
                    }
                }
                Item::File { resource, name } => match self
                    .fetch(assistant_id, message_id, &resource, &name, false)
                    .await
                {
                    Some((file_id, _)) => AssistantChatInputPart::File { file_id },
                    None => AssistantChatInputPart::Text {
                        text: format!("[文件未能取得：{name}]"),
                    },
                },
                Item::Unsupported(kind) => AssistantChatInputPart::Text {
                    text: format!(
                        "[{}发来暂不支持的内容：{}]",
                        self.platform,
                        unsupported_label(&kind)
                    ),
                },
            });
        }
        parts
    }

    /// 在同一临界区内核对并消费配对码：过期即删除，连续错误达到上限后作废。
    fn match_pairing(&self, incoming: &Incoming) -> PairingOutcome {
        let Some(text) = incoming.plain_text().map(str::trim) else {
            return PairingOutcome::NotPairing;
        };
        if text.len() != 6 || !text.bytes().all(|b| b.is_ascii_digit()) {
            return PairingOutcome::NotPairing;
        }
        let mut pairings = self.shared.lock_pairings();
        let Some(pairing) = pairings.get_mut(&self.channel_id) else {
            return PairingOutcome::NotPairing;
        };
        if pairing.expires_at <= Instant::now() {
            pairings.remove(&self.channel_id);
            return PairingOutcome::NotPairing;
        }
        if pairing.code == text {
            pairings.remove(&self.channel_id);
            return PairingOutcome::Matched;
        }
        pairing.failures += 1;
        if pairing.failures >= PAIRING_MAX_FAILURES {
            pairings.remove(&self.channel_id);
        }
        PairingOutcome::Mismatched
    }

    async fn complete_pairing(&mut self, account: String, display_name: String) {
        let name = if display_name.trim().is_empty() {
            self.client
                .display_name(&account)
                .await
                .unwrap_or_else(|| format!("{}用户", self.platform))
        } else {
            display_name
        };
        match self
            .shared
            .runtime
            .bind_channel_owner(self.channel_id.clone(), account.clone(), name)
            .await
        {
            Ok(_) => {
                let text = format!("已绑定为主人。现在可以在{}里和助理私聊了。", self.platform);
                self.reply(&account, &text).await
            }
            Err(error) => {
                eprintln!(
                    "event=channel_pairing_failed channel_id={} error={error}",
                    self.channel_id
                );
                self.reply(&account, "配对没有完成，请在助理设置中重新获取配对码。")
                    .await;
            }
        }
    }

    async fn contact_name(&mut self, account: &str) -> String {
        if let Some(name) = self.names.get(account) {
            return name.clone();
        }
        let Some(name) = self.client.display_name(account).await else {
            return String::new();
        };
        self.names.insert(account.to_owned(), name.clone());
        name
    }

    async fn group_name(&mut self, account: &str) -> String {
        if let Some(name) = self.names.get(account) {
            return name.clone();
        }
        let Some(name) = self.client.group_name(account).await else {
            return String::new();
        };
        self.names.insert(account.to_owned(), name.clone());
        name
    }

    async fn reply(&mut self, account: &str, text: &str) {
        if let Err(error) = self.client.send_text(account, text).await {
            eprintln!(
                "event=channel_reply_failed channel_id={} error={error:?}",
                self.channel_id
            );
        }
    }

    /// 下载一个来信附件并登记为助理的 IM 文件；返回文件 ID 与是否为可展示的图片。
    /// 失败重试有限次数，仍失败返回 `None`，由调用方在原位置放文字说明。
    async fn fetch(
        &mut self,
        assistant_id: &AssistantId,
        message_id: &str,
        resource: &str,
        name: &str,
        image: bool,
    ) -> Option<(assistant_protocol::AssistantFileId, bool)> {
        for attempt in 1..=DOWNLOAD_ATTEMPTS {
            match self
                .download(assistant_id, message_id, resource, name, image)
                .await
            {
                Ok(result) => return Some(result),
                Err(reason) => eprintln!(
                    "event=channel_attachment_download_failed channel_id={} attempt={attempt} reason={reason}",
                    self.channel_id
                ),
            }
        }
        None
    }

    async fn download(
        &mut self,
        assistant_id: &AssistantId,
        message_id: &str,
        resource: &str,
        name: &str,
        image: bool,
    ) -> Result<(assistant_protocol::AssistantFileId, bool), &'static str> {
        let response = self.client.download(message_id, resource, image).await?;
        let (path, mut file) = staging_file(&self.staging).await.map_err(|_| "staging")?;
        let mut hasher = crate::attachment_hash::new_hasher(name);
        let mut size_bytes = 0_u64;
        let mut body = response.bytes_stream();
        while let Some(chunk) = body.next().await {
            let chunk = chunk.map_err(|_| "stream")?;
            size_bytes = size_bytes
                .checked_add(chunk.len() as u64)
                .filter(|size| *size <= MAX_ATTACHMENT_BYTES)
                .ok_or("too_large")?;
            hasher.update(&chunk);
            file.write_all(&chunk).await.map_err(|_| "write")?;
        }
        file.flush().await.map_err(|_| "write")?;
        file.sync_all().await.map_err(|_| "write")?;
        drop(file);
        let sniff_path = path.to_path_buf();
        let media_type =
            tokio::task::spawn_blocking(move || crate::image::sniff_media_type(&sniff_path))
                .await
                .ok()
                .and_then(Result::ok);
        let is_image = matches!(
            media_type.as_deref(),
            Some("image/png" | "image/jpeg" | "image/webp" | "image/gif")
        );
        let original_name = attachment_name(name, media_type.as_deref());
        // Blob 哈希包含文件名：补了扩展名或清理过字符时，按最终名称重算（流式读取暂存文件）。
        let blob_hash = if original_name == name {
            format!("{:x}", hasher.finalize())
        } else {
            rehash(&path, &original_name).await.map_err(|_| "rehash")?
        };
        let stored = self
            .shared
            .runtime
            .upload_chat_file(
                assistant_id.clone(),
                StagedBlobUpload {
                    original_name,
                    staging_path: path.to_string_lossy().into_owned(),
                    blob_hash,
                    size_bytes,
                    media_type,
                },
            )
            .await
            .map_err(|error| {
                eprintln!(
                    "event=channel_attachment_register_failed channel_id={} error={error}",
                    self.channel_id
                );
                "register"
            })?;
        // Runtime 已把暂存文件搬入 Blob；TempPath 在此释放，路径不存在时清理是 no-op。
        drop(path);
        Ok((stored.file_id, is_image))
    }
}

async fn rehash(path: &Path, original_name: &str) -> std::io::Result<String> {
    use tokio::io::AsyncReadExt;
    let mut file = tokio::fs::File::open(path).await?;
    let mut hasher = crate::attachment_hash::new_hasher(original_name);
    let mut buffer = vec![0_u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// 暂存文件与内置 IM 上传使用同一目录，由 TempPath 在失败或取消时清理。
async fn staging_file(directory: &Path) -> std::io::Result<(tempfile::TempPath, tokio::fs::File)> {
    let directory = directory.to_path_buf();
    let (file, path) = tokio::task::spawn_blocking(move || {
        std::fs::create_dir_all(&directory)?;
        tempfile::Builder::new()
            .suffix(".part")
            .tempfile_in(directory)
            .map(|file| file.into_parts())
    })
    .await
    .map_err(std::io::Error::other)??;
    Ok((path, tokio::fs::File::from_std(file)))
}

/// 平台文件名不得含路径分隔符；图片没有文件名时按类型补扩展名。
fn attachment_name(name: &str, media_type: Option<&str>) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| if c == '/' || c == '\\' { '_' } else { c })
        .collect();
    let cleaned = cleaned.trim();
    let base = if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        "未命名文件"
    } else {
        cleaned
    };
    let extension = match media_type {
        Some("image/png") => Some("png"),
        Some("image/jpeg") => Some("jpg"),
        Some("image/webp") => Some("webp"),
        Some("image/gif") => Some("gif"),
        _ => None,
    };
    match extension {
        Some(extension) if !base.contains('.') => format!("{base}.{extension}"),
        _ => base.chars().take(255).collect(),
    }
}

fn unsupported_label(kind: &str) -> &str {
    match kind {
        "audio" => "语音",
        "video" | "media" => "视频",
        _ => "其他类型的消息",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachment_names_are_safe_and_images_get_extensions() {
        assert_eq!(
            attachment_name("钉钉图片", Some("image/png")),
            "钉钉图片.png"
        );
        assert_eq!(attachment_name("../a/b.xlsx", None), ".._a_b.xlsx");
        assert_eq!(attachment_name("  ", None), "未命名文件");
        assert_eq!(
            attachment_name("报价.pdf", Some("application/pdf")),
            "报价.pdf"
        );
    }
}
