//! Runtime 已发生事实的实时观察事件。

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{
    ApprovalDecision, ApprovalId, ApprovalSnapshot, ChildTaskId, ChildTaskSnapshot,
    ChildTaskStatus, ConversationOwner, GoalId, GuardrailKind, GuardrailMode, ModelFailureKind,
    PartId, PermissionFileSummary, RunId, RunStatus, RuntimeErrorInfo, SessionCompactionSnapshot,
    SessionId, SessionSummary, TokenUsageSnapshot, ToolActivityStatus, ToolCallId,
    ToolOutputChannel, WorkspaceId,
};

/// 一次 Session 压缩的稳定结束投影。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SessionCompactionFinishedOutcome {
    Compacted {
        source_generation: u64,
        result_generation: u64,
    },
    NoOp,
    Cancelled,
    Failed {
        code: crate::RuntimeErrorCode,
    },
}

/// Runtime 单实例内严格递增的实时事件封装。
///
/// `sequence` 只用于把事件与 [`crate::ObservedSnapshot`] 的水位对齐，不跨 Runtime 重启持久化。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct RuntimeEventEnvelope {
    pub sequence: u64,
    pub emitted_at_ms: i64,
    pub event: RuntimeEvent,
}

/// 子任务事件的 payload；父子所有权固定放在外层 RuntimeEvent envelope。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ChildTaskEvent {
    Created {
        task: Box<ChildTaskSnapshot>,
    },
    Started {
        /// child 取得执行许可后已可靠保存的开始时间。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        started_at_ms: Option<i64>,
    },
    StepStarted {
        step: u32,
    },
    TextDelta {
        step: u32,
        part_id: PartId,
        delta: String,
    },
    ReasoningDelta {
        /// 缺失时按普通 reasoning 解释，不从 part ID 猜测。
        #[serde(default, skip_serializing_if = "crate::ReasoningSource::is_raw")]
        #[ts(as = "Option<crate::ReasoningSource>", optional)]
        source: crate::ReasoningSource,
        step: u32,
        part_id: PartId,
        delta: String,
    },
    UsageUpdated {
        step: u32,
        usage: TokenUsageSnapshot,
    },
    ToolProposed {
        step: u32,
        call_id: ToolCallId,
        tool_name: String,
        input: crate::ToolInputProjection,
    },
    ToolStarted {
        step: u32,
        call_id: ToolCallId,
    },
    ToolOutput {
        step: u32,
        call_id: ToolCallId,
        channel: ToolOutputChannel,
        chunk: String,
    },
    ToolCompleted {
        step: u32,
        call_id: ToolCallId,
        status: ToolActivityStatus,
    },
    Finished {
        /// 来自已可靠结算 child 的终结时间。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        finished_at_ms: Option<i64>,
        status: ChildTaskStatus,
        error: Option<RuntimeErrorInfo>,
    },
}

