//! 主控 Run 的最小跨会话工具与权威执行用例。
//!
//! 本模块刻意分开三种阶段：主控工具发起命令、源 Run 结算前准备代理报告、源 Run 事务提交后
//! 把报告投影到主控 Session。跨 Session 流程任何时刻只获取一个 Session mutation gate；
//! Store 是权威事实，内存投影和 RuntimeEvent 只在可靠提交后更新。

use std::sync::Arc;

use agent_types::UserMessageOrigin;
use assistant_protocol::{
    GoalId, IdempotencyKey, InputId, RunId, RunStatus, RuntimeErrorInfo, RuntimeEvent, SessionId,
    ToolCallId,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};

use crate::{
    CrossSessionInputBinding, CrossSessionInputEnvelope, InputChannelSource, InputOrigin,
    NewStoredInput, ReplyRoute, RuntimeError, RuntimeResult, RuntimeStore, SessionRole,
    StoredInputState,
    config::ConfigRegistry,
    internal_boundary::{
        InternalBoundaryCoordinator, InternalBoundaryRequest, InternalBoundarySource,
    },
    observation::ObservationCoordinator,
    run::{allocate_input_id, create_user_message, ensure_message_id_available},
    session::SessionController,
};

use super::{
    goal::ensure_goal_model_supported,
    input::projection::{AcceptedInputProjection, project_accepted_input},
};

mod tool;

pub(crate) use tool::ControllerAuthorizationFacts;

const MAX_CROSS_SESSION_INPUT_BYTES: usize = 64 * 1024;
const MAX_PROXY_REPORT_RESULT_BYTES: usize = 48 * 1024;

type WakeQueue = dyn Fn(Arc<SessionController>) -> RuntimeResult<()> + Send + Sync;

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub(super) struct DeliveryReceipt {
    pub target_session_id: String,
    pub input_id: String,
    pub run_id: Option<String>,
    pub status: &'static str,
}

pub(super) struct WorkDelivery<'a> {
    pub key: IdempotencyKey,
    pub controller: &'a super::assistant_work::WorkController,
    pub runtime: &'a super::AssistantRuntime,
    pub files: Vec<super::assistant_chat::publish::PublishFile>,
    pub resources: Option<&'a dyn crate::ArtifactFiles>,
    pub interrupt: bool,
}

pub(super) struct TaskDelivery<'a> {
    pub controller: &'a SessionId,
    pub run: &'a RunId,
    pub call: &'a ToolCallId,
    pub message: String,
}

pub(crate) struct ProxyReportDraft {
    pub(crate) owner: Option<assistant_protocol::AssistantId>,
    pub(crate) contact_id: Option<assistant_protocol::AssistantContactId>,
    pub(crate) chain: Option<InputId>,
    pub(crate) files: Vec<agent_types::FileReference>,
    pub(crate) file_errors: Vec<String>,
    pub(crate) questions: Vec<assistant_protocol::FeedbackRequestSnapshot>,
    pub(crate) source_session_id: SessionId,
    pub(crate) source_title: String,
    pub(crate) source_run_id: RunId,
    pub(crate) source_goal_id: Option<GoalId>,
    pub(crate) goal_summary: Option<String>,
    pub(crate) source_run_status: RunStatus,
    pub(crate) controller_session_id: SessionId,
    /// 工作会话在本次 Run 中用交付工具交回的正文；最终回复不再交给主控。
    pub(crate) deliveries: Vec<String>,
    pub(crate) error: Option<RuntimeErrorInfo>,
    pub(crate) accepted_at_ms: i64,
    pub(crate) reply_route: ReplyRoute,
    /// 交付工具调用时立即送达：文件已由调用方导入，按这次调用去重，不等源 Run 结算。
    pub(crate) immediate: Option<ToolCallId>,
}

