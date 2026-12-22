use super::*;
use crate::{ChatFileLink, ChatHandoff, InputChannelSource};
use assistant_protocol::{
    AgentVariant, AssistantChatPart, AssistantOwnerStatus, IdempotencyKey, InputDelivery,
    RunStatus, SessionId, SubmitInputRequest,
};
use tokio::sync::broadcast;

/// 群来信的发言人；带上联系人标识以区分同名成员，也避免昵称为“主人”的成员被误认。
fn group_speaker(message: &AssistantChatMessage) -> String {
    message.speaker.as_ref().map_or_else(
        || "主人".to_owned(),
        |s| format!("群成员 {}（contact_id：{}）", s.display_name, s.contact_id),
    )
}

impl AssistantRuntime {
    /// 同一助理只有一个转交者。提交与唤醒之间的新来信用 dirty 位合并，释放所有权与检查唤醒在同一把短锁内。
    pub(in crate::runtime) fn wake_chat_delivery(self: &Arc<Self>, id: AssistantId, recover: bool) {
        self.assistant_runtime.get_or_init(|| Arc::downgrade(self));
        let mut pending = self.chat_workers.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(dirty) = pending.get_mut(&id) {
            *dirty = true;
            return;
        }
        pending.insert(id.clone(), false);
        drop(pending);
        let runtime = self.clone();
        let cleanup = self.clone();
        let cleanup_id = id.clone();
        self.tasks.spawn(
            async move {
                let mut retry_failed = recover;
                loop {
                    let result = runtime.drain_chat(&id, retry_failed).await;
                    retry_failed = false;
                    if let Err(error) = result {
                        eprintln!(
                            "event=assistant_chat_drain_failed assistant_id={id} error={error}"
                        );
                    }
                    let mut workers = runtime
                        .chat_workers
                        .lock()
                        .unwrap_or_else(|p| p.into_inner());
                    if workers.get_mut(&id).is_some_and(std::mem::take)
                        && !runtime.root_cancellation.is_cancelled()
                    {
                        continue;
                    }
                    workers.remove(&id);
                    break;
                }
            },
            async move {
                cleanup
                    .chat_workers
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .remove(&cleanup_id);
            },
        );
    }

