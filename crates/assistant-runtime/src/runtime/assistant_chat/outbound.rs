//! IM 外部投递：发布目的地解析、分段冻结后的逐段发送与重启恢复（v0.35.0 F01 M3）。
//!
//! - 目的地在发布时解析并随消息冻结（`channel`），分段由 Host 端口规划并与消息同一事务保存。
//! - 每个（助理，收件人）一个投递者，按消息序号、分段序号串行发送；同一分段因此只有一个写入者，
//!   联系人的慢投递也不会阻塞主人私聊。
//! - 调用平台前先把分段记为“发送中”；重启时残留的“发送中”由 Store 改为“未知”，绝不自动重发。
//! - 可重试失败（网络、限流、5xx）有限重试；明确拒绝与未知结果都是终态。

use std::sync::{Arc, Weak};

use assistant_protocol::{
    AssistantChannelPlatform, AssistantChatDeliveryState, AssistantChatMessage, AssistantChatPart,
    AssistantChatSender, AssistantDefaultChannel, AssistantId, AssistantMessageId, DeviceId,
    RuntimeEvent,
};

use super::*;
use crate::{
    ChannelRecipient, ChannelSendOutcome, ChannelSendRequest, ChatChannelPort, ChatDeliveryState,
    ChatDeliveryUpdate, ChatPartKind, OutboundPart, PlannedFragment, RuntimeStore,
    StoredChatDelivery,
};

/// 一个分段的最大发送次数（含首次）。
const MAX_SEND_ATTEMPTS: u32 = 3;
/// 引用摘要的最大字符数。
const QUOTE_SUMMARY_CHARS: usize = 40;
/// 来信引用的原文以此开头。
const QUOTE_MARK: &str = "「引用」";
/// 在最近的私聊中查找本轮主人来信时的扫描范围。
const SOURCE_SCAN_LIMIT: u32 = 50;

/// 发布工具解析出的目的地。
pub(crate) enum Destination {
    Builtin,
    External {
        platform: AssistantChannelPlatform,
        /// 平台为语音终端时的终端。
        device_id: Option<DeviceId>,
        fragments: Vec<PlannedFragment>,
    },
}

/// 发布目的地解析失败的原因；只有显式指定的目标不可用才拒绝发布。
pub(crate) enum DestinationError {
    TargetUnavailable,
    UnknownTarget,
    /// 指定了 `device`，但助理有多台终端、托管渠道也不是其中一台。
    AmbiguousDevice,
    SourceNotFound,
    Storage(StoreError),
}

/// 消息所在的渠道：平台与（语音终端时的）终端。
type MessageChannel = (AssistantChannelPlatform, Option<DeviceId>);

fn message_channel(message: &AssistantChatMessage) -> Option<MessageChannel> {
    message
        .channel
        .map(|platform| (platform, message.channel_device_id.clone()))
}

fn default_channel(channel: &AssistantDefaultChannel) -> Option<MessageChannel> {
    match channel {
        AssistantDefaultChannel::Builtin => None,
        AssistantDefaultChannel::Platform { platform } => Some((*platform, None)),
        AssistantDefaultChannel::Device { device_id } => {
            Some((AssistantChannelPlatform::Device, Some(device_id.clone())))
        }
    }
}

/// 一次发布的去向依据。
pub(crate) struct DestinationRequest<'a> {
    pub(crate) assistant: &'a AssistantId,
    /// 归属该助理、仍处于配对状态的终端；终端是否在线由投递判定，不在这里改投。
    pub(crate) devices: &'a [DeviceId],
    pub(crate) target: Option<&'a str>,
    pub(crate) source: Option<&'a AssistantMessageId>,
    pub(crate) reply_to: Option<&'a AssistantMessageId>,
    /// 触发本轮的主人私聊来信序号；本轮不是由主人私聊来信触发时为空。
    pub(crate) run_source: Option<i64>,
    pub(crate) parts: &'a [ChatPartKind],
}

