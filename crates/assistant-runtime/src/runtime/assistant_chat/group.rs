//! 群消息转交（v0.36.0 F02）：要成员处理的群消息（未 @ 的主人消息或 @ 了它的消息）按序交给它与主人的对话，
//! 带上它没读过的群消息。主人的消息打断当前工作，助理的 @ 排队。
use super::*;
use crate::{GroupFileLink, GroupHandoff, GroupRead, InputChannelSource, PendingGroupHandoff};
use assistant_protocol::{
    AgentVariant, AssistantChatPart, AssistantGroupMessage, AssistantGroupSender, AttachmentId,
    IdempotencyKey, InputDelivery, SessionId, SubmitInputRequest,
};
use std::collections::BTreeMap;

/// 每次转交最多带上的未读群消息条数。
const UNSEEN_LIMIT: u32 = 20;

impl AssistantRuntime {
    pub(super) async fn drain_group(
        &self,
        id: &AssistantId,
        controller: &SessionId,
        retry_failed: bool,
    ) -> RuntimeResult<()> {
        let pending = self
            .store
            .pending_group_handoffs(id.clone())
            .await
            .map_err(store_error)?;
        // 一个群里转交失败的成员停在那条消息，后续消息等它重试后再按序处理。
        let mut blocked = std::collections::BTreeSet::new();
        for handoff in pending {
            if self.root_cancellation.is_cancelled() {
                return Ok(());
            }
            let group = &handoff.message.group_id;
            if blocked.contains(group) || (handoff.failed && !retry_failed) {
                blocked.insert(group.clone());
                continue;
            }
            let input = match self.forward_group(id, controller, &handoff).await {
                Ok(input) => Some(input),
                Err(RuntimeError::SessionCompactionInProgress { .. }) => return Ok(()),
                Err(_) if self.root_cancellation.is_cancelled() => return Ok(()),
                Err(error) => {
                    eprintln!(
                        "event=assistant_group_forward_failed assistant_id={id} message_id={} error={error}",
                        handoff.message.message_id
                    );
                    blocked.insert(group.clone());
                    None
                }
            };
            if let Err(error) = self
                .store
                .record_group_handoff(GroupHandoff {
                    assistant_id: id.clone(),
                    message_id: handoff.message.message_id.clone(),
                    input_id: input,
                })
                .await
            {
                eprintln!(
                    "event=assistant_group_handoff_receipt_failed assistant_id={id} message_id={} error={error}",
                    handoff.message.message_id
                );
                continue;
            }
            self.publish(RuntimeEvent::AssistantGroupChatChanged {
                group_id: handoff.message.group_id.clone(),
                sequence: handoff.message.sequence,
            });
        }
        Ok(())
    }

    async fn forward_group(
        &self,
        id: &AssistantId,
        session: &SessionId,
        handoff: &PendingGroupHandoff,
    ) -> RuntimeResult<assistant_protocol::InputId> {
        let message = &handoff.message;
        let controller = self.session_loader.load_scoped(session, true).await?;
        let key = IdempotencyKey::new(message.message_id.as_str())
            .expect("generated group message id fits input key");
        if let Some(previous) = self.find_message_acceptance(&controller, &key).await? {
            return Ok(previous.input_id().clone());
        }
        controller.ensure_not_compacting()?;
        let (text, attachment_ids) = self
            .group_input_text(id, session, &handoff.group_name, message)
            .await?;
        let owner = message.sender == AssistantGroupSender::Owner;
        let request = SubmitInputRequest {
            session_id: session.clone(),
            message: text,
            variant: AgentVariant::Build,
            mode: Default::default(),
            delivery: if owner {
                InputDelivery::Intervention
            } else {
                InputDelivery::Queued
            },
            attachment_ids,
            quotes: vec![],
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: Some(key),
        };
        let source = InputChannelSource::desktop_text();
        let result = if owner {
            self.submit_chat_intervention(request, source).await?
        } else {
            self.submit_chat_queued(request, source).await?
        };
        Ok(result.input_id)
    }

