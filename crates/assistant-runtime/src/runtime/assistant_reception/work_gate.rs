//! 委托办理的后台工作：任务经关卡一，汇报与提问经关卡二（v0.36.0 F05）。
//!
//! 两道关卡复用待确认登记表。任务放行时按 `send_to_work_session` 的构造写入工作会话；
//! 汇报与提问在登记时已构造好，放行时写入接待会话，不唤醒已结束的工作。

use std::sync::Arc;

use agent_types::{FileReference, UserMessageOrigin, UserPart};
use assistant_protocol::{
    AssistantChannelPlatform, AssistantConfirmationId, AssistantConfirmationKind,
    AssistantConfirmationPurpose, AssistantContactId, AssistantId, AssistantReceptionMode,
    FeedbackAnswer, FeedbackMode, FeedbackRequestSnapshot, FeedbackStatus, IdempotencyKey, InputId,
    RunId, RuntimeEvent, SessionId, ToolCallId,
};

use super::confirmation::{
    PendingConfirmation, PendingRoute, confirmation_expiry, new_confirmation_id,
};
use crate::{
    ArtifactFiles, CrossSessionInputBinding, CrossSessionInputEnvelope, NewStoredInput,
    RuntimeError, RuntimeResult, StoredAssistantContact,
    internal_boundary::{
        InternalBoundaryCoordinator, InternalBoundaryRequest, InternalBoundarySource,
    },
    runtime::{AssistantRuntime, assistant_chat::publish::PublishFile, input::projection, now_ms},
    session::SessionController,
};

/// 主人修改后放行时，替换原文并说明来源。
pub(super) const OWNER_EDITED: &str = "Reviewed and edited by the owner before reaching you:";

/// 未获确认的提问交给工作会话的答复。
const QUESTION_DECLINED: &str = "This question was not confirmed by the owner, so no answer is available. Continue with your best judgment, or finish and report what is still missing.";

/// 委托办理方式下该联系人的两道关卡。
pub(in crate::runtime) struct DelegateGates {
    pub(in crate::runtime) contact: StoredAssistantContact,
    pub(in crate::runtime) platform: AssistantChannelPlatform,
    pub(in crate::runtime) confirm_task: bool,
    pub(in crate::runtime) confirm_result: bool,
}

/// 一项等待关卡一的后台任务。
pub(in crate::runtime) struct HeldWorkTask {
    pub(in crate::runtime) reception: Arc<SessionController>,
    pub(in crate::runtime) context: super::ReceptionToolContext,
    pub(in crate::runtime) gates: DelegateGates,
    pub(in crate::runtime) work_session_id: SessionId,
    pub(in crate::runtime) key: IdempotencyKey,
    pub(in crate::runtime) call: ToolCallId,
    pub(in crate::runtime) chain: InputId,
    pub(in crate::runtime) message: String,
    pub(in crate::runtime) files: Vec<PublishFile>,
    pub(in crate::runtime) resources: Option<Arc<dyn ArtifactFiles>>,
}

/// 一项等待关卡二的后台工作汇报或提问，输入已构造好。
pub(in crate::runtime) struct HeldWorkResult {
    pub(in crate::runtime) assistant_id: AssistantId,
    pub(in crate::runtime) work_session_id: SessionId,
    pub(in crate::runtime) reception_session_id: SessionId,
    /// 给主人看的内容。
    pub(in crate::runtime) summary: String,
    /// 已导入接待会话的文件。
    pub(in crate::runtime) files: Vec<FileReference>,
    pub(in crate::runtime) input: NewStoredInput,
    /// 提问时为问题编号。
    pub(in crate::runtime) question: Option<String>,
}