pub(crate) fn reply_route_for_input(input: &crate::StoredInput) -> ReplyRoute {
    if let Some(envelope) = input.cross_session.as_ref()
        && matches!(
            envelope.binding,
            CrossSessionInputBinding::ControllerDelivery { .. }
        )
    {
        return envelope.reply_route.clone();
    }
    input
        .goal_binding
        .as_ref()
        .and_then(|binding| binding.reply_route.clone())
        .unwrap_or_default()
}

/// 工具实例共享的 Runtime 私有协调器；不持有 Controller Session mutation gate。
pub(crate) struct ControllerToolCoordinator {
    session_loader: Arc<super::session_loading::SessionLoader>,
    config_registry: Arc<ConfigRegistry>,
    store: Arc<dyn RuntimeStore>,
    events: ObservationCoordinator,
    assistant_runtime: Option<std::sync::Weak<super::AssistantRuntime>>,
    wake_queue: Arc<WakeQueue>,
}

impl ControllerToolCoordinator {
    pub(super) fn new(
        session_loader: Arc<super::session_loading::SessionLoader>,
        config_registry: Arc<ConfigRegistry>,
        store: Arc<dyn RuntimeStore>,
        events: ObservationCoordinator,
        assistant_runtime: Option<std::sync::Weak<super::AssistantRuntime>>,
        wake_queue: Arc<WakeQueue>,
    ) -> Self {
        Self {
            session_loader,
            config_registry,
            store,
            events,
            assistant_runtime,
            wake_queue,
        }
    }