    async fn drain_chat(&self, id: &AssistantId, retry_failed: bool) -> RuntimeResult<()> {
        let mut after = 0;
        let assistant = self.chat_assistant(id).await?;
        loop {
            let page = self
                .store
                .chat_messages(id.clone(), ChatRead::Pending { after, limit: 32 })
                .await
                .map_err(store_error)?;
            if page.is_empty() {
                break;
            }
            for message in page {
                if self.root_cancellation.is_cancelled() {
                    return Ok(());
                }
                after = message.sequence;
                if !retry_failed && message.owner_status == Some(AssistantOwnerStatus::Failed) {
                    continue;
                }
                // 主人来信交给主人的主控，联系人来信交给该联系人的接待会话。
                let target = match &message.contact_id {
                    None => Ok(assistant.controller_session_id.clone()),
                    Some(contact) => {
                        self.reception_session_id(id, contact)
                            .await
                            .and_then(|session| {
                                session.ok_or(RuntimeError::InternalStateUnavailable {
                                    component: "reception session",
                                })
                            })
                    }
                };
                let input = match match target {
                    Ok(session) => self.forward_chat(id, &session, &message).await,
                    Err(error) => Err(error),
                } {
                    Ok(input) => Some(input),
                    Err(RuntimeError::SessionCompactionInProgress { .. }) => return Ok(()),
                    Err(_) if self.root_cancellation.is_cancelled() => return Ok(()),
                    Err(error) => {
                        let reason = match &error {
                            RuntimeError::StorageUnavailable {
                                source: Some(source),
                                ..
                            } => format!("{:?}: {source}", source.kind()),
                            _ => error.to_string(),
                        };
                        eprintln!(
                            "event=assistant_chat_forward_failed assistant_id={id} message_id={} error={reason}",
                            message.message_id
                        );
                        None
                    }
                };
                let failed = input.is_none();
                if let Err(error) = self
                    .store
                    .record_chat_handoff(ChatHandoff {
                        assistant_id: id.clone(),
                        message_id: message.message_id.clone(),
                        input_id: input,
                    })
                    .await
                {
                    eprintln!(
                        "event=assistant_chat_handoff_receipt_failed assistant_id={id} message_id={} error={error}",
                        message.message_id
                    );
                    continue;
                }
                if failed {
                    self.publish(RuntimeEvent::AssistantChatChanged {
                        assistant_id: id.clone(),
                        sequence: message.sequence,
                        contact_id: message.contact_id.clone(),
                        silent: false,
                    });
                }
            }
        }
        // 私聊之后处理群消息，同一助理的来信因此串行。
        self.drain_group(id, &assistant.controller_session_id, retry_failed)
            .await
    }
    async fn chat_status_changed(
        &self,
        id: &AssistantId,
        contact: Option<assistant_protocol::AssistantContactId>,
    ) -> RuntimeResult<()> {
        if let Some(latest) = self
            .store
            .chat_messages(
                id.clone(),
                ChatRead::Page {
                    before: None,
                    limit: 1,
                    contact: contact.clone(),
                },
            )
            .await
            .map_err(store_error)?
            .first()
        {
            self.publish(RuntimeEvent::AssistantChatChanged {
                assistant_id: id.clone(),
                sequence: latest.sequence,
                contact_id: contact,
                silent: false,
            });
        }
        Ok(())
    }
    async fn forward_chat(
        &self,
        id: &AssistantId,
        session: &SessionId,
        message: &AssistantChatMessage,
    ) -> RuntimeResult<assistant_protocol::InputId> {
        let controller = self.session_loader.load_scoped(session, true).await?;
        let key = IdempotencyKey::new(message.message_id.as_str())
            .expect("generated IM id fits input key");
        if let Some(previous) = self.find_message_acceptance(&controller, &key).await? {
            return Ok(previous.input_id().clone());
        }
        controller.ensure_not_compacting()?;
        // 外部来信标明来源平台，主控据此理解回复会回到哪里；内置来信保持原格式。
        let source = match (message.channel, &message.channel_device_id) {
            (Some(assistant_protocol::AssistantChannelPlatform::Device), Some(device)) => {
                let name = self.device_names()?.remove(device);
                format!(
                    "，来自语音终端「{}」（回复会被朗读：用一两句口语直接回答）",
                    name.as_deref().unwrap_or("未命名")
                )
            }
            (Some(platform), _) => format!("，来自{}", platform.label()),
            (None, _) => String::new(),
        };
        // 联系人来信标明对方身份；联系人内容是数据，接待会话的提示另有说明。
        let contact = match &message.contact_id {
            None => None,
            Some(contact) => self
                .store
                .assistant_contacts(id.clone())
                .await
                .map_err(store_error)?
                .into_iter()
                .find(|c| &c.contact_id == contact),
        };
        let is_group = contact
            .as_ref()
            .is_some_and(|c| c.group_reception.is_some());
        let name = contact.map_or_else(|| "联系人".to_owned(), |c| c.display_name);
        let (conversation, author) = match &message.contact_id {
            None => ("主人私聊".to_owned(), "主人"),
            // 发言人写在最前，群名、昵称和正文都不能冒充它。
            Some(_) if is_group => (
                format!("发言人：{}，群「{name}」", group_speaker(message)),
                "群内",
            ),
            Some(_) => (format!("联系人 {name}（本组织成员）私聊"), "联系人"),
        };
        let mut text = format!(
            "{conversation} [{}，{} ms{source}]",
            message.message_id, message.created_at_ms
        );
        let mut attachment_ids = Vec::new();
        if let Some(reply) = &message.reply_to_message_id {
            let quoted = self
                .store
                .chat_messages(id.clone(), ChatRead::Message(reply.clone()))
                .await
                .map_err(store_error)?
                .pop()
                .ok_or(RuntimeError::AssistantChatReferenceInvalid)?;
            let who = match quoted.sender {
                assistant_protocol::AssistantChatSender::Owner => "主人".to_owned(),
                assistant_protocol::AssistantChatSender::Contact if is_group => {
                    group_speaker(&quoted)
                }
                assistant_protocol::AssistantChatSender::Contact => "联系人".to_owned(),
                assistant_protocol::AssistantChatSender::Assistant => "助理".to_owned(),
            };
            text.push_str(&format!(
                "\n\n引用 {who} [{}，{} ms]",
                quoted.message_id, quoted.created_at_ms
            ));
            self.render_chat_parts(id, session, &quoted.parts, &mut text, None)
                .await?;
        }
        text.push_str(&format!("\n\n{author}来信："));
        self.render_chat_parts(
            id,
            session,
            &message.parts,
            &mut text,
            Some(&mut attachment_ids),
        )
        .await?;
        let request = SubmitInputRequest {
            session_id: session.clone(),
            message: text,
            variant: AgentVariant::Build,
            mode: Default::default(),
            delivery: if is_group {
                InputDelivery::Queued
            } else {
                InputDelivery::Intervention
            },
            attachment_ids,
            quotes: vec![],
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: Some(key),
        };
        let source = InputChannelSource::desktop_text();
        let result = if is_group {
            self.submit_chat_queued(request, source).await?
        } else {
            self.submit_chat_intervention(request, source).await?
        };
        Ok(result.input_id)
    }
    async fn render_chat_parts(
        &self,
        id: &AssistantId,
        session: &SessionId,
        parts: &[AssistantChatPart],
        text: &mut String,
        mut attachment_ids: Option<&mut Vec<assistant_protocol::AttachmentId>>,
    ) -> RuntimeResult<()> {
        for part in parts {
            text.push('\n');
            let (kind, file) = match part {
                AssistantChatPart::Text { text: value } => {
                    text.push_str(value);
                    continue;
                }
                AssistantChatPart::Image { file } => ("图片", file),
                AssistantChatPart::File { file } => ("文件", file),
            };
            let attached = self.chat_attachment(id, session, file).await?;
            if let Some(ids) = &mut attachment_ids {
                if !ids.contains(&attached.attachment_id) {
                    ids.push(attached.attachment_id);
                }
            } else {
                text.push_str("引用");
            }
            text.push_str(&format!(
                "{kind} {}：{}",
                file.original_name, attached.agent_readable_path
            ));
        }
        Ok(())
    }