impl AssistantRuntime {
    /// 联系人当前为委托办理时返回其关卡设置；其他方式返回空。
    pub(in crate::runtime) async fn delegate_gates(
        &self,
        assistant_id: &AssistantId,
        contact_id: &AssistantContactId,
    ) -> RuntimeResult<Option<DelegateGates>> {
        let Some(contact) = self
            .store
            .assistant_contacts(assistant_id.clone())
            .await
            .map_err(|e| RuntimeError::from_store("read contact for work gates", e))?
            .into_iter()
            .find(|c| &c.contact_id == contact_id)
        else {
            return Ok(None);
        };
        let Some(channel) = self
            .store
            .assistant_channels()
            .await
            .map_err(|e| RuntimeError::from_store("read channel for work gates", e))?
            .into_iter()
            .find(|c| c.channel_id == contact.channel_id)
        else {
            return Ok(None);
        };
        let reception = contact.reception(&channel).clone();
        if reception.mode != AssistantReceptionMode::Delegate {
            return Ok(None);
        }
        Ok(Some(DelegateGates {
            contact,
            platform: channel.platform,
            confirm_task: reception.confirm_delegation,
            confirm_result: reception.confirm_delivery,
        }))
    }

    pub(in crate::runtime) async fn delegates_work(
        &self,
        assistant_id: &AssistantId,
        contact_id: &AssistantContactId,
    ) -> RuntimeResult<bool> {
        Ok(self
            .delegate_gates(assistant_id, contact_id)
            .await?
            .is_some())
    }

    /// 关卡一：登记一项交给后台工作的任务；同一工具调用重试返回原确认 ID。
    pub(in crate::runtime) async fn hold_work_task(
        self: &Arc<Self>,
        task: HeldWorkTask,
    ) -> RuntimeResult<AssistantConfirmationId> {
        if let Some(existing) = self.contact_confirmations.existing_by_receipt(
            AssistantConfirmationKind::Delegation,
            task.reception.id(),
            &task.key,
        )? {
            return Ok(existing);
        }
        let contact_name =
            super::tools::confirmation_name(&task.context, self, &task.gates.contact).await?;
        let mut files = Vec::with_capacity(task.files.len());
        for file in task.files {
            files.push(
                self.snapshot_pending_file(task.reception.id(), file, task.resources.clone())
                    .await?,
            );
        }
        let (created_at_ms, expires_at_ms, deadline) = confirmation_expiry(self)?;
        let entry = PendingConfirmation {
            confirmation_id: new_confirmation_id()?,
            assistant_id: task.context.assistant_id.clone(),
            kind: AssistantConfirmationKind::Delegation,
            purpose: AssistantConfirmationPurpose::Work,
            route: PendingRoute::WorkTask {
                run: task.context.run_id.clone(),
                call: task.call,
                chain: task.chain,
            },
            contact_id: task.gates.contact.contact_id.clone(),
            contact_name,
            platform: task.gates.platform,
            source_session_id: task.reception.id().clone(),
            target_session_id: task.work_session_id,
            tool_receipt: task.key,
            message: task.message,
            files,
            created_at_ms,
            expires_at_ms,
            deadline,
        };
        self.register_confirmation(entry)
    }

    /// 关卡二开启时返回该联系人的关卡设置；否则汇报与提问直接送达。
    pub(in crate::runtime) async fn work_result_gate(
        &self,
        assistant_id: &AssistantId,
        contact_id: &AssistantContactId,
    ) -> RuntimeResult<Option<DelegateGates>> {
        Ok(self
            .delegate_gates(assistant_id, contact_id)
            .await?
            .filter(|gates| gates.confirm_result))
    }