    pub(super) async fn deliver_to(
        &self,
        task: TaskDelivery<'_>,
        target: &Arc<SessionController>,
        mut work: Option<WorkDelivery<'_>>,
    ) -> RuntimeResult<DeliveryReceipt> {
        let TaskDelivery {
            controller: controller_session_id,
            run: controller_run_id,
            call: controller_tool_call_id,
            message: message_text,
        } = task;
        let target_session_id = target.id();
        let message_text = message_text.trim().to_owned();
        if message_text.is_empty() || message_text.len() > MAX_CROSS_SESSION_INPUT_BYTES {
            return Err(RuntimeError::InvalidRequest {
                reason: "controller message must be non-empty and within the input limit",
            });
        }
        let _mutation = target.mutation().await;
        target.ensure_healthy()?;
        target.ensure_standard_role()?;
        let idempotency_key = match &work {
            Some(w) => w.key.clone(),
            None => delivery_idempotency_key(
                controller_session_id,
                controller_run_id,
                controller_tool_call_id,
            )?,
        };
        if let Some(delivery) = &work
            && let Some(accepted) = delivery
                .runtime
                .find_message_acceptance(target, &idempotency_key)
                .await?
        {
            return Ok(DeliveryReceipt {
                target_session_id: target_session_id.to_string(),
                input_id: accepted.input_id().to_string(),
                run_id: accepted.run_id().map(ToString::to_string),
                status: "already_accepted",
            });
        }
        if let Some(delivery) = &work {
            delivery.runtime.reactivate_work_session(target).await?;
        }
        target.ensure_active()?;
        let history = crate::runtime::load_identity_history(self.store.as_ref(), target).await?;
        let (variant, input_id) = {
            let state = target.lock_state()?;
            if let Some(existing) = state
                .inputs
                .values()
                .find(|input| input.stored.idempotency_key.as_ref() == Some(&idempotency_key))
            {
                return Ok(DeliveryReceipt {
                    target_session_id: target_session_id.as_str().to_owned(),
                    input_id: existing.stored.input_id.as_str().to_owned(),
                    run_id: existing
                        .first_run_id
                        .as_ref()
                        .map(|id| id.as_str().to_owned()),
                    status: "already_accepted",
                });
            }
            if work.is_none()
                && (state
                    .proxy
                    .as_ref()
                    .map(|proxy| &proxy.controller_session_id)
                    != Some(controller_session_id)
                    || state
                        .inputs
                        .values()
                        .any(|input| input.stored.state == StoredInputState::Queued))
            {
                return Err(RuntimeError::SessionBusy {
                    session_id: target_session_id.clone(),
                });
            }
            (state.current_variant, allocate_input_id(&state, &history)?)
        };
        // 工作会话认领任务时按 Goal 执行，派工时先确认工作模型支持工具调用。
        if let Some(delivery) = &work {
            let model_selection = delivery
                .controller
                .assistant(delivery.runtime)
                .await?
                .item
                .assistant
                .model_selection;
            ensure_goal_model_supported(
                &self.config_registry,
                target.as_ref(),
                model_selection.as_ref(),
                self.store.as_ref(),
            )
            .await?;
        }
        let reply_route = self
            .reply_route(controller_session_id, controller_run_id)
            .await?;
        let files = if let Some(w) = &mut work {
            let mut sources = Vec::new();
            for file in std::mem::take(&mut w.files) {
                sources.push(
                    file.open(w.resources)
                        .await
                        .unwrap_or(crate::ChatFileSource::ImportReceiptOnly),
                );
            }
            super::assistant_work::import_files(
                w.runtime,
                controller_session_id,
                target_session_id,
                &idempotency_key,
                sources,
            )
            .await?
        } else {
            Vec::new()
        };
        let mut message = create_user_message(message_text, files, variant)?;
        {
            let state = target.lock_state()?;
            ensure_message_id_available(&mut message.id, &state, &history)?;
        }
        message.origin = UserMessageOrigin::Runtime;
        InternalBoundaryCoordinator::append(
            &mut message,
            InternalBoundaryRequest {
                source: InternalBoundarySource::ControllerDelivery,
                text: format!(
                    "This visible task was delivered by controller session {} from run {}.",
                    controller_session_id.as_str(),
                    controller_run_id.as_str()
                ),
            },
        )?;
        let envelope = CrossSessionInputEnvelope {
            chain_id: work.as_ref().map(|w| w.controller.chain.clone()),
            binding: CrossSessionInputBinding::ControllerDelivery {
                controller_session_id: controller_session_id.clone(),
                controller_run_id: controller_run_id.clone(),
                controller_tool_call_id: controller_tool_call_id.clone(),
            },
            reply_route: reply_route.clone(),
        };
        let accepted_at_ms = super::now_ms()?;
        let accepted = self
            .store
            .accept_input(NewStoredInput {
                feedback_answer: None,
                agent_shell_target: None,
                input_id,

                session_id: target_session_id.clone(),
                idempotency_key: Some(idempotency_key),
                agent_variant: variant,
                origin: InputOrigin::Runtime,
                goal_binding: None,
                cross_session: Some(envelope),
                channel_source: None,
                skill_activation: None,
                mcp_selection: None,

                message,
                new_goal: None,
                resumed_goal: None,
                generated_title: None,
                accepted_at_ms,
            })
            .await
            .map_err(|source| RuntimeError::from_store("deliver controller message", source))?;
        let mut receipt = DeliveryReceipt {
            target_session_id: target_session_id.as_str().to_owned(),
            input_id: accepted.input_id().as_str().to_owned(),
            run_id: accepted.run_id().map(|id| id.as_str().to_owned()),
            status: if accepted.is_duplicate() {
                "already_accepted"
            } else {
                "accepted"
            },
        };
        if !accepted.is_duplicate() {
            let projection = {
                let mut state = target.lock_state()?;
                // 主控已作出新的派工决定，允许继续消费重启留下的队列。
                if work.is_some() {
                    state.resume_required = false;
                }
                project_accepted_input(&mut state, accepted, None)?
            };
            if let Some(w) = &work
                && w.interrupt
            {
                receipt.status = if w
                    .runtime
                    .interrupt_work_input(target, &projection.input_id, false)
                    .await
                    .is_ok()
                {
                    "prioritized"
                } else {
                    "queued"
                };
            }
            self.publish_and_wake_projected_input(target, projection, None)?;
        }
        Ok(receipt)
    }