/// v0.37.0 去向：显式目标 → 来源消息 → 引用消息 → 本轮主人来信的渠道 → 托管渠道。
///
/// 本轮来源取本轮触发来信及之后并入本轮的主人私聊来信中最新的一条。定时任务、事项汇总等
/// 不是由主人私聊触发的发布直接去托管渠道。隐式规则指向的渠道已断开、未配对主人或终端已
/// 移出时退回内置私聊（主人总能在桌面看到），不猜测其他受众。
pub(crate) async fn resolve_destination(
    store: &dyn RuntimeStore,
    port: Option<&Arc<dyn ChatChannelPort>>,
    request: DestinationRequest<'_>,
) -> Result<Destination, DestinationError> {
    let DestinationRequest {
        assistant,
        devices,
        target,
        source,
        reply_to,
        run_source,
        parts,
    } = request;
    let available = |channel: MessageChannel| async move {
        if port.is_none() {
            return Ok::<bool, DestinationError>(false);
        }
        if channel.0 == AssistantChannelPlatform::Device {
            return Ok(channel.1.as_ref().is_some_and(|id| devices.contains(id)));
        }
        Ok(store
            .assistant_channels()
            .await
            .map_err(DestinationError::Storage)?
            .iter()
            .any(|c| &c.assistant_id == assistant && c.platform == channel.0 && c.reaches_owner()))
    };
    let managed = || async {
        Ok::<_, DestinationError>(
            store
                .assistants(crate::AssistantLookup::Id(assistant.clone()))
                .await
                .map_err(DestinationError::Storage)?
                .pop()
                .and_then(|row| default_channel(&row.item.assistant.default_channel)),
        )
    };
    let channel = if let Some(target) = target {
        let channel = match target {
            "builtin" => return Ok(Destination::Builtin),
            "device" => {
                let managed = managed()
                    .await?
                    .and_then(|(_, id)| id)
                    .filter(|id| devices.contains(id));
                let device = match (managed, devices) {
                    (Some(id), _) => id,
                    (None, [only]) => only.clone(),
                    (None, []) => return Err(DestinationError::TargetUnavailable),
                    (None, _) => return Err(DestinationError::AmbiguousDevice),
                };
                (AssistantChannelPlatform::Device, Some(device))
            }
            value => match value.strip_prefix("device:") {
                Some(id) => (
                    AssistantChannelPlatform::Device,
                    Some(DeviceId::new(id).map_err(|_| DestinationError::UnknownTarget)?),
                ),
                None => (
                    AssistantChannelPlatform::parse(value)
                        .ok_or(DestinationError::UnknownTarget)?,
                    None,
                ),
            },
        };
        if !available(channel.clone()).await? {
            return Err(DestinationError::TargetUnavailable);
        }
        Some(channel)
    } else {
        // 外层 Some 表示有隐式来源；内层 None 是内置私聊。
        let implied = if let Some(source) = source {
            Some(message_channel(
                &read_message(store, assistant, source)
                    .await?
                    .ok_or(DestinationError::SourceNotFound)?,
            ))
        } else if let Some(reply) = reply_to {
            read_message(store, assistant, reply)
                .await?
                .map(|m| message_channel(&m))
        } else if let Some(since) = run_source {
            run_owner_source(store, assistant, since).await?
        } else {
            None
        };
        let implied = match implied {
            Some(channel) => channel,
            None => managed().await?,
        };
        match implied {
            Some(channel) if available(channel.clone()).await? => Some(channel),
            _ => None,
        }
    };
    Ok(match (channel, port) {
        (Some((platform, device_id)), Some(port)) => Destination::External {
            platform,
            device_id,
            fragments: port.plan(platform, parts),
        },
        _ => Destination::Builtin,
    })
}

