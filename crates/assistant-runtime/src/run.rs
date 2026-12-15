//! Runtime Run 领域状态、标识分配与子模块入口。

mod model_diagnostics;
mod recorder;
mod settlement;
mod supervisor;

use std::{collections::HashMap, sync::Arc};

pub(crate) use model_diagnostics::{
    ModelFailureDiagnostics, RunModelDiagnostics, model_failure_kind, model_failure_kind_value,
};
pub(crate) use recorder::RuntimeRecorder;
pub(crate) use settlement::{
    RunContinuationResult, RunSettlementContext, RunSettlementResult, continue_run_if_required,
    settle_run, settle_run_with_error,
};
pub(crate) use supervisor::observe_run_execution;

use agent_types::{
    FileReference, FileReferencesPart, MessageId, PartId, TextPart, UserMessage, UserPart,
};
use assistant_protocol::{
    AgentVariant, ApprovalMode, InputId, ReasoningEffortKey, RunId, RunSnapshot, RunStatus,
    RuntimeErrorInfo, RuntimeEvent, SessionId, ToolActivitySnapshot,
};
use tokio_util::sync::CancellationToken;

use crate::{
    RuntimeError, RuntimeResult, StoredRun, id,
    internal_boundary::{
        InternalBoundaryCoordinator, InternalBoundaryRequest, InternalBoundarySource,
    },
    session::SessionState,
};

use self::settlement::RunSettlement;

/// Session 内保存的 Runtime Run 权威记录。
pub(crate) struct RunRecord {
    run_id: RunId,
    session_id: SessionId,
    input_id: InputId,
    attempt: u32,
    created_at_ms: Option<i64>,
    started_at_ms: Option<i64>,
    status: RunStatus,
    variant: AgentVariant,
    /// Run 接受时的审计基线；活动工具授权不读取该字段。
    approval_mode: ApprovalMode,
    reasoning_effort: Option<ReasoningEffortKey>,
    shell: Option<crate::FrozenShellEnvironment>,
    cancel_requested: bool,
    active_step: Option<u32>,
    /// 与执行器共享同一诊断 owner；只读快照不另存一份请求状态。
    pub(crate) model_diagnostics: Option<Arc<RunModelDiagnostics>>,
    reasoning: Vec<assistant_protocol::ReasoningPartSnapshot>,
    text: String,
    tools: Vec<ToolActivitySnapshot>,
    error: Option<RuntimeErrorInfo>,
    message_ids: Vec<MessageId>,
    message_steps: HashMap<MessageId, u32>,
    finished_at_ms: Option<i64>,
}

impl RunRecord {
    pub(crate) fn accepted(run: &StoredRun, message_ids: Vec<MessageId>) -> Self {
        Self {
            run_id: run.run_id.clone(),
            session_id: run.session_id.clone(),
            input_id: run.input_id.clone(),
            attempt: run.attempt,
            created_at_ms: Some(run.created_at_ms),
            started_at_ms: run.started_at_ms,
            status: RunStatus::Accepted,
            variant: run.agent_variant,
            approval_mode: run.approval_mode,
            reasoning_effort: run.reasoning_effort,
            shell: run.shell.clone(),
            cancel_requested: false,
            active_step: None,
            model_diagnostics: None,
            reasoning: Vec::new(),
            text: String::new(),
            tools: Vec::new(),
            error: None,
            message_ids,
            message_steps: run.message_steps.clone(),
            finished_at_ms: None,
        }
    }

    pub(crate) fn recovered(run: StoredRun) -> Self {
        Self {
            run_id: run.run_id,
            session_id: run.session_id,
            input_id: run.input_id,
            attempt: run.attempt,
            created_at_ms: Some(run.created_at_ms),
            started_at_ms: run.started_at_ms,
            status: run.status,
            variant: run.agent_variant,
            approval_mode: run.approval_mode,
            reasoning_effort: run.reasoning_effort,
            shell: run.shell,
            cancel_requested: run.cancel_requested,
            active_step: None,
            model_diagnostics: None,
            reasoning: Vec::new(),
            text: String::new(),
            tools: Vec::new(),
            error: run.error,
            message_ids: run.message_ids,
            message_steps: run.message_steps,
            finished_at_ms: run.finished_at_ms,
        }
    }