    /// 所属助理收束时仍结算源 Run，但不再向主控投递。
    pub(crate) async fn work_report_target(
        &self,
        session: &SessionController,
    ) -> RuntimeResult<Option<SessionId>> {
        let Some(id) = &session.assistant_id else {
            return Ok(None);
        };
        // 只有工作会话向主控汇报；助理计划的定时执行会话同属该助理，但结果走定时投递。
        if session.role()? != SessionRole::Standard || !super::is_work_session(session.id()) {
            return Ok(None);
        }
        // Host 停机只收束本轮。下次启动由主控收到内插后检查未完工作。
        if let Some(runtime) = self.assistant_runtime.as_ref().and_then(|r| r.upgrade())
            && runtime.lifecycle()? != assistant_protocol::RuntimeLifecycle::Running
        {
            return Ok(None);
        }
        let row = self
            .store
            .assistants(crate::AssistantLookup::Id(id.clone()))
            .await
            .map_err(|e| RuntimeError::from_store("find work report recipient", e))?
            .into_iter()
            .next()
            .filter(|a| !a.deleting);
        let Some(row) = row else {
            return Ok(None);
        };
        if let Some(contact_id) = &session.contact_id {
            let reception = self
                .store
                .assistant_contacts(id.clone())
                .await
                .map_err(|e| RuntimeError::from_store("find contact work report recipient", e))?
                .into_iter()
                .find(|contact| &contact.contact_id == contact_id)
                .and_then(|contact| contact.reception_session_id);
            return Ok(reception);
        }
        Ok(Some(row.controller_session_id))
    }

    /// 在源 Run 结算事务开始前构造代理报告 Input，但不持久化或修改主控 Session。
    ///
    /// 调用方仍持有源 Session mutation gate，因此这里只短暂读取主控 Session 当前变体和审批模式，
    /// 并分配报告 Input ID。返回值随后作为源 Run settlement 的可选 effect 原子提交。
    pub(crate) async fn prepare_proxy_report(
        &self,
        mut draft: ProxyReportDraft,
    ) -> RuntimeResult<Option<NewStoredInput>> {
        let target = self.session(&draft.controller_session_id).await?;
        target.ensure_healthy()?;
        if draft.owner.is_some() && target.lock_state()?.assistant_deleting {
            return Ok(None);
        }
        target.ensure_active()?;
        let history = crate::runtime::load_identity_history(self.store.as_ref(), &target).await?;
        let (variant, input_id) = {
            let state = target.lock_state()?;
            if target.assistant_id != draft.owner
                || target.contact_id != draft.contact_id
                || state.role != SessionRole::Controller
            {
                return Err(RuntimeError::ControllerUnavailable);
            }
            (state.current_variant, allocate_input_id(&state, &history)?)
        };
        if draft.owner.is_some()
            && draft.immediate.is_none()
            && let Some(runtime) = self.assistant_runtime.as_ref().and_then(|w| w.upgrade())
            && let Some(source) = self.session_loader.cached(&draft.source_session_id)?
        {
            super::assistant_work::report_files(&runtime, &source, &mut draft).await?;
        }
        // 委托办理开启关卡二时，为同事做的工作汇报先等主人确认，不随本次结算写入接待会话。
        let runtime = self.assistant_runtime.as_ref().and_then(|w| w.upgrade());
        let gate = match (&runtime, &draft.owner, &draft.contact_id) {
            (Some(runtime), Some(owner), Some(contact)) => runtime
                .work_result_gate(owner, contact)
                .await?
                .map(|gates| (owner.clone(), gates)),
            _ => None,
        };
        let held = gate.map(|(owner, gates)| {
            (
                owner,
                gates,
                draft.source_session_id.clone(),
                report_summary(&draft),
                draft.files.clone(),
            )
        });
        let mut input = build_proxy_report_input(draft, variant, input_id)?;
        {
            let state = target.lock_state()?;
            ensure_message_id_available(&mut input.message.id, &state, &history)?;
        }
        if let (Some(runtime), Some((owner, gates, work, summary, files))) = (runtime, held) {
            runtime
                .hold_work_result(
                    super::assistant_reception::HeldWorkResult {
                        assistant_id: owner,
                        work_session_id: work,
                        reception_session_id: target.id().clone(),
                        summary,
                        files,
                        input,
                        question: None,
                    },
                    gates,
                )
                .await?;
            return Ok(None);
        }
        Ok(Some(input))
    }