/// 联系人私聊的目的地：该联系人所在连接的平台。没有外部端口时只能留在 Runtime 记录中。
pub(crate) async fn contact_destination(
    store: &dyn RuntimeStore,
    port: Option<&Arc<dyn ChatChannelPort>>,
    assistant: &AssistantId,
    contact: &assistant_protocol::AssistantContactId,
    parts: &[ChatPartKind],
) -> Result<Destination, DestinationError> {
    let channel_id = store
        .assistant_contacts(assistant.clone())
        .await
        .map_err(DestinationError::Storage)?
        .into_iter()
        .find(|c| &c.contact_id == contact)
        .map(|c| c.channel_id)
        .ok_or(DestinationError::TargetUnavailable)?;
    let platform = store
        .assistant_channels()
        .await
        .map_err(DestinationError::Storage)?
        .into_iter()
        .find(|c| c.channel_id == channel_id)
        .map(|c| c.platform)
        .ok_or(DestinationError::TargetUnavailable)?;
    Ok(match port {
        Some(port) => Destination::External {
            platform,
            device_id: None,
            fragments: port.plan(platform, parts),
        },
        None => Destination::Builtin,
    })
}

async fn read_message(
    store: &dyn RuntimeStore,
    assistant: &AssistantId,
    id: &AssistantMessageId,
) -> Result<Option<AssistantChatMessage>, DestinationError> {
    Ok(store
        .chat_messages(assistant.clone(), ChatRead::Message(id.clone()))
        .await
        .map_err(DestinationError::Storage)?
        .pop())
}

/// 本轮主人来信的渠道：本轮触发来信及之后并入本轮的主人私聊来信中最新的一条。
/// 联系人来信与助理消息都不算。
async fn run_owner_source(
    store: &dyn RuntimeStore,
    assistant: &AssistantId,
    since: i64,
) -> Result<Option<Option<MessageChannel>>, DestinationError> {
    Ok(store
        .chat_messages(
            assistant.clone(),
            ChatRead::Page {
                before: None,
                limit: SOURCE_SCAN_LIMIT,
                contact: None,
            },
        )
        .await
        .map_err(DestinationError::Storage)?
        .into_iter()
        .filter(|m| m.sender == AssistantChatSender::Owner && m.sequence >= since)
        .max_by_key(|m| m.sequence)
        .map(|m| message_channel(&m)))
}

impl AssistantRuntime {
    /// Host 在装配完成后接入外部渠道端口，并恢复上次未完成的投递。
    ///
    /// 重复调用只保留第一次的端口。恢复先把残留“发送中”改为“未知”，再唤醒仍有待发分段的助理。
    pub fn attach_chat_channel_port(self: &Arc<Self>, port: Arc<dyn ChatChannelPort>) {
        self.assistant_runtime.get_or_init(|| Arc::downgrade(self));
        if self.chat_channel_port.set(port).is_err() {
            return;
        }
        let runtime = self.clone();
        self.tasks.spawn(
            async move {
                match runtime.store.recover_chat_deliveries().await {
                    Ok(assistants) => {
                        for assistant in assistants {
                            runtime.wake_outbound_all(&assistant).await;
                        }
                    }
                    Err(error) => {
                        eprintln!("event=chat_delivery_recovery_failed error={error}");
                    }
                }
            },
            async {},
        );
    }

    pub(crate) fn chat_channel_port(&self) -> Option<Arc<dyn ChatChannelPort>> {
        self.chat_channel_port.get().cloned()
    }

    /// 按待发分段的收件人逐一唤醒某助理的投递者（启动恢复用）。
    async fn wake_outbound_all(self: &Arc<Self>, id: &AssistantId) {
        match self.store.pending_chat_deliveries(id.clone()).await {
            Ok(pending) => {
                let recipients: std::collections::BTreeSet<_> =
                    pending.into_iter().map(|d| d.contact_id).collect();
                for contact in recipients {
                    self.wake_outbound(id.clone(), contact);
                }
            }
            Err(error) => {
                eprintln!("event=chat_delivery_recovery_failed assistant_id={id} error={error}");
            }
        }
    }