    pub(crate) fn extend_message_ids(&mut self, messages: impl IntoIterator<Item = MessageId>) {
        self.message_ids.extend(messages);
    }

    pub(crate) fn extend_message_ids_at_step(
        &mut self,
        messages: impl IntoIterator<Item = MessageId>,
        step: u32,
    ) {
        for message_id in messages {
            self.message_steps.insert(message_id.clone(), step);
            self.message_ids.push(message_id);
        }
    }

    pub(crate) fn snapshot(&self) -> RunSnapshot {
        RunSnapshot {
            run_id: self.run_id.clone(),
            session_id: self.session_id.clone(),
            input_id: self.input_id.clone(),
            attempt: self.attempt,
            created_at_ms: self.created_at_ms,
            started_at_ms: self.started_at_ms,
            finished_at_ms: self.finished_at_ms,
            status: self.status,
            variant: self.variant,
            approval_mode: self.approval_mode,
            reasoning_effort: self.reasoning_effort,
            cancel_requested: self.cancel_requested,
            active_step: self.active_step(),
            model_request: self.model_diagnostics.as_ref().and_then(|diagnostics| {
                (self.status == RunStatus::Running)
                    .then(|| diagnostics.request_snapshot())
                    .flatten()
            }),
            reasoning_parts: self.reasoning.clone(),
            text: self.text.clone(),
            tools: self.tools.clone(),
            error: self.error.clone(),
        }
    }

    pub(crate) fn mark_running(&mut self) -> bool {
        if self.status == RunStatus::Accepted {
            self.status = RunStatus::Running;
            true
        } else {
            false
        }
    }

    pub(crate) fn freeze_execution(
        &mut self,
        effort: Option<ReasoningEffortKey>,
        shell: Option<crate::FrozenShellEnvironment>,
        started_at_ms: i64,
    ) {
        debug_assert_eq!(self.status, RunStatus::Accepted);
        self.reasoning_effort = effort;
        self.shell = shell;
        self.started_at_ms = Some(started_at_ms);
    }

    pub(crate) fn shell(&self) -> Option<&crate::FrozenShellEnvironment> {
        self.shell.as_ref()
    }

    pub(crate) fn mark_cancelling(&mut self) -> bool {
        if self.status.is_terminal() || self.status == RunStatus::Cancelling {
            return false;
        }
        self.status = RunStatus::Cancelling;
        self.cancel_requested = true;
        true
    }

    /// 开始新的模型 Step 时只保留该 Step 的流式可见正文；可靠历史由 Conversation 承载。
    pub(crate) fn start_step(&mut self, step: u32) {
        if self.active_step == Some(step) {
            return;
        }
        self.active_step = Some(step);
        self.reasoning.clear();
        self.text.clear();
    }

    /// 即使 `StepStarted` 被背压丢弃，delta 自身也能建立正确 step 边界。
    pub(crate) fn append_reasoning(
        &mut self,
        step: u32,
        part_id: assistant_protocol::PartId,
        source: assistant_protocol::ReasoningSource,
        delta: &str,
    ) {
        self.start_step(step);
        if let Some(part) = self
            .reasoning
            .iter_mut()
            .find(|part| part.part_id == part_id)
        {
            part.text.push_str(delta);
        } else {
            self.reasoning
                .push(assistant_protocol::ReasoningPartSnapshot {
                    part_id,
                    source,
                    text: delta.to_owned(),
                });
        }
    }

    /// 即使 `StepStarted` 被背压丢弃，delta 自身也能建立正确 step 边界。
    pub(crate) fn append_text(&mut self, step: u32, delta: &str) {
        self.start_step(step);
        self.text.push_str(delta);
    }

    pub(crate) fn input_id(&self) -> &InputId {
        &self.input_id
    }
    pub(crate) fn message_ids(&self) -> &[MessageId] {
        &self.message_ids
    }
    pub(crate) fn message_step(&self, message_id: &MessageId) -> Option<u32> {
        self.message_steps.get(message_id).copied()
    }
    pub(crate) fn attempt(&self) -> u32 {
        self.attempt
    }
    pub(crate) fn active_step(&self) -> Option<u32> {
        if self.status.is_terminal() {
            None
        } else {
            self.active_step
        }
    }