    /// 将 Store 可靠接纳的代理报告或定时结果投影到主控队列。
    ///
    /// 调用方已完成入队事务，本函数只投影并唤醒主控。调用方必须先完成源 Session 的内存结算并释放源 mutation gate，本函数随后只取
    /// 主控 Session gate，避免同时持有两个 Session gate。若崩溃恢复或安全重试发现同一 Input 已在
    /// 内存中，则直接返回；否则完成统一 Session lane 投影，再发布可丢失的观察事件并唤醒 Queue。
    pub(crate) async fn project_controller_report(
        &self,
        accepted: crate::AcceptedInput,
    ) -> RuntimeResult<()> {
        let target = self
            .session_loader
            .prepare_scoped(accepted.session_id(), true)
            .await?;
        let _mutation = target.mutation().await;
        let projection = {
            let mut state = target.lock_state()?;
            if accepted.is_duplicate() || state.inputs.contains_key(accepted.input_id()) {
                return Ok(());
            }
            project_accepted_input(&mut state, accepted, None)?
        };
        // 观察事件和 Queue 唤醒不属于内存投影临界区；先释放主控 gate，也让后续 driver 能取得它。
        drop(_mutation);
        self.publish_and_wake_projected_input(&target, projection, None)
    }

    /// 发布 Store 成功后的观察事件并唤醒目标 Queue；事件丢失可由 Session 快照恢复。
    fn publish_and_wake_projected_input(
        &self,
        target: &Arc<SessionController>,
        projection: AcceptedInputProjection,
        goal: Option<assistant_protocol::GoalSnapshot>,
    ) -> RuntimeResult<()> {
        if let Some(goal) = goal {
            let _ = self.events.send(RuntimeEvent::GoalChanged {
                session_id: target.id().clone(),
                goal_id: goal.goal_id,
                generation: goal.generation,
            });
        }
        if let Some(revision) = projection.queue_revision {
            let _ = self.events.send(RuntimeEvent::QueueChanged {
                session_id: target.id().clone(),
                revision,
            });
        }
        (self.wake_queue)(target.clone())
    }

    async fn session(&self, session_id: &SessionId) -> RuntimeResult<Arc<SessionController>> {
        self.session_loader.load_scoped(session_id, true).await
    }
}

pub(crate) fn build_proxy_report_input(
    draft: ProxyReportDraft,
    variant: assistant_protocol::AgentVariant,
    input_id: InputId,
) -> RuntimeResult<NewStoredInput> {
    let text = proxy_report_text(&draft);
    let mut message = create_user_message(text, draft.files, variant)?;
    message.origin = UserMessageOrigin::Runtime;
    InternalBoundaryCoordinator::append(
        &mut message,
        InternalBoundaryRequest {
            source: InternalBoundarySource::ProxyReport,
            text: format!(
                "This visible report was emitted by managed session {} from run {} with terminal status {}.",
                draft.source_session_id.as_str(),
                draft.source_run_id.as_str(),
                run_status_label(draft.source_run_status),
            ),
        },
    )?;
    let idempotency_key = match &draft.immediate {
        Some(call) => {
            work_delivery_idempotency_key(&draft.source_session_id, &draft.source_run_id, call)?
        }
        None => proxy_report_idempotency_key(&draft.source_session_id, &draft.source_run_id)?,
    };
    let has_delivery = !draft.deliveries.is_empty();
    let binding = match draft.immediate {
        Some(_) => CrossSessionInputBinding::WorkDelivery {
            source_session_id: draft.source_session_id,
            source_run_id: draft.source_run_id,
            source_goal_id: draft.source_goal_id,
        },
        None => CrossSessionInputBinding::ProxyReport {
            source_session_id: draft.source_session_id,
            source_run_id: draft.source_run_id,
            source_goal_id: draft.source_goal_id,
            source_run_status: draft.source_run_status,
            has_delivery,
        },
    };
    Ok(NewStoredInput {
        feedback_answer: None,
        agent_shell_target: None,
        input_id,

        session_id: draft.controller_session_id,
        idempotency_key: Some(idempotency_key),
        agent_variant: variant,
        origin: InputOrigin::Runtime,
        goal_binding: None,
        cross_session: Some(CrossSessionInputEnvelope {
            chain_id: draft.chain,
            binding,
            reply_route: draft.reply_route,
        }),
        channel_source: None,
        skill_activation: None,
        mcp_selection: None,

        message,
        new_goal: None,
        resumed_goal: None,
        generated_title: None,
        accepted_at_ms: draft.accepted_at_ms,
    })
}