    /// 唤醒（助理，收件人）的投递者；同一收件人只有一个投递者，运行中被唤醒时以 dirty 位合并。
    pub(crate) fn wake_outbound(
        self: &Arc<Self>,
        id: AssistantId,
        contact: Option<assistant_protocol::AssistantContactId>,
    ) {
        let key = (id.clone(), contact.clone());
        let mut workers = self
            .outbound_workers
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if let Some(dirty) = workers.get_mut(&key) {
            *dirty = true;
            return;
        }
        workers.insert(key.clone(), false);
        drop(workers);
        let runtime = self.clone();
        let cleanup = self.clone();
        let cleanup_key = key.clone();
        self.tasks.spawn(
            async move {
                loop {
                    if let Err(error) = runtime.drain_outbound(&id, contact.as_ref()).await {
                        eprintln!(
                            "event=chat_delivery_drain_failed assistant_id={id} error={error}"
                        );
                    }
                    let mut workers = runtime
                        .outbound_workers
                        .lock()
                        .unwrap_or_else(|p| p.into_inner());
                    if workers.get_mut(&key).is_some_and(std::mem::take)
                        && !runtime.root_cancellation.is_cancelled()
                    {
                        continue;
                    }
                    workers.remove(&key);
                    break;
                }
            },
            async move {
                cleanup
                    .outbound_workers
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .remove(&cleanup_key);
            },
        );
    }

    async fn drain_outbound(
        &self,
        id: &AssistantId,
        contact: Option<&assistant_protocol::AssistantContactId>,
    ) -> RuntimeResult<()> {
        let Some(port) = self.chat_channel_port() else {
            return Ok(());
        };
        loop {
            let pending = self
                .store
                .pending_chat_deliveries(id.clone())
                .await
                .map_err(store_error)?
                .into_iter()
                .filter(|d| d.contact_id.as_ref() == contact)
                .collect::<Vec<_>>();
            if pending.is_empty() {
                return Ok(());
            }
            for delivery in pending {
                if self.root_cancellation.is_cancelled() {
                    return Ok(());
                }
                self.deliver(&port, delivery).await?;
            }
        }
    }

    /// 发送一个分段直到终态；同一分段只由本助理的投递者写入，无需版本字段。
    async fn deliver(
        &self,
        port: &Arc<dyn ChatChannelPort>,
        delivery: StoredChatDelivery,
    ) -> RuntimeResult<()> {
        let sequence = delivery.sequence;
        let assistant = delivery.assistant_id.clone();
        let request = match self.send_request(&delivery).await? {
            Ok(request) => request,
            Err(code) => {
                self.record(
                    &delivery,
                    ChatDeliveryState::Failed,
                    delivery.attempts,
                    Some(code),
                    None,
                )
                .await?;
                self.publish(RuntimeEvent::AssistantChatChanged {
                    assistant_id: assistant,
                    sequence,
                    contact_id: delivery.contact_id.clone(),
                    silent: false,
                });
                return Ok(());
            }
        };
        let mut attempts = delivery.attempts;
        loop {
            attempts += 1;
            // 先可靠记下“发送中”再调用平台：若此后进程中断，重启会把它改为“未知”而不是重发。
            self.record(
                &delivery,
                ChatDeliveryState::Attempting,
                attempts,
                None,
                None,
            )
            .await?;
            match port.send(request.clone()).await {
                ChannelSendOutcome::Accepted { receipt } => {
                    self.record(
                        &delivery,
                        ChatDeliveryState::Accepted,
                        attempts,
                        None,
                        receipt,
                    )
                    .await?;
                    break;
                }
                ChannelSendOutcome::Rejected {
                    code,
                    retryable: true,
                } if attempts < MAX_SEND_ATTEMPTS => {
                    self.record(
                        &delivery,
                        ChatDeliveryState::Pending,
                        attempts,
                        Some(code),
                        None,
                    )
                    .await?;
                    let backoff = std::time::Duration::from_secs(1 << attempts.min(4));
                    tokio::select! {
                        () = self.root_cancellation.cancelled() => return Ok(()),
                        () = tokio::time::sleep(backoff) => {}
                    }
                }
                ChannelSendOutcome::Rejected { code, .. } => {
                    self.record(
                        &delivery,
                        ChatDeliveryState::Failed,
                        attempts,
                        Some(code),
                        None,
                    )
                    .await?;
                    break;
                }
                ChannelSendOutcome::Unknown => {
                    self.record(&delivery, ChatDeliveryState::Unknown, attempts, None, None)
                        .await?;
                    break;
                }
            }
        }
        self.publish(RuntimeEvent::AssistantChatChanged {
            assistant_id: assistant,
            sequence,
            contact_id: delivery.contact_id.clone(),
            silent: false,
        });
        Ok(())
    }