/// Runtime 向在线客户端发布的产品层观察事件。
///
/// 事件允许因背压或断线丢失，客户端必须用 Session/Run 快照重新对齐。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RuntimeEvent {
    BackgroundRunChanged {
        session_id: SessionId,
        background_id: String,
    },
    BackgroundRunEnded {
        session_id: SessionId,
        run_id: RunId,
        result: crate::StopBackgroundRunResult,
    },
    MessageCardsChanged {
        owner: ConversationOwner,
    },
    /// Agent 请求在客户端工作区自动打开或定位已声明的插件/MCP 应用工作台。
    UiAppOpenRequested {
        session_id: SessionId,
        target: crate::UiAppTarget,
        #[ts(type = "Record<string, unknown>")]
        arguments: std::collections::BTreeMap<String, serde_json::Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        instance_key: Option<String>,
    },
    /// Agent 按需请求客户端采集指定工作台页面的只读语义快照（可选附带区域视觉截图）。
    UiAppInspectRequested {
        request_id: String,
        session_id: SessionId,
        tab_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        include_screenshot: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        focus_tab: Option<bool>,
    },
    /// Agent 按需请求客户端在指定工作台页面执行语义动作或受控 Ref-ID 界面操控。
    UiAppActRequested {
        request_id: String,
        session_id: SessionId,
        tab_id: String,
        expected_generation: u32,
        action: crate::UiAppActPayload,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        focus_tab: Option<bool>,
    },
    /// 已保存且可以查询的一组反馈问题。
    FeedbackPublished {
        request: crate::FeedbackRequestSnapshot,
    },
    /// 回答、取消或失效后的权威请求。
    FeedbackChanged {
        request: crate::FeedbackRequestSnapshot,
    },
    /// Runtime 已开始受控关闭。
    RuntimeShuttingDown,
    /// 应用配置投影已经变化；客户端应重新获取 ApplicationSnapshot。
    ConfigChanged,
    /// MCP 活动目录已发布；客户端应刷新服务选择与应用能力。
    McpRegistryChanged,
    /// 插件操作相位或合并后的进度发生变化；终态仍以查询收据为准。
    PluginOperationChanged {
        key: crate::IdempotencyKey,
    },
    /// 插件包生效引用或归属变化；客户端重新获取插件列表。
    PluginCatalogChanged,
    CustomAgentCatalogChanged,
    /// 全局 Skill 名称状态已经变化；设置页应重新读取当前管理投影。
    SkillSettingsChanged {
        name: String,
        enabled: bool,
    },
    /// 侧栏顺序已提交；客户端重取列表，不携带实体或排序值。
    SidebarOrderChanged,
    /// Workspace Registry 已经变化；客户端应重新获取 ApplicationSnapshot。
    WorkspaceChanged {
        workspace_id: WorkspaceId,
    },
    /// Session 的稳定产品投影已经变化；事件本身不替代组合快照。
    SessionChanged {
        session_id: SessionId,
    },
    /// 自动或手动 parent compaction 已进入模型调用阶段。
    SessionCompactionStarted {
        session_id: SessionId,
        compaction: SessionCompactionSnapshot,
    },
    /// 对应压缩已清除易失 active 状态。
    SessionCompactionFinished {
        session_id: SessionId,
        compaction_id: String,
        outcome: SessionCompactionFinishedOutcome,
    },
    /// 自动或手动标题旁路已经冻结最新 Conversation 并进入模型调用。
    SessionTitleGenerationStarted {
        session_id: SessionId,
        generation: crate::SessionTitleGenerationSnapshot,
    },
    /// 标题旁路已经清除进程内 active 状态。
    SessionTitleGenerationFinished {
        session_id: SessionId,
        trigger: crate::SessionTitleGenerationTriggerSnapshot,
        outcome: SessionTitleGenerationFinishedOutcome,
        /// 失败时由 Runtime 分类并脱敏的诊断；旧事件或成功/取消终态为空。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<RuntimeErrorInfo>,
    },
    /// Session 输入队列已经变化；revision 用于拒绝基于旧顺序的 mutation。
    QueueChanged {
        session_id: SessionId,
        revision: u64,
    },
    /// WorkPlan 已改变；正文由 SessionView 重新获取，不进入 SSE。
    WorkPlanChanged {
        session_id: SessionId,
        revision: u64,
    },
    /// Goal 控制状态或预算已改变；完整投影由 SessionView 重新获取。
    GoalChanged {
        session_id: SessionId,
        goal_id: GoalId,
        generation: u64,
    },
    /// 规范 Conversation 已经可靠提交；客户端应按 owner/generation 失效历史页。
    ConversationCommitted {
        owner: ConversationOwner,
        generation: u64,
    },
    /// 一个模型 step 的规范消息已可靠提交；可与 ConversationCommitted 一起失效历史页。
    StepCommitted {
        owner: ConversationOwner,
        step: u32,
        generation: u64,
    },
    /// 权限 Registry 已经完成原子替换。
    PermissionChanged,
    /// 后台预授权记录发生变化。
    PermissionGrantsChanged,
    AssistantChatChanged {
        assistant_id: crate::AssistantId,
        sequence: i64,
        /// 联系人私聊的变化带联系人；客户端只把缺省的计入主人私聊、未读与通知。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        contact_id: Option<crate::AssistantContactId>,
        /// 为 true 时表示该条消息仅作静默留档，不点亮通知中心、不唤醒 Moki 且不弹系统通知。
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(as = "Option<bool>", optional)]
        silent: bool,
    },
    /// Agent（via `notify_user`）或受控插件桥主动发布/撤回的跨模式通知事件。
    AgentNotification {
        action: crate::AgentNotificationAction,
        mode: crate::AgentNotificationMode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        session_id: Option<SessionId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        assistant_id: Option<crate::AssistantId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        summary: Option<String>,
        level: crate::AgentNotificationLevel,
        dedup_key: String,
    },
    AssistantTyping {
        assistant_id: crate::AssistantId,
        typing: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        contact_id: Option<crate::AssistantContactId>,
    },
    /// 助理的联系人列表变化（新联系人或最近来信时间），客户端重读联系人列表。
    AssistantContactsChanged {
        assistant_id: crate::AssistantId,
    },
    /// 助理的待确认委托／交付列表变化，客户端重读待确认列表，Host 渠道服务据此向主人发提醒。
    AssistantConfirmationsChanged {
        assistant_id: crate::AssistantId,
    },
    /// 分身提交或主人处理了助理记忆变更申请，客户端重读申请列表。
    AssistantMemoryRequestsChanged {
        assistant_id: crate::AssistantId,
    },
    /// 订阅的定义、状态、最近事件时间或待送达数量变化，客户端重读订阅列表。
    SubscriptionsChanged {
        assistant_id: crate::AssistantId,
    },
    /// 删除标记已可靠保存，客户端立即移除该助理。
    AssistantDeleted {
        assistant_id: crate::AssistantId,
    },
    /// 内置群的列表、名称或成员变化，客户端重读群列表。
    AssistantGroupsChanged,
    AssistantGroupChatChanged {
        group_id: crate::AssistantGroupId,
        sequence: i64,
    },
    /// 助理资料变更，客户端按助理 ID 重读。
    AssistantChanged {
        assistant_id: crate::AssistantId,
    },
    /// 助理的外部渠道连接、主人绑定或 Host 连接状态变化，客户端按助理 ID 重读连接列表。
    AssistantChannelsChanged {
        assistant_id: crate::AssistantId,
    },
    /// 一个 Session 已完整创建。
    SessionCreated {
        /// 新 Session 的稳定摘要。
        session: SessionSummary,
    },
    /// 一个 Session 已从 Runtime 权威状态和私有存储中移除。
    SessionDeleted {
        session_id: SessionId,
    },
    /// Session 当前 Agent 变体发生变化。
    SessionVariantChanged {
        session: SessionSummary,
    },
    /// Session 当前审批模式发生变化。
    SessionApprovalModeChanged {
        session: SessionSummary,
    },
    /// 一个 Session cohort 的权限快照已被原子替换。
    PermissionReloaded {
        session_id: SessionId,
        files: Vec<PermissionFileSummary>,
    },
    ApprovalRequested {
        approval: Box<ApprovalSnapshot>,
    },
    ApprovalResolved {
        session_id: SessionId,
        run_id: RunId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        child_task_id: Option<ChildTaskId>,
        approval_id: ApprovalId,
        decision: ApprovalDecision,
    },
    ApprovalCancelled {
        session_id: SessionId,
        run_id: RunId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        child_task_id: Option<ChildTaskId>,
        approval_id: ApprovalId,
    },
    ChildTaskEvent {
        session_id: SessionId,
        parent_run_id: RunId,
        child_task_id: ChildTaskId,
        event: ChildTaskEvent,
    },
    /// 一个 Run 已被 Runtime 原子登记。
    RunAccepted {
        /// 来自已接受 Run 的可靠时间，不是事件发送时间。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        created_at_ms: Option<i64>,
        /// Run 所属 Session。
        session_id: SessionId,
        /// 已接受的 Run。
        run_id: RunId,
    },
    /// 一个 Run 的 AgentExecution 已开始。
    RunStarted {
        /// 当前 attempt 已可靠保存的领取时间，不是事件发送时间。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        started_at_ms: Option<i64>,
        /// Run 所属 Session。
        session_id: SessionId,
        /// 已开始的 Run。
        run_id: RunId,
    },
    /// Runtime 已接受 Run 取消请求。
    RunCancelling {
        /// Run 所属 Session。
        session_id: SessionId,
        /// 正在取消的 Run。
        run_id: RunId,
    },
    /// 当前 Run 开始一个新的模型 Turn；仅表达增量分组边界，不要求 UI 显示 step 文本。
    StepStarted {
        session_id: SessionId,
        run_id: RunId,
        step: u32,
    },
    /// 一次真实模型请求 attempt 即将开始。
    ModelAttemptStarted {
        session_id: SessionId,
        run_id: RunId,
        /// 当前逻辑模型调用内从 1 开始的 attempt。
        attempt: u32,
    },
    /// 一次模型请求 attempt 在建立事件流前失败。
    ModelAttemptFailed {
        session_id: SessionId,
        run_id: RunId,
        attempt: u32,
        kind: ModelFailureKind,
        /// 当前冻结策略是否已经安排后续 attempt。
        will_retry: bool,
    },
    /// 模型服务已经确定下一 attempt 及等待时间。
    ModelRetryScheduled {
        session_id: SessionId,
        run_id: RunId,
        next_attempt: u32,
        delay_ms: u64,
    },
    /// 当前 attempt 已经取得 Provider 事件流；透明重试边界到此结束。
    ModelStreamEstablished {
        session_id: SessionId,
        run_id: RunId,
        attempt: u32,
    },
    /// Run 产生正文文本增量。
    TextDelta {
        /// Run 所属 Session。
        session_id: SessionId,
        /// 产生增量的 Run。
        run_id: RunId,
        /// 所属 Run 的模型 Turn 序号。
        step: u32,
        /// 文本片段的不透明标识。
        part_id: PartId,
        /// 本次增量内容。
        delta: String,
    },
    /// Run 产生 reasoning 文本增量。
    ReasoningDelta {
        /// 缺失时按普通 reasoning 解释，不从 part ID 猜测。
        #[serde(default, skip_serializing_if = "crate::ReasoningSource::is_raw")]
        #[ts(as = "Option<crate::ReasoningSource>", optional)]
        source: crate::ReasoningSource,
        /// Run 所属 Session。
        session_id: SessionId,
        /// 产生增量的 Run。
        run_id: RunId,
        /// 所属 Run 的模型 Turn 序号。
        step: u32,
        /// reasoning 片段的不透明标识。
        part_id: PartId,
        /// 本次增量内容。
        delta: String,
    },
    /// 一个完整模型请求最终确认了 token 用量。
    UsageUpdated {
        /// Run 所属 Session。
        session_id: SessionId,
        /// 模型请求所属 Run。
        run_id: RunId,
        /// 当前 Run 中的模型请求序号，从 1 开始。
        step: u32,
        /// 本次模型请求的最终 Provider 用量。
        usage: TokenUsageSnapshot,
    },
    /// 模型提出一个工具调用。
    ToolProposed {
        /// Run 所属 Session。
        session_id: SessionId,
        /// 工具调用所属 Run。
        run_id: RunId,
        /// 所属 Run 的模型 Turn 序号。
        step: u32,
        /// 工具调用的不透明标识。
        call_id: ToolCallId,
        /// 模型可见工具名。
        tool_name: String,
        /// 经过 Runtime 脱敏、限流和结构化的输入。
        input: crate::ToolInputProjection,
    },
    /// 工具调用已通过授权并开始执行。
    ToolStarted {
        /// Run 所属 Session。
        session_id: SessionId,
        /// 工具调用所属 Run。
        run_id: RunId,
        /// 所属 Run 的模型 Turn 序号。
        step: u32,
        /// 工具调用的不透明标识。
        call_id: ToolCallId,
    },
    /// 工具调用产生流式输出。
    ToolOutput {
        /// Run 所属 Session。
        session_id: SessionId,
        /// 工具调用所属 Run。
        run_id: RunId,
        /// 所属 Run 的模型 Turn 序号。
        step: u32,
        /// 工具调用的不透明标识。
        call_id: ToolCallId,
        /// 输出通道。
        channel: ToolOutputChannel,
        /// 本次输出片段。
        chunk: String,
    },
    /// 工具调用已经完成。
    ToolCompleted {
        /// Run 所属 Session。
        session_id: SessionId,
        /// 工具调用所属 Run。
        run_id: RunId,
        /// 所属 Run 的模型 Turn 序号。
        step: u32,
        /// 工具调用的不透明标识。
        call_id: ToolCallId,
        /// 完成后的工具活动状态。
        status: ToolActivityStatus,
    },
    /// 一个 Runtime 配置的 Guardrail 首次达到当前连续序列阈值。
    GuardrailTriggered {
        session_id: SessionId,
        run_id: RunId,
        step: u32,
        call_id: ToolCallId,
        kind: GuardrailKind,
        mode: GuardrailMode,
        threshold: u32,
        observed: u32,
    },
    /// Run 已由 completion 唯一结算为终态。
    RunFinished {
        /// 来自已可靠结算 Run 的终结时间。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        finished_at_ms: Option<i64>,
        /// Run 所属 Session。
        session_id: SessionId,
        /// 已结算的 Run。
        run_id: RunId,
        /// 不可再次改变的 Run 终态。
        status: RunStatus,
        /// Run 失败时的脱敏错误。
        error: Option<RuntimeErrorInfo>,
        /// 正常结束本轮但仍等待 ask_user 轮后反馈；客户端不得重复发送完成通知。
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(as = "Option<bool>", optional)]
        awaiting_feedback: bool,
    },
}