impl ControllerToolCoordinator {
    async fn reply_route(
        &self,
        controller_session_id: &SessionId,
        controller_run_id: &RunId,
    ) -> RuntimeResult<ReplyRoute> {
        let controller = self.session(controller_session_id).await?;
        let state = controller.lock_state()?;
        let run =
            state
                .runs
                .get(controller_run_id)
                .ok_or(RuntimeError::InternalStateUnavailable {
                    component: "controller delivery source run",
                })?;
        let input =
            state
                .inputs
                .get(run.input_id())
                .ok_or(RuntimeError::InternalStateUnavailable {
                    component: "controller delivery source input",
                })?;
        Ok(match input.stored.channel_source.as_ref() {
            Some(InputChannelSource::Device(source)) => ReplyRoute::Device {
                device_id: source.device_id.clone(),
                requested_output: source.requested_output,
            },
            _ => ReplyRoute::SessionDefault,
        })
    }
}

pub(super) fn delivery_idempotency_key(
    controller_session_id: &SessionId,
    controller_run_id: &RunId,
    controller_tool_call_id: &ToolCallId,
) -> RuntimeResult<IdempotencyKey> {
    let mut hasher = Sha256::new();
    hasher.update(b"controller-delivery-v1\0");
    hasher.update(controller_session_id.as_str().as_bytes());
    hasher.update(b"\0");
    hasher.update(controller_run_id.as_str().as_bytes());
    hasher.update(b"\0");
    hasher.update(controller_tool_call_id.as_str().as_bytes());
    IdempotencyKey::new(format!("cd_{}", URL_SAFE_NO_PAD.encode(hasher.finalize()))).map_err(|_| {
        RuntimeError::InternalStateUnavailable {
            component: "controller delivery idempotency key",
        }
    })
}

/// 立即交付按工具调用去重；同一 Run 多次交付各自送达，重试同一调用不重复。
pub(super) fn work_delivery_idempotency_key(
    source_session_id: &SessionId,
    source_run_id: &RunId,
    call: &ToolCallId,
) -> RuntimeResult<IdempotencyKey> {
    let mut hasher = Sha256::new();
    hasher.update(b"work-delivery-v1\0");
    hasher.update(source_session_id.as_str().as_bytes());
    hasher.update(b"\0");
    hasher.update(source_run_id.as_str().as_bytes());
    hasher.update(b"\0");
    hasher.update(call.as_str().as_bytes());
    IdempotencyKey::new(format!("wd_{}", URL_SAFE_NO_PAD.encode(hasher.finalize()))).map_err(|_| {
        RuntimeError::InternalStateUnavailable {
            component: "work delivery idempotency key",
        }
    })
}

pub(super) fn proxy_report_idempotency_key(
    source_session_id: &SessionId,
    source_run_id: &RunId,
) -> RuntimeResult<IdempotencyKey> {
    let mut hasher = Sha256::new();
    hasher.update(b"proxy-report-v1\0");
    hasher.update(source_session_id.as_str().as_bytes());
    hasher.update(b"\0");
    hasher.update(source_run_id.as_str().as_bytes());
    IdempotencyKey::new(format!("pr_{}", URL_SAFE_NO_PAD.encode(hasher.finalize()))).map_err(|_| {
        RuntimeError::InternalStateUnavailable {
            component: "proxy report idempotency key",
        }
    })
}