    async fn record(
        &self,
        delivery: &StoredChatDelivery,
        state: ChatDeliveryState,
        attempts: u32,
        error_code: Option<String>,
        remote_receipt: Option<String>,
    ) -> RuntimeResult<()> {
        self.store
            .update_chat_delivery(ChatDeliveryUpdate {
                message_id: delivery.message_id.clone(),
                fragment_index: delivery.fragment_index,
                state,
                attempts,
                error_code,
                remote_receipt,
                updated_at_ms: now_ms()?,
            })
            .await
            .map_err(store_error)
    }

    /// 组装分段的发送请求；渠道已断开或未配对主人时返回失败原因码。
    async fn send_request(
        &self,
        delivery: &StoredChatDelivery,
    ) -> RuntimeResult<Result<ChannelSendRequest, String>> {
        let assistant = &delivery.assistant_id;
        let Some(message) = self
            .store
            .chat_messages(
                assistant.clone(),
                ChatRead::Message(delivery.message_id.clone()),
            )
            .await
            .map_err(store_error)?
            .pop()
        else {
            return Ok(Err("message_missing".to_owned()));
        };
        let Some(platform) = message.channel else {
            return Ok(Err("channel_removed".to_owned()));
        };
        // 语音终端不经连接表：终端已移出或撤销时不可达，在线与否由 Host 发送时判定。
        if platform == AssistantChannelPlatform::Device {
            let Some(device_id) = message.channel_device_id.clone().filter(|id| {
                self.paired_device(id)
                    .ok()
                    .flatten()
                    .is_some_and(|d| d.assistant_id.as_ref() == Some(assistant))
            }) else {
                return Ok(Err("device_removed".to_owned()));
            };
            let range =
                delivery.fragment.part_start..delivery.fragment.part_end.min(message.parts.len());
            let content = message.parts[range]
                .iter()
                .map(|part| match part {
                    AssistantChatPart::Text { text } => OutboundPart::Text(text.clone()),
                    AssistantChatPart::Image { file } => OutboundPart::Image {
                        path: String::new(),
                        name: file.original_name.clone(),
                    },
                    AssistantChatPart::File { file } => OutboundPart::File {
                        path: String::new(),
                        name: file.original_name.clone(),
                        size_bytes: file.size_bytes,
                    },
                })
                .collect();
            return Ok(Ok(ChannelSendRequest {
                channel: None,
                recipient: ChannelRecipient::Device(device_id),
                kind: delivery.fragment.kind,
                content,
                quote: None,
            }));
        }
        let channels = self.assistant_channels(Some(assistant)).await?;
        // 联系人私聊发往该联系人所在的连接；主人私聊发往已配对主人的连接。断开期间都不可达。
        let target = match &message.contact_id {
            Some(contact_id) => self
                .store
                .assistant_contacts(assistant.clone())
                .await
                .map_err(store_error)?
                .into_iter()
                .find(|c| &c.contact_id == contact_id)
                .and_then(|contact| {
                    channels
                        .into_iter()
                        .find(|c| c.channel_id == contact.channel_id && c.platform == platform)
                        .map(|c| {
                            let recipient = if contact.group_reception.is_some() {
                                ChannelRecipient::Group(contact.account)
                            } else {
                                ChannelRecipient::User(contact.account)
                            };
                            (c, recipient)
                        })
                }),
            None => channels
                .into_iter()
                .find(|c| c.platform == platform)
                .and_then(|c| {
                    let owner = c.owner.clone()?;
                    Some((c, ChannelRecipient::User(owner.account)))
                }),
        };
        let Some((channel, recipient)) = target.filter(|(c, _)| c.stopped_at_ms.is_none()) else {
            return Ok(Err("channel_removed".to_owned()));
        };
        let range =
            delivery.fragment.part_start..delivery.fragment.part_end.min(message.parts.len());
        let mut content = Vec::new();
        for part in &message.parts[range] {
            content.push(match part {
                AssistantChatPart::Text { text } => OutboundPart::Text(text.clone()),
                AssistantChatPart::Image { file } | AssistantChatPart::File { file } => {
                    let Some(stored) = self
                        .store
                        .get_chat_file(assistant.clone(), file.file_id.clone())
                        .await
                        .map_err(store_error)?
                    else {
                        return Ok(Err("file_missing".to_owned()));
                    };
                    if matches!(part, AssistantChatPart::Image { .. }) {
                        OutboundPart::Image {
                            path: stored.blob_path,
                            name: file.original_name.clone(),
                        }
                    } else {
                        OutboundPart::File {
                            path: stored.blob_path,
                            name: file.original_name.clone(),
                            size_bytes: file.size_bytes,
                        }
                    }
                }
            });
        }
        let quote = if delivery.fragment_index == 0 {
            self.quote_summary(assistant, platform, message.reply_to_message_id.as_ref())
                .await?
                .map(|summary| crate::OutboundQuote {
                    summary,
                    remote_message_id: delivery.quoted_remote_id.clone(),
                })
        } else {
            None
        };
        Ok(Ok(ChannelSendRequest {
            channel: Some(channel),
            recipient,
            kind: delivery.fragment.kind,
            content,
            quote,
        }))
    }