    /// 一条群消息交给成员 `id` 时的正文：群名、它没读过的群消息（最多 20 条）、引用与 @，最后是这条消息。
    /// 消息里的文件登记为该成员对话的附件；这条消息的附件 ID 随输入提交。
    pub(in crate::runtime) async fn group_input_text(
        &self,
        id: &AssistantId,
        session: &SessionId,
        group_name: &str,
        message: &AssistantGroupMessage,
    ) -> RuntimeResult<(String, Vec<AttachmentId>)> {
        let names: BTreeMap<_, _> = self
            .store
            .assistants(AssistantLookup::Active)
            .await
            .map_err(store_error)?
            .into_iter()
            .map(|a| (a.item.assistant.assistant_id, a.item.assistant.name))
            .collect();
        let name_of = |assistant: &AssistantId| {
            if assistant == id {
                "你".to_owned()
            } else {
                names
                    .get(assistant)
                    .map_or_else(|| "已删除的助理".to_owned(), |name| format!("助理 {name}"))
            }
        };
        let speaker = |m: &AssistantGroupMessage| match &m.sender {
            AssistantGroupSender::Owner => "主人".to_owned(),
            AssistantGroupSender::Assistant { assistant_id } => name_of(assistant_id),
        };
        let mut text = format!(
            "群「{group_name}」[{}，{} ms]",
            message.message_id, message.created_at_ms
        );
        let unseen = self
            .store
            .group_messages(GroupRead::Unseen {
                group_id: message.group_id.clone(),
                assistant_id: id.clone(),
                before: message.sequence,
                limit: UNSEEN_LIMIT,
            })
            .await
            .map_err(store_error)?;
        if !unseen.is_empty() {
            text.push_str(&format!("\n你上次之后的群消息（最多 {UNSEEN_LIMIT} 条）："));
            for earlier in &unseen {
                text.push_str(&format!(
                    "\n{} [{}]：",
                    speaker(earlier),
                    earlier.message_id
                ));
                self.render_group_parts(id, session, earlier, &mut text, None)
                    .await;
            }
        }
        if let Some(reply) = &message.reply_to_message_id
            && let Some(quoted) = self
                .store
                .group_messages(GroupRead::Message(reply.clone()))
                .await
                .map_err(store_error)?
                .pop()
        {
            text.push_str(&format!(
                "\n\n引用 {} [{}]：",
                speaker(&quoted),
                quoted.message_id
            ));
            self.render_group_parts(id, session, &quoted, &mut text, None)
                .await;
        }
        if let Some(mentions) = &message.mentions {
            let named: Vec<_> = mentions.iter().map(name_of).collect();
            text.push_str(&format!(
                "\n\n{} @ 了：{}",
                speaker(message),
                named.join("、")
            ));
        }
        text.push_str(&format!("\n\n{}来信：", speaker(message)));
        let mut attachment_ids = Vec::new();
        self.render_group_parts(id, session, message, &mut text, Some(&mut attachment_ids))
            .await;
        Ok((text, attachment_ids))
    }

    /// 文件登记为成员对话的附件并写出可读路径；登记失败时只写文件名，不影响转交。
    async fn render_group_parts(
        &self,
        id: &AssistantId,
        session: &SessionId,
        message: &AssistantGroupMessage,
        text: &mut String,
        mut attachment_ids: Option<&mut Vec<AttachmentId>>,
    ) {
        for part in &message.parts {
            text.push('\n');
            let (kind, file) = match part {
                AssistantChatPart::Text { text: value } => {
                    text.push_str(value);
                    continue;
                }
                AssistantChatPart::Image { file } => ("图片", file),
                AssistantChatPart::File { file } => ("文件", file),
            };
            match self.group_attachment(id, session, message, file).await {
                Ok(attached) => {
                    if let Some(ids) = &mut attachment_ids
                        && !ids.contains(&attached.attachment_id)
                    {
                        ids.push(attached.attachment_id);
                    }
                    text.push_str(&format!(
                        "{kind} {}：{}",
                        file.original_name, attached.agent_readable_path
                    ));
                }
                Err(error) => {
                    eprintln!(
                        "event=assistant_group_file_link_failed assistant_id={id} message_id={} error={error}",
                        message.message_id
                    );
                    text.push_str(&format!("[{kind} {}]", file.original_name));
                }
            }
        }
    }

    async fn group_attachment(
        &self,
        id: &AssistantId,
        session: &SessionId,
        message: &AssistantGroupMessage,
        file: &assistant_protocol::AssistantChatFile,
    ) -> RuntimeResult<crate::StoredAttachment> {
        let attachment = self
            .store
            .link_group_file(GroupFileLink {
                group_id: message.group_id.clone(),
                file_id: file.file_id.clone(),
                assistant_id: id.clone(),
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
}