/// 给主人确认时看的汇报内容：结果或未完成的原因，以及待答复的问题。
fn report_summary(draft: &ProxyReportDraft) -> String {
    let mut text = match &draft.error {
        Some(error) => format!("未完成：{}", error.message),
        None if !draft.deliveries.is_empty() => draft.deliveries.join("\n\n"),
        None => format!(
            "后台工作已结束（{}）",
            run_status_label(draft.source_run_status)
        ),
    };
    for question in draft.questions.iter().flat_map(|q| &q.questions) {
        text.push_str("\n问题：");
        text.push_str(&question.question);
    }
    for error in &draft.file_errors {
        text.push_str("\n文件不可用：");
        text.push_str(error);
    }
    truncate_utf8(&text, MAX_CROSS_SESSION_INPUT_BYTES)
}

fn proxy_report_text(draft: &ProxyReportDraft) -> String {
    let mut text = format!(
        "{}\nSession: {} ({})\nRun: {}\nStatus: {}",
        if draft.deliveries.is_empty() {
            "Work session notice"
        } else {
            "Work session delivery"
        },
        draft.source_title,
        draft.source_session_id.as_str(),
        draft.source_run_id.as_str(),
        run_status_label(draft.source_run_status),
    );
    if let Some(goal_id) = draft.source_goal_id.as_ref() {
        text.push_str("\nGoal: ");
        text.push_str(goal_id.as_str());
    }
    if let Some(summary) = draft.goal_summary.as_deref() {
        text.push_str("\nGoal status: ");
        text.push_str(summary);
    }
    if let Some(error) = draft.error.as_ref() {
        text.push_str("\nError: ");
        text.push_str(&runtime_error_code_label(error.code));
        text.push_str(" — ");
        text.push_str(&truncate_utf8(
            &error.message,
            MAX_PROXY_REPORT_RESULT_BYTES,
        ));
    }
    for delivery in &draft.deliveries {
        text.push_str("\nDelivery:\n");
        let result = truncate_utf8(delivery, MAX_PROXY_REPORT_RESULT_BYTES);
        text.push_str(&result);
        if result.len() < delivery.len() {
            text.push_str("\n[truncated: true]");
        }
    }
    for question in &draft.questions {
        if let Ok(body) = serde_json::to_string(question) {
            text.push_str(&format!("\nPending work question: {body}"));
        }
    }
    for file in &draft.files {
        text.push_str(&format!(
            "\nDelivered file: {} ({})",
            file.original_name, file.readable_path
        ));
    }
    for error in &draft.file_errors {
        text.push_str(&format!("\nUnavailable file: {error}"));
    }
    truncate_utf8(&text, MAX_CROSS_SESSION_INPUT_BYTES)
}

fn truncate_utf8(value: &str, max_bytes: usize) -> String {
    if value.len() <= max_bytes {
        return value.to_owned();
    }
    let mut boundary = max_bytes;
    while !value.is_char_boundary(boundary) {
        boundary -= 1;
    }
    value[..boundary].to_owned()
}

fn run_status_label(status: RunStatus) -> &'static str {
    match status {
        RunStatus::Completed => "completed",
        RunStatus::Failed => "failed",
        RunStatus::Cancelled => "cancelled",
        RunStatus::Interrupted => "interrupted",
        // 立即交付时工作会话仍在收尾。
        RunStatus::Running => "delivered, work session still finishing",
        _ => "unsupported",
    }
}

fn runtime_error_code_label(code: assistant_protocol::RuntimeErrorCode) -> String {
    serde_json::to_string(&code)
        .unwrap_or_else(|_| "\"internal\"".to_owned())
        .trim_matches('"')
        .to_owned()
}