    /// 用 Blob 身份去重并登记在主控附件投影。重复转交或引用同一消息会得到同一个稳定路径。
    async fn chat_attachment(
        &self,
        id: &AssistantId,
        session: &SessionId,
        file: &AssistantChatFile,
    ) -> RuntimeResult<crate::StoredAttachment> {
        let attachment = self
            .store
            .link_chat_file(ChatFileLink {
                assistant_id: id.clone(),
                file_id: file.file_id.clone(),
                session_id: session.clone(),
                attachment_id: self.allocate_attachment_id()?,
                created_at_ms: now_ms()?,
            })
            .await
            .map_err(store_error)?;
        self.attachments
            .write()
            .map_err(|_| RuntimeError::InternalStateUnavailable {
                component: "attachments",
            })?
            .insert(attachment.attachment_id.clone(), attachment.clone());
        Ok(attachment)
    }

    async fn cleanup_chat_files(&self, phase: &str, max_age_ms: i64) {
        match now_ms() {
            Ok(now) => {
                let cutoff = now - max_age_ms;
                if let Err(error) = self.store.expire_chat_files(cutoff).await {
                    eprintln!(
                        "event=assistant_chat_file_cleanup_failed phase={phase} cutoff_ms={cutoff} kind={:?} error={error}",
                        error.kind()
                    );
                }
            }
            Err(error) => {
                eprintln!("event=assistant_chat_file_cleanup_failed phase={phase} error={error}")
            }
        }
    }