    pub(crate) fn status(&self) -> RunStatus {
        self.status
    }
    pub(crate) fn finished_at_ms(&self) -> Option<i64> {
        self.finished_at_ms
    }
    pub(crate) fn fail_before_start(&mut self, error: RuntimeErrorInfo, finished_at_ms: i64) {
        self.status = RunStatus::Failed;
        self.error = Some(error);
        self.finished_at_ms = Some(finished_at_ms);
    }

    fn settle(&mut self, settlement: RunSettlement, finished_at_ms: i64) {
        self.model_diagnostics = None;
        self.status = settlement.status;
        if let Some(reasoning) = settlement.reasoning {
            self.reasoning = reasoning;
        }
        if let Some(text) = settlement.text {
            self.text = text;
        }
        self.error = settlement.error;
        self.finished_at_ms = Some(finished_at_ms);
    }
}

/// 当前活动 Run 的执行控制句柄；Session 终态后立即清除。
pub(crate) struct ActiveRun {
    /// 工作会话交付声明沿用本轮冻结的文件根与读取能力。
    pub(crate) report_files: Option<Arc<dyn crate::ArtifactFiles>>,
    pub(crate) run_id: RunId,
    pub(crate) cancellation: CancellationToken,
    pub(crate) goal_signal_latch: Option<Arc<crate::goal::GoalRunSignalLatch>>,
}

/// 从已结算快照投影 Runtime 的唯一 RunFinished 事件。
pub(crate) fn finished_event(snapshot: RunSnapshot, awaiting_feedback: bool) -> RuntimeEvent {
    RuntimeEvent::RunFinished {
        finished_at_ms: snapshot.finished_at_ms,
        session_id: snapshot.session_id,
        run_id: snapshot.run_id,
        status: snapshot.status,
        awaiting_feedback,
        error: snapshot.error,
    }
}

/// 在当前 owner 的控制及可靠历史之外分配真实新 Run，不注册继承执行对象。
///
/// # Errors
/// 随机源不可用、身份无法构造或碰撞耗尽预算时失败。
pub(crate) fn allocate_run_id(
    state: &SessionState,
    history: &crate::StoredHistoryFacts,
) -> RuntimeResult<RunId> {
    let value = id::generate_unique("r", |id| {
        state.runs.keys().any(|key| key.as_str() == id)
            || history.runs.iter().any(|run| run.run_id.as_str() == id)
            || history
                .message_origins
                .iter()
                .any(|origin| origin.run_id.as_ref().is_some_and(|key| key.as_str() == id))
            || history
                .child_tasks
                .iter()
                .any(|child| child.parent_run_id.as_str() == id)
    })?;
    RunId::new(value).map_err(|_| RuntimeError::InternalStateUnavailable {
        component: "run id generator",
    })
}

/// Input 和命令共用身份空间；历史只用于避让，不安装为可消费队列。
///
/// # Errors
/// 随机源不可用、身份无法构造或碰撞耗尽预算时失败。
pub(crate) fn allocate_input_id(
    state: &SessionState,
    history: &crate::StoredHistoryFacts,
) -> RuntimeResult<InputId> {
    let value = id::generate_unique("i", |id| {
        state.inputs.keys().any(|key| key.as_str() == id)
            || state.commands.keys().any(|key| key.as_str() == id)
            || history
                .inputs
                .iter()
                .any(|input| input.input_id.as_str() == id)
            || history
                .commands
                .iter()
                .any(|command| command.input_id.as_str() == id)
            || history
                .runs
                .iter()
                .any(|run| run.input_id.as_ref().is_some_and(|key| key.as_str() == id))
            || history.message_origins.iter().any(|origin| {
                origin
                    .input_id
                    .as_ref()
                    .is_some_and(|key| key.as_str() == id)
            })
    })?;
    InputId::new(value).map_err(|_| RuntimeError::InternalStateUnavailable {
        component: "input id generator",
    })
}