    /// 关卡二：登记一项工作会话的汇报或提问；同一汇报重试不重复登记。
    pub(in crate::runtime) async fn hold_work_result(
        self: &Arc<Self>,
        held: HeldWorkResult,
        gates: DelegateGates,
    ) -> RuntimeResult<()> {
        let key =
            held.input
                .idempotency_key
                .clone()
                .ok_or(RuntimeError::InternalStateUnavailable {
                    component: "work result receipt",
                })?;
        if self
            .contact_confirmations
            .existing_by_receipt(
                AssistantConfirmationKind::Delivery,
                &held.work_session_id,
                &key,
            )?
            .is_some()
        {
            return Ok(());
        }
        // 文件已导入接待会话；按附件登记找回编号，供主人预览并核对内容。
        let attachments: Vec<_> = {
            let registry =
                self.attachments
                    .read()
                    .map_err(|_| RuntimeError::InternalStateUnavailable {
                        component: "attachment registry",
                    })?;
            held.files
                .iter()
                .filter_map(|file| {
                    registry
                        .values()
                        .find(|item| {
                            item.session_id == held.reception_session_id
                                && item.agent_readable_path == file.readable_path
                        })
                        .map(|item| item.attachment_id.clone())
                })
                .collect()
        };
        let mut files = Vec::with_capacity(attachments.len());
        for id in attachments {
            files.push(
                self.snapshot_pending_file(
                    &held.reception_session_id,
                    PublishFile::Attachment(id),
                    None,
                )
                .await?,
            );
        }
        let route = match held.question {
            Some(request_id) => PendingRoute::WorkQuestion {
                input: Box::new(held.input),
                request_id,
            },
            None => PendingRoute::WorkReport {
                input: Box::new(held.input),
            },
        };
        let (created_at_ms, expires_at_ms, deadline) = confirmation_expiry(self)?;
        let entry = PendingConfirmation {
            confirmation_id: new_confirmation_id()?,
            assistant_id: held.assistant_id,
            kind: AssistantConfirmationKind::Delivery,
            purpose: AssistantConfirmationPurpose::WorkResult,
            route,
            contact_id: gates.contact.contact_id.clone(),
            contact_name: gates.contact.display_name.clone(),
            platform: gates.platform,
            source_session_id: held.work_session_id,
            target_session_id: held.reception_session_id,
            tool_receipt: key,
            message: held.summary,
            files,
            created_at_ms,
            expires_at_ms,
            deadline,
        };
        self.register_confirmation(entry)?;
        Ok(())
    }

    fn register_confirmation(
        self: &Arc<Self>,
        entry: PendingConfirmation,
    ) -> RuntimeResult<AssistantConfirmationId> {
        let assistant_id = entry.assistant_id.clone();
        let (id, inserted) = self.contact_confirmations.insert_or_existing(entry)?;
        if inserted {
            self.ensure_confirmation_expiry_worker();
            self.publish(RuntimeEvent::AssistantConfirmationsChanged { assistant_id });
        }
        Ok(id)
    }

    /// 与 `send_to_work_session` 相同的任务输入：可见任务，内部说明来源接待会话与工具调用。
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn build_work_task_input(
        &self,
        target: &SessionController,
        reception: &SessionId,
        (run, call, chain): (&RunId, &ToolCallId, &InputId),
        key: IdempotencyKey,
        message_body: &str,
        owner_note: Option<&str>,
        files: &[FileReference],
    ) -> RuntimeResult<NewStoredInput> {
        target.ensure_active()?;
        let text = match owner_note {
            Some(note) => format!("{}\n\nNote from the owner: {note}", message_body.trim()),
            None => message_body.trim().to_owned(),
        };
        let variant = target.lock_state()?.current_variant;
        let mut message = crate::run::create_user_message(text, files.to_vec(), variant)?;
        message.origin = UserMessageOrigin::Runtime;
        InternalBoundaryCoordinator::append(
            &mut message,
            InternalBoundaryRequest {
                source: InternalBoundarySource::ControllerDelivery,
                text: format!(
                    "This visible task was delivered by controller session {} from run {}.",
                    reception.as_str(),
                    run.as_str()
                ),
            },
        )?;
        let envelope = CrossSessionInputEnvelope {
            chain_id: Some(chain.clone()),
            binding: CrossSessionInputBinding::ControllerDelivery {
                controller_session_id: reception.clone(),
                controller_run_id: run.clone(),
                controller_tool_call_id: call.clone(),
            },
            reply_route: Default::default(),
        };
        self.assistant_internal_input(target, message, key, envelope)
            .await
    }