/// 一次标题旁路调用的观察终态；失败不会覆盖当前标题。
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(rename_all = "snake_case")]
pub enum SessionTitleGenerationFinishedOutcome {
    Succeeded,
    Failed,
    Cancelled,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn legacy_started_event_readers_accept_optional_reliable_times() {
        #[derive(Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum LegacyChildEvent {
            Started,
        }
        #[derive(Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum LegacyRunEvent {
            RunStarted {
                session_id: SessionId,
                run_id: RunId,
            },
        }
        let child = serde_json::to_value(ChildTaskEvent::Started {
            started_at_ms: Some(123),
        })
        .unwrap();
        assert!(matches!(
            serde_json::from_value::<LegacyChildEvent>(child).unwrap(),
            LegacyChildEvent::Started
        ));
        let run = serde_json::to_value(RuntimeEvent::RunStarted {
            session_id: session_id(),
            run_id: run_id(),
            started_at_ms: Some(456),
        })
        .unwrap();
        let LegacyRunEvent::RunStarted {
            session_id: owner,
            run_id: id,
        } = serde_json::from_value::<LegacyRunEvent>(run).unwrap();
        assert_eq!(owner, session_id());
        assert_eq!(id, run_id());
    }

    #[test]
    fn event_envelope_has_a_stable_watermark_shape() {
        let envelope = RuntimeEventEnvelope {
            sequence: 42,
            emitted_at_ms: 1_700_000_000_000,
            event: RuntimeEvent::RuntimeShuttingDown,
        };
        let value = serde_json::to_value(&envelope).expect("serialize envelope");
        assert_eq!(value["sequence"], 42);
        assert_eq!(value["emitted_at_ms"], 1_700_000_000_000_i64);
        assert_eq!(value["event"]["type"], "runtime_shutting_down");
        assert_eq!(
            serde_json::from_value::<RuntimeEventEnvelope>(value).expect("deserialize envelope"),
            envelope
        );
    }

    #[test]
    fn title_finished_event_defaults_the_additive_error_field() {
        let value = json!({
            "type": "session_title_generation_finished",
            "session_id": "session-1",
            "trigger": "manual",
            "outcome": "failed"
        });
        assert!(matches!(
            serde_json::from_value::<RuntimeEvent>(value).expect("legacy title event"),
            RuntimeEvent::SessionTitleGenerationFinished { error: None, .. }
        ));
    }

    fn session_id() -> SessionId {
        SessionId::new("session-1").expect("session id")
    }

    fn run_id() -> RunId {
        RunId::new("run-1").expect("run id")
    }

    fn session_fixture() -> SessionSummary {
        SessionSummary {
            custom_agent: None,
            session_id: session_id(),
            title: "Session 1".to_owned(),
            model_selection: Some(crate::ModelSelection {
                source: crate::ModelSelectionSource::Local,
                provider_instance_id: crate::ProviderInstanceId::new("provider-1")
                    .expect("provider"),
                model_id: "vendor/model-1".to_owned(),
            }),
            reasoning_effort: None,
            lifecycle: crate::SessionLifecycle::Active,
            role: crate::SessionRoleSnapshot::Standard,
            proxy: None,
            pc_output_hosting: None,
            active_compaction: None,
            current_variant: crate::AgentVariant::Build,
            approval_mode: crate::ApprovalMode::Ask,
            workspace_id: None,
            active_run_id: None,
            message_count: 0,
            queued_input_count: 0,
            resume_required: false,
            created_at_ms: None,
            updated_at_ms: None,
            archived_at_ms: None,
            is_pinned: false,
            title_origin: Default::default(),
            pending_approval_count: 0,
            active_child_count: 0,
            active_run_status: None,
        }
    }

    fn approval_fixture() -> ApprovalSnapshot {
        ApprovalSnapshot {
            approval_id: ApprovalId::new("approval-1").expect("approval id"),
            session_id: session_id(),
            run_id: run_id(),
            child_task_id: None,
            call_id: ToolCallId::new("call-1").expect("call id"),
            variant: crate::AgentVariant::Build,
            approval_mode: crate::ApprovalMode::Ask,
            subject: crate::ToolApprovalSubject::General {
                tool_name: "echo_text".to_owned(),
            },
            input: crate::ToolInputProjection {
                value: crate::ToolInputSnapshot::General {
                    summary: "{}".to_owned(),
                },
                redacted: false,
                truncated: false,
            },
            available_decisions: vec![ApprovalDecision::AllowOnce, ApprovalDecision::Deny],
            exact_rule_preview: crate::ToolApprovalSubject::General {
                tool_name: "echo_text".to_owned(),
            },
            status: crate::ApprovalStatus::Pending,
            created_at_ms: 1,
        }
    }

    #[test]
    fn text_delta_has_explicit_type_and_run_ownership() {
        let event = RuntimeEvent::TextDelta {
            session_id: session_id(),
            run_id: run_id(),
            step: 1,
            part_id: PartId::new("part-1").expect("part id"),
            delta: "hello".to_owned(),
        };
        let value = serde_json::to_value(&event).expect("serialize event");

        assert_eq!(
            value,
            json!({
                "type": "text_delta",
                "session_id": "session-1",
                "run_id": "run-1",
                "step": 1,
                "part_id": "part-1",
                "delta": "hello"
            })
        );
        assert_eq!(
            serde_json::from_value::<RuntimeEvent>(value).expect("deserialize event"),
            event
        );
    }

    #[test]
    fn run_finished_round_trips_as_a_single_terminal_fact() {
        let event = RuntimeEvent::RunFinished {
            finished_at_ms: None,
            session_id: session_id(),
            run_id: run_id(),
            status: RunStatus::Cancelled,
            awaiting_feedback: false,
            error: None,
        };
        let json = serde_json::to_string(&event).expect("serialize event");

        assert_eq!(
            serde_json::from_str::<RuntimeEvent>(&json).expect("deserialize event"),
            event
        );
    }

    #[test]
    fn every_event_variant_has_a_stable_tag_and_round_trips() {
        let events = vec![
            (RuntimeEvent::RuntimeShuttingDown, "runtime_shutting_down"),
            (
                RuntimeEvent::SessionChanged {
                    session_id: session_id(),
                },
                "session_changed",
            ),
            (
                RuntimeEvent::SessionCompactionStarted {
                    session_id: session_id(),
                    compaction: SessionCompactionSnapshot {
                        compaction_id: "compact-1".to_owned(),
                        trigger: crate::SessionCompactionTriggerSnapshot::Manual,
                        source_generation: 2,
                        started_at_ms: 100,
                        cancellable: true,
                    },
                },
                "session_compaction_started",
            ),
            (
                RuntimeEvent::SessionCompactionFinished {
                    session_id: session_id(),
                    compaction_id: "compact-1".to_owned(),
                    outcome: SessionCompactionFinishedOutcome::Compacted {
                        source_generation: 2,
                        result_generation: 3,
                    },
                },
                "session_compaction_finished",
            ),
            (
                RuntimeEvent::SessionCreated {
                    session: session_fixture(),
                },
                "session_created",
            ),
            (
                RuntimeEvent::SessionDeleted {
                    session_id: session_id(),
                },
                "session_deleted",
            ),
            (
                RuntimeEvent::WorkPlanChanged {
                    session_id: session_id(),
                    revision: 3,
                },
                "work_plan_changed",
            ),
            (
                RuntimeEvent::GoalChanged {
                    session_id: session_id(),
                    goal_id: GoalId::new("goal-1").expect("goal id"),
                    generation: 2,
                },
                "goal_changed",
            ),
            (
                RuntimeEvent::SessionVariantChanged {
                    session: SessionSummary {
                        current_variant: crate::AgentVariant::Plan,
                        ..session_fixture()
                    },
                },
                "session_variant_changed",
            ),
            (
                RuntimeEvent::SessionApprovalModeChanged {
                    session: SessionSummary {
                        approval_mode: crate::ApprovalMode::Auto,
                        ..session_fixture()
                    },
                },
                "session_approval_mode_changed",
            ),
            (
                RuntimeEvent::PermissionReloaded {
                    session_id: session_id(),
                    files: vec![crate::PermissionFileSummary {
                        scope: crate::PermissionScope::Global,
                        status: crate::PermissionFileStatus::Ready,
                    }],
                },
                "permission_reloaded",
            ),
            (
                RuntimeEvent::PermissionGrantsChanged,
                "permission_grants_changed",
            ),
            (
                RuntimeEvent::ApprovalRequested {
                    approval: Box::new(approval_fixture()),
                },
                "approval_requested",
            ),
            (
                RuntimeEvent::ApprovalResolved {
                    session_id: session_id(),
                    run_id: run_id(),
                    child_task_id: None,
                    approval_id: ApprovalId::new("approval-1").expect("approval id"),
                    decision: ApprovalDecision::AllowSession,
                },
                "approval_resolved",
            ),
            (
                RuntimeEvent::ApprovalCancelled {
                    session_id: session_id(),
                    run_id: run_id(),
                    child_task_id: None,
                    approval_id: ApprovalId::new("approval-1").expect("approval id"),
                },
                "approval_cancelled",
            ),
            (
                RuntimeEvent::ChildTaskEvent {
                    session_id: session_id(),
                    parent_run_id: run_id(),
                    child_task_id: ChildTaskId::new("child-1").expect("child id"),
                    event: ChildTaskEvent::Started {
                        started_at_ms: None,
                    },
                },
                "child_task_event",
            ),
            (
                RuntimeEvent::RunAccepted {
                    created_at_ms: None,
                    session_id: session_id(),
                    run_id: run_id(),
                },
                "run_accepted",
            ),
            (
                RuntimeEvent::RunStarted {
                    started_at_ms: None,
                    session_id: session_id(),
                    run_id: run_id(),
                },
                "run_started",
            ),
            (
                RuntimeEvent::RunCancelling {
                    session_id: session_id(),
                    run_id: run_id(),
                },
                "run_cancelling",
            ),
            (
                RuntimeEvent::StepStarted {
                    session_id: session_id(),
                    run_id: run_id(),
                    step: 1,
                },
                "step_started",
            ),
            (
                RuntimeEvent::ModelAttemptStarted {
                    session_id: session_id(),
                    run_id: run_id(),
                    attempt: 1,
                },
                "model_attempt_started",
            ),
            (
                RuntimeEvent::ModelAttemptFailed {
                    session_id: session_id(),
                    run_id: run_id(),
                    attempt: 1,
                    kind: ModelFailureKind::ServiceUnavailable,
                    will_retry: true,
                },
                "model_attempt_failed",
            ),
            (
                RuntimeEvent::ModelRetryScheduled {
                    session_id: session_id(),
                    run_id: run_id(),
                    next_attempt: 2,
                    delay_ms: 500,
                },
                "model_retry_scheduled",
            ),
            (
                RuntimeEvent::ModelStreamEstablished {
                    session_id: session_id(),
                    run_id: run_id(),
                    attempt: 2,
                },
                "model_stream_established",
            ),
            (
                RuntimeEvent::TextDelta {
                    session_id: session_id(),
                    run_id: run_id(),
                    step: 1,
                    part_id: PartId::new("part-1").expect("part id"),
                    delta: "text".to_owned(),
                },
                "text_delta",
            ),
            (
                RuntimeEvent::ReasoningDelta {
                    source: Default::default(),
                    session_id: session_id(),
                    run_id: run_id(),
                    step: 1,
                    part_id: PartId::new("part-2").expect("part id"),
                    delta: "reasoning".to_owned(),
                },
                "reasoning_delta",
            ),
            (
                RuntimeEvent::UsageUpdated {
                    session_id: session_id(),
                    run_id: run_id(),
                    step: 1,
                    usage: TokenUsageSnapshot {
                        input_tokens: 120,
                        output_tokens: 30,
                        total_tokens: 150,
                        cached_input_tokens: Some(80),
                    },
                },
                "usage_updated",
            ),
            (
                RuntimeEvent::ToolProposed {
                    session_id: session_id(),
                    run_id: run_id(),
                    step: 1,
                    call_id: ToolCallId::new("call-1").expect("call id"),
                    tool_name: "echo_text".to_owned(),
                    input: crate::ToolInputProjection {
                        value: crate::ToolInputSnapshot::General {
                            summary: "{}".to_owned(),
                        },
                        redacted: false,
                        truncated: false,
                    },
                },
                "tool_proposed",
            ),
            (
                RuntimeEvent::ToolStarted {
                    session_id: session_id(),
                    run_id: run_id(),
                    step: 1,
                    call_id: ToolCallId::new("call-1").expect("call id"),
                },
                "tool_started",
            ),
            (
                RuntimeEvent::ToolOutput {
                    session_id: session_id(),
                    run_id: run_id(),
                    step: 1,
                    call_id: ToolCallId::new("call-1").expect("call id"),
                    channel: ToolOutputChannel::Stdout,
                    chunk: "hello".to_owned(),
                },
                "tool_output",
            ),
            (
                RuntimeEvent::ToolCompleted {
                    session_id: session_id(),
                    run_id: run_id(),
                    step: 1,
                    call_id: ToolCallId::new("call-1").expect("call id"),
                    status: ToolActivityStatus::Completed,
                },
                "tool_completed",
            ),
            (
                RuntimeEvent::GuardrailTriggered {
                    session_id: session_id(),
                    run_id: run_id(),
                    step: 1,
                    call_id: ToolCallId::new("call-1").expect("call id"),
                    kind: GuardrailKind::RepeatedInvocation,
                    mode: GuardrailMode::Enforce,
                    threshold: 4,
                    observed: 4,
                },
                "guardrail_triggered",
            ),
            (
                RuntimeEvent::RunFinished {
                    finished_at_ms: None,
                    session_id: session_id(),
                    run_id: run_id(),
                    status: RunStatus::Completed,
                    awaiting_feedback: false,
                    error: None,
                },
                "run_finished",
            ),
        ];

        for (event, tag) in events {
            let value = serde_json::to_value(&event).expect("serialize event");
            assert_eq!(value["type"], tag);
            assert_eq!(
                serde_json::from_value::<RuntimeEvent>(value).expect("deserialize event"),
                event
            );
        }
    }
}