/// 只在本 Runtime 生成的新消息尚未冻结引用前调用；不重命名 Provider 输出或已有历史。
/// 调用方持本 Session mutation，并在短 state 锁内核对排队身份；不执行 I/O 或修改历史。
///
/// # Errors
/// 需要重新分配但随机源不可用、身份不合法或预算内仍有碰撞时失败。
pub(crate) fn ensure_message_id_available(
    message_id: &mut MessageId,
    state: &SessionState,
    history: &crate::StoredHistoryFacts,
) -> RuntimeResult<()> {
    let occupied = |id: &str| {
        state
            .inputs
            .values()
            .any(|input| input.stored.user_message_id.as_str() == id)
            || state
                .commands
                .values()
                .any(|command| command.user_message_id.as_str() == id)
            || history
                .message_origins
                .iter()
                .any(|origin| origin.message_id.as_str() == id)
            || history
                .commands
                .iter()
                .any(|command| command.user_message_id.as_str() == id)
            || history
                .inputs
                .iter()
                .any(|input| input.user_message_id.as_str() == id)
            || history.runs.iter().any(|run| {
                run.last_message_id
                    .as_ref()
                    .is_some_and(|key| key.as_str() == id)
                    || run
                        .user_message_id
                        .as_ref()
                        .is_some_and(|key| key.as_str() == id)
            })
    };
    if occupied(message_id.as_str()) {
        *message_id = MessageId::new(id::generate_unique("m", occupied)?).map_err(|_| {
            RuntimeError::InternalStateUnavailable {
                component: "message id generator",
            }
        })?;
    }
    Ok(())
}

/// 将已校验文本和已冻结文件引用封装为新的规范 UserMessage。
pub(crate) fn create_user_message(
    text: String,
    files: Vec<FileReference>,
    variant: AgentVariant,
) -> RuntimeResult<UserMessage> {
    let message_id = allocate_message_id()?;
    let mut parts = vec![UserPart::Text(TextPart {
        id: allocate_part_id()?,
        text,
    })];
    if !files.is_empty() {
        parts.push(UserPart::FileReferences(FileReferencesPart {
            id: allocate_part_id()?,
            files,
        }));
    }
    let mut message = UserMessage {
        origin: Default::default(),
        transcript_visibility: Default::default(),
        id: message_id,
        parts,
    };
    // 变体上下文作为规范 Part 落盘；恢复和重试复用冻结正文，不能按当前模板重算。
    InternalBoundaryCoordinator::append(
        &mut message,
        InternalBoundaryRequest {
            source: InternalBoundarySource::AgentVariant,
            text: crate::agent_variant::injection_text(variant).to_owned(),
        },
    )?;
    Ok(message)
}

pub(crate) fn allocate_message_id() -> RuntimeResult<MessageId> {
    id::generate("m")
        .map_err(|_| RuntimeError::InternalStateUnavailable {
            component: "message id random source",
        })
        .and_then(|value| {
            MessageId::new(value).map_err(|_| RuntimeError::InternalStateUnavailable {
                component: "message id generator",
            })
        })
}

pub(crate) fn allocate_part_id() -> RuntimeResult<PartId> {
    id::generate("p")
        .map_err(|_| RuntimeError::InternalStateUnavailable {
            component: "part id random source",
        })
        .and_then(|value| {
            PartId::new(value).map_err(|_| RuntimeError::InternalStateUnavailable {
                component: "part id generator",
            })
        })
}

fn is_active_run(state: &SessionState, run_id: &RunId) -> bool {
    state
        .active_run
        .as_ref()
        .is_some_and(|active| &active.run_id == run_id)
}

/// Agent 与应用协议各自拥有中立枚举；Runtime 是唯一语义映射边界。
pub(crate) fn project_reasoning_source(
    source: agent_types::ReasoningSource,
) -> assistant_protocol::ReasoningSource {
    match source {
        agent_types::ReasoningSource::Raw => assistant_protocol::ReasoningSource::Raw,
        agent_types::ReasoningSource::Summary => assistant_protocol::ReasoningSource::Summary,
    }
}

/// 两层 PartId 都由类型保证非空，转换不会扩展或丢失规范片段身份。
pub(crate) fn project_reasoning_part(
    part: &agent_types::ReasoningPart,
) -> assistant_protocol::ReasoningPartSnapshot {
    assistant_protocol::ReasoningPartSnapshot {
        part_id: assistant_protocol::PartId::new(part.id.as_str())
            .expect("validated nonempty part id"),
        text: part.text.clone(),
        source: project_reasoning_source(part.source),
    }
}