    /// 放行已构造好的汇报或提问：重新分配身份后写入接待会话；主人修改时替换正文。
    /// 汇报不能脱离结算单独写入，改为一条确认后的内部输入，文件以路径列在正文中。
    pub(super) async fn deliver_held_locked(
        &self,
        entry: &PendingConfirmation,
        mut input: NewStoredInput,
        edited: Option<String>,
    ) -> RuntimeResult<()> {
        let target = self
            .session_loader
            .prepare_scoped(&entry.target_session_id, true)
            .await?;
        let _gate = target.mutation().await;
        target.ensure_healthy()?;
        if let Some(text) = edited.filter(|t| !t.trim().is_empty())
            && let Some(UserPart::Text(part)) = input
                .message
                .parts
                .iter_mut()
                .find(|p| matches!(p, UserPart::Text(_)))
        {
            part.text = format!("{OWNER_EDITED}\n{}", text.trim());
        }
        if matches!(entry.route, PendingRoute::WorkReport { .. }) {
            input = self.confirmed_report_input(&target, entry, input).await?;
        }
        if self
            .find_message_acceptance(
                &target,
                input
                    .idempotency_key
                    .as_ref()
                    .ok_or(RuntimeError::InternalStateUnavailable {
                        component: "held work result receipt",
                    })?,
            )
            .await?
            .is_none()
        {
            input.input_id = super::super::allocate_new_input(
                self.store.as_ref(),
                &target,
                &mut input.message.id,
            )
            .await?;
            input.agent_variant = target.lock_state()?.current_variant;
            input.accepted_at_ms = now_ms()?;
            let accepted = self
                .store
                .accept_input(input)
                .await
                .map_err(|e| RuntimeError::from_store("accept confirmed work result", e))?;
            if !accepted.is_duplicate() {
                let mut state = target.lock_state()?;
                projection::project_accepted_input(&mut state, accepted, None)?;
                state.resume_required = false;
            }
        }
        drop(_gate);
        self.wake_queue(target)
    }

    async fn confirmed_report_input(
        &self,
        target: &SessionController,
        entry: &PendingConfirmation,
        report: NewStoredInput,
    ) -> RuntimeResult<NewStoredInput> {
        let text = report
            .message
            .parts
            .iter()
            .find_map(|p| match p {
                UserPart::Text(part) => Some(part.text.as_str()),
                _ => None,
            })
            .unwrap_or_default();
        let (message, _) = InternalBoundaryCoordinator::hidden_message(InternalBoundaryRequest {
            source: InternalBoundarySource::WorkResultConfirmed,
            text: format!(
                "Report from your background work for this chat, released by the owner. Delivered files can be read at the listed paths.\n{text}"
            ),
        })?;
        let key = report
            .idempotency_key
            .ok_or(RuntimeError::InternalStateUnavailable {
                component: "held work report receipt",
            })?;
        let envelope = CrossSessionInputEnvelope {
            binding: CrossSessionInputBinding::WorkResultConfirmed {
                source_session_id: entry.source_session_id.clone(),
                confirmation_id: entry.confirmation_id.clone(),
            },
            chain_id: report.cross_session.and_then(|e| e.chain_id),
            reply_route: Default::default(),
        };
        self.assistant_internal_input(target, message, key, envelope)
            .await
    }

    /// 提问未获确认：仍在等待时答复工作会话，让它按自己的判断继续。
    pub(super) async fn decline_work_question(
        &self,
        work_session_id: &SessionId,
        request_id: &str,
    ) -> RuntimeResult<()> {
        let session = self
            .session_loader
            .prepare_scoped(work_session_id, true)
            .await?;
        let _gate = session.mutation().await;
        session.ensure_healthy()?;
        let question = session.lock_state()?.feedback.get(request_id).cloned();
        let Some(question) = question.filter(waiting_now(&session)) else {
            return Ok(());
        };
        let answers = question
            .questions
            .iter()
            .map(|_| FeedbackAnswer {
                selected_options: Vec::new(),
                text: QUESTION_DECLINED.to_owned(),
            })
            .collect();
        self.commit_wait_answer(&session, question, answers).await?;
        Ok(())
    }
}

/// 问题仍待答复，且提出它的执行仍在等待。
fn waiting_now(session: &SessionController) -> impl Fn(&FeedbackRequestSnapshot) -> bool + '_ {
    move |question| {
        question.status == FeedbackStatus::Pending
            && question.mode != FeedbackMode::EndTurn
            && session.lock_state().is_ok_and(|state| {
                state.active_run.as_ref().is_some_and(|run| {
                    run.run_id == question.run_id && !run.cancellation.is_cancelled()
                })
            })
    }
}