    /// 被引用的消息在同一平台聊天中出现过（主人经该平台发来，或已投递到该平台）时生成摘要。
    async fn quote_summary(
        &self,
        assistant: &AssistantId,
        platform: AssistantChannelPlatform,
        reply_to: Option<&AssistantMessageId>,
    ) -> RuntimeResult<Option<String>> {
        let Some(reply_to) = reply_to else {
            return Ok(None);
        };
        let Some(quoted) = self
            .store
            .chat_messages(assistant.clone(), ChatRead::Message(reply_to.clone()))
            .await
            .map_err(store_error)?
            .pop()
        else {
            return Ok(None);
        };
        let seen_there = quoted.channel == Some(platform)
            && (quoted.sender != AssistantChatSender::Assistant
                || quoted.delivery.as_ref().is_some_and(|d| {
                    matches!(
                        d.state,
                        AssistantChatDeliveryState::Accepted | AssistantChatDeliveryState::Partial
                    )
                }));
        Ok(seen_there.then(|| excerpt(&quoted)))
    }
}

/// 引用摘要：文字原样，图片与文件以标记代替，超长截断。来信自己引用的原文只在没有其他内容时使用。
fn excerpt(message: &AssistantChatMessage) -> String {
    let quoted = |part: &AssistantChatPart| match part {
        AssistantChatPart::Text { text } => text.starts_with(QUOTE_MARK),
        _ => false,
    };
    let only_quote = message.parts.iter().all(quoted);
    let joined = message
        .parts
        .iter()
        .filter(|part| only_quote || !quoted(part))
        .map(|part| match part {
            AssistantChatPart::Text { text } => {
                text.strip_prefix(QUOTE_MARK).unwrap_or(text).to_owned()
            }
            AssistantChatPart::Image { .. } => "[图片]".to_owned(),
            AssistantChatPart::File { file } => format!("[文件] {}", file.original_name),
        })
        .collect::<Vec<_>>()
        .join(" ");
    let flat: String = joined.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > QUOTE_SUMMARY_CHARS {
        flat.chars().take(QUOTE_SUMMARY_CHARS).collect::<String>() + "…"
    } else {
        flat
    }
}

/// 发布工具等待外部投递结果的句柄：只持有弱引用，不延长 Runtime 生命周期。
pub(crate) fn upgrade(runtime: &Option<Weak<AssistantRuntime>>) -> Option<Arc<AssistantRuntime>> {
    runtime.as_ref().and_then(Weak::upgrade)
}