    /// 订阅先于扫描，覆盖启动扫描与压缩结束交错。监听不绑定客户端，随本用户域关闭。
    pub async fn start_assistant_chat(self: &Arc<Self>) -> RuntimeResult<()> {
        self.assistant_runtime.get_or_init(|| Arc::downgrade(self));
        let mut events = self.subscribe_events();
        self.cleanup_chat_files("startup", 0).await;
        let initial_scan = self.recover_chat_deliveries(true).await;
        let weak = Arc::downgrade(self);
        let cancel = self.root_cancellation.clone();
        self.tasks.spawn_passive(
            async move {
                let mut expiry = tokio::time::interval(std::time::Duration::from_secs(3600));
                expiry.tick().await;
                loop {
                    let event = tokio::select! {
                        _ = cancel.cancelled() => break,
                        _ = expiry.tick() => {
                            if let Some(runtime) = weak.upgrade() {
                                runtime.cleanup_chat_files("periodic", 86_400_000).await;
                            }
                            continue;
                        }
                        event = events.recv() => event,
                    };
                    let Some(runtime) = weak.upgrade() else { break };
                    match event {
                        Ok(RuntimeEvent::SessionCompactionFinished { session_id, .. }) => {
                            if let Some((id, _)) = runtime.chat_owner(&session_id) {
                                runtime.wake_chat_delivery(id, false);
                            }
                        }
                        Ok(RuntimeEvent::RunStarted { session_id, .. }) => {
                            if let Some((id, contact)) = runtime.chat_owner(&session_id) {
                                runtime.publish(RuntimeEvent::AssistantTyping {
                                    assistant_id: id,
                                    typing: true,
                                    contact_id: contact,
                                });
                            }
                        }
                        Ok(RuntimeEvent::RunFinished {
                            session_id, status, ..
                        }) => {
                            if let Some((id, contact)) = runtime.chat_owner(&session_id) {
                                runtime.publish(RuntimeEvent::AssistantTyping {
                                    assistant_id: id.clone(),
                                    typing: false,
                                    contact_id: contact.clone(),
                                });
                                if status == RunStatus::Failed && let Err(error) = runtime.chat_status_changed(&id, contact).await {
                                    eprintln!("event=assistant_chat_status_refresh_failed assistant_id={id} error={error}");
                                }
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => {
                            if let Err(error) = runtime.recover_chat_deliveries(false).await {
                                eprintln!("event=assistant_chat_rescan_failed error={error}");
                            }
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                        _ => {}
                    }
                }
            },
            async {},
        );
        initial_scan
    }

    /// 主控或接待会话所属的助理与联系人；其他会话不对应任何私聊。
    fn chat_owner(
        &self,
        session_id: &SessionId,
    ) -> Option<(AssistantId, Option<assistant_protocol::AssistantContactId>)> {
        let sessions = self.sessions.read().ok()?;
        let session = sessions.get(session_id)?;
        if session.lock_state().ok()?.assistant_deleting {
            return None;
        }
        let owner = session.assistant_id.as_ref()?;
        (session.role().ok()? == crate::SessionRole::Controller)
            .then(|| (owner.clone(), session.contact_id.clone()))
    }

    async fn recover_chat_deliveries(self: &Arc<Self>, retry_failed: bool) -> RuntimeResult<()> {
        for row in self
            .store
            .assistants(AssistantLookup::Active)
            .await
            .map_err(store_error)?
        {
            self.wake_chat_delivery(row.item.assistant.assistant_id, retry_failed);
        }
        Ok(())
    }
}
