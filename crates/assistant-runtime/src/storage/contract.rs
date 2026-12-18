use agent_types::ConversationSnapshot;
use assistant_protocol::{ChildTaskId, IdempotencyKey, InputId, SessionId};

use crate::{
    DeviceAssignment, DeviceNameChange, DeviceRevocation, DeviceRevocationResult,
    MemoryContextSnapshot, NewPairedDevice, PairedDevice, PcOutputHostingChange, PersonaMutation,
    PersonaSnapshot, PinnedMemoryMutation, PinnedMemoryMutationResult, SkillNameState,
    SkillNameStateChange, StoredSkillActivation,
};

use super::{
    AcceptedInput, AcceptedStoredSessionCommand, ApprovalModeChange, ArchiveChange, ChildTaskStart,
    ChildToolExecutionStart, CompletedChildToolExchange, CompletedToolExchange, ContextReplacement,
    ContextReplacementResult, ConversationMessageLocationRequest, ConversationNavigationRequest,
    ConversationRawWindowRequest, ConversationRewrite, ConversationSearchPage,
    ConversationSearchRequest, ConversationWindowRequest, GoalClear, GoalHeldInputResume,
    GoalHeldInputResumeResult, GoalStop, GoalStopResult, MessageFeedbackChange, ModelChange,
    NewAttachmentUpload, NewStoredChildTask, NewStoredInput, NewStoredRunAttempt, NewStoredSession,
    NewStoredSessionCommand, NewStoredSessionMaterialization, NewWorkspaceRegistration,
    PendingChildToolExchange, PendingToolExchange, PluginOperationUpdate, PluginSettingsChange,
    QueuePriorityChange, ReasoningEffortChange, RewriteResult, SessionCommandCommit,
    SessionDeletion, SessionFork, SessionHistoryClear, SessionHistoryClearResult,
    SessionHistoryCompactionFinish, SessionHistoryCompactionPreparation,
    SessionHistoryCompactionPreparationResult, SessionPinnedChange, SessionProxyChange,
    SessionTitleChange, SessionTitleGenerationCommit, SessionTitleGenerationCommitResult,
    StoreFuture, StoredAttachment, StoredChildTask, StoredChildTaskSettlement,
    StoredConversationMessageLocation, StoredConversationNavigation, StoredConversationRawWindow,
    StoredConversationWindow, StoredGoal, StoredInput, StoredMcpSelection, StoredMessageFeedback,
    StoredPlugin, StoredPluginOperation, StoredRun, StoredRunContinuation,
    StoredRunContinuationResult, StoredRunSettlement, StoredRunSettlementResult, StoredSession,
    StoredSessionFork, StoredSessionMaterialization, StoredSessionUsage,
    StoredTerminalRunInputReconciliation, StoredWorkPlan, StoredWorkspace, ToolExecutionStart,
    UserMessageCommit, VariantChange, WorkPlanClear, WorkPlanMutation, WorkPlanMutationResult,
    WorkspaceRemoval, WorkspaceRestoration, WorkspaceUpdate,
};

/// Runtime 启动时一次性取得的结构化恢复结果。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RecoveredRuntime {
    pub devices: Vec<PairedDevice>,
    pub workspaces: Vec<StoredWorkspace>,
    pub attachments: Vec<StoredAttachment>,
    pub sessions: Vec<StoredSession>,
    pub inputs: Vec<StoredInput>,
    pub session_commands: Vec<super::StoredSessionCommand>,
    pub mcp_input_selections: Vec<StoredMcpSelection>,
    pub runs: Vec<StoredRun>,
    /// 文件中的本会话只读轮次，仅用于核对恢复引用；不得装配成执行记录。
    pub run_history: Vec<(SessionId, super::StoredRunHistory)>,
    pub child_tasks: Vec<StoredChildTask>,
    /// 文件 child 只用于阅读／引用校验，不进入任务 Registry 或恢复执行。
    pub child_history: Vec<(SessionId, super::StoredChildTaskHistory)>,
    pub work_plans: Vec<StoredWorkPlan>,
    pub goals: Vec<StoredGoal>,
    pub skill_activations: Vec<StoredSkillActivation>,
}

/// 有界的会话摘要查询，不读取冻结提示词、输入、Run 或正文。
#[derive(Clone, Debug, Default)]
pub struct SessionSummaryQuery {
    /// 内部工作会话按助理与联系人隔离。客户端查询固定为空。
    pub assistant_id: Option<assistant_protocol::AssistantId>,
    pub contact_id: Option<assistant_protocol::AssistantContactId>,
    pub group: Option<assistant_protocol::SessionGroup>,
    pub pinned_only: bool,
    pub filter: assistant_protocol::SessionListFilter,
    pub session_id: Option<SessionId>,
    pub role: Option<assistant_protocol::SessionRoleSnapshot>,
    pub query: Option<String>,
    pub offset: u32,
    pub limit: u32,
}

/// 侧栏项目列表和每个会话分组的默认页大小。
pub const SIDEBAR_PAGE_SIZE: u32 = 10;

/// 侧栏只读组合由一次存储调用返回，防止分组间穿插写操作。
#[derive(Clone, Debug)]
pub struct WorkspacePage {
    pub workspaces: Vec<super::StoredWorkspace>,
    pub has_more: bool,
}

#[derive(Clone, Debug)]
pub struct SidebarSnapshot {
    pub workspaces: WorkspacePage,
    pub session_groups: Vec<assistant_protocol::SessionGroupSnapshot>,
    pub pinned_sessions: Vec<assistant_protocol::SessionSummary>,
}

/// 单会话装配及其跨会话身份引用；引用只有角色与生命周期，不带历史正文。
#[derive(Clone, Debug, Default)]
pub struct LoadedSession {
    /// 首次执行恢复得到的有效窗口；由 Runtime 接管，Store 不缓存正文。
    pub execution_window: Option<crate::ExecutionWindow>,
    pub state: RecoveredRuntime,
    pub identities: Vec<(SessionId, crate::SessionRole, crate::StoredSessionLifecycle)>,
}

/// Assistant Runtime 使用的持久化能力端口。
///
/// 该端口以业务原子操作表达 Runtime 对持久化的需求，禁止退化为通用 SQL 或键值接口。
pub trait RuntimeStore: Send + Sync {
    fn next_schedule_maintenance(
        &self,
        after: Option<String>,
    ) -> StoreFuture<'_, Option<(String, crate::ScheduleMaintenance)>>;
    fn mark_schedule_deleting(&self, id: assistant_protocol::ScheduleId) -> StoreFuture<'_, bool>;
    /// 删除升级前的旧主控会话：解除代理关系、移除投递回执与输出托管，再删除会话行与目录。
    /// 目标不存在或不是旧主控时返回 false。可重复执行。
    fn retire_legacy_controller(&self, id: SessionId) -> StoreFuture<'_, bool>;
    /// 执行冻结的汇报目标已失效且尚未投递：把该执行的目标改为不汇报并标记失效，
    /// 使结果收尾不再等待投递。已有投递回执或仍在运行的执行不改写。
    fn drop_schedule_report_target(
        &self,
        id: assistant_protocol::ScheduleExecutionId,
    ) -> StoreFuture<'_, ()>;
    /// 把仍指向 `target` 的计划改为不汇报并标记失效，返回改写的计划数。
    /// 只改计划定义，已冻结的执行快照与已入队的结果不受影响。
    fn invalidate_schedule_targets(
        &self,
        target: assistant_protocol::ScheduleReportTarget,
    ) -> StoreFuture<'_, u32>;
    fn archive_schedule_result(
        &self,
        id: assistant_protocol::ScheduleExecutionId,
    ) -> StoreFuture<'_, ()>;
    fn commit_schedule_report(
        &self,
        commit: crate::ScheduleReportCommit,
    ) -> StoreFuture<'_, Option<crate::AcceptedInput>>;
    fn finish_schedule_result(
        &self,
        id: assistant_protocol::ScheduleExecutionId,
    ) -> StoreFuture<'_, ()>;
    fn resolve_schedule_file(
        &self,
        id: assistant_protocol::ScheduleExecutionId,
        file_id: String,
    ) -> StoreFuture<'_, Option<crate::ResolvedScheduleFile>>;
    fn next_schedule_due(&self) -> StoreFuture<'_, Option<crate::StoredSchedule>>;
    fn admit_schedule(
        &self,
        command: crate::ScheduleAdmission,
    ) -> StoreFuture<'_, crate::ScheduleAdmitted>;
    fn settle_schedule_execution(
        &self,
        settlement: crate::ScheduleSettlement,
    ) -> StoreFuture<'_, ()>;
    fn recover_schedule_executions(&self, now: i64, cleanup_verified: bool) -> StoreFuture<'_, ()>;
    fn get_schedule_execution(
        &self,
        id: assistant_protocol::ScheduleExecutionId,
    ) -> StoreFuture<'_, Option<assistant_protocol::ScheduleExecution>>;
    fn list_schedule_executions(
        &self,
        id: assistant_protocol::ScheduleId,
        offset: u32,
        limit: u32,
    ) -> StoreFuture<'_, Option<assistant_protocol::ListScheduleExecutionsResult>>;

    /// 只查询本用户 Store 的定义。总数和分页来自同一读取，按计划标识稳定排序。
    /// `owner` 为 `None` 时返回全部归属，供调度器恢复；否则只返回该归属的计划。
    fn list_schedules(
        &self,
        offset: u32,
        limit: u32,
        owner: Option<assistant_protocol::ScheduleOwner>,
    ) -> StoreFuture<'_, super::StoredSchedulePage>;
    fn get_schedule(
        &self,
        id: assistant_protocol::ScheduleId,
    ) -> StoreFuture<'_, Option<super::StoredSchedule>>;
    /// 原子插入，已有身份时返回 false，避免覆盖。
    fn insert_schedule(&self, schedule: super::StoredSchedule) -> StoreFuture<'_, bool>;
    /// 原子替换整份定义，缺失时返回 false，禁止重建已删除计划。
    fn replace_schedule(&self, schedule: super::StoredSchedule) -> StoreFuture<'_, bool>;
    /// 删除空闲定义，缺失时返回 false。
    fn delete_schedule(&self, id: assistant_protocol::ScheduleId) -> StoreFuture<'_, bool>;

    /// 核实当前 owner/Run 的 started 调用收据并原子发布；同一收据/调用只产生一张卡片。
    fn publish_message_card(
        &self,
        card: crate::NewMessageCard,
    ) -> StoreFuture<'_, crate::StoredMessageCard>;
    /// 有界读取已加载轮次的卡片位置；不读取页面载荷或恢复执行。
    fn list_message_cards(
        &self,
        request: assistant_protocol::ListMessageCardsRequest,
    ) -> StoreFuture<'_, assistant_protocol::ListMessageCardsResult>;
    fn get_message_card(
        &self,
        owner: assistant_protocol::ConversationOwner,
        card_id: String,
    ) -> StoreFuture<'_, Option<crate::StoredMessageCard>>;
    /// 页面实例已由 Runtime 核实；持久事务只比较快照修订，不静默覆盖较新状态。
    fn save_message_card_snapshot(
        &self,
        write: crate::MessageCardSnapshotWrite,
    ) -> StoreFuture<'_, assistant_protocol::SaveMessageCardSnapshotResult>;
    /// 只读当前 owner 的历史值；不恢复为可执行 Run，也不以 SQL 控制行补造历史。
    fn load_conversation_history(
        &self,
        owner: assistant_protocol::ConversationOwner,
    ) -> StoreFuture<'_, super::StoredConversationHistory>;
    /// 只读取指定会话的问答事实；不恢复或重放执行。
    fn load_feedback(
        &self,
        session_id: &SessionId,
    ) -> StoreFuture<'_, Vec<assistant_protocol::FeedbackRequestSnapshot>>;
    /// 同一会话 gate 内提交请求的创建或终态转换；相同终态重试幂等。
    fn mutate_feedback(&self, mutation: crate::FeedbackMutation) -> StoreFuture<'_, ()>;

    /// 为已从本域 Store 核实的附件提供旧定位别名。仅用于可靠历史中的结构化引用，
    /// 不能将客户端任意路径交给此接口授权；默认实现没有历史目录别名。
    fn historical_attachment_path(&self, _attachment: &StoredAttachment) -> Option<String> {
        None
    }
    /// 只处理已经按 owner/message/tool resource 核实的可靠记录；HTTP 任意路径不得调用。
    /// 适配后的路径仍需由文件入口执行原有根和物理文件校验。
    fn current_recorded_resource_path(
        &self,
        path: &str,
        _environment: &crate::SessionExecutionEnvironment,
    ) -> String {
        path.to_owned()
    }
    fn load_providers(&self) -> StoreFuture<'_, Vec<crate::StoredProvider>>;
    fn put_provider(&self, provider: crate::StoredProvider) -> StoreFuture<'_, ()>;
    /// 只有持久连接仍与联网前捕获值一致时，才原子替换最后成功目录。
    fn replace_provider_model_catalog(
        &self,
        replacement: crate::ProviderModelCatalogReplacement,
    ) -> StoreFuture<'_, ()>;
    /// 同一提交边界内统计实际影响并删除连接与固定配置，保留所有模型引用。
    fn remove_provider(
        &self,
        id: assistant_protocol::ProviderInstanceId,
    ) -> StoreFuture<'_, assistant_protocol::ProviderUsage>;
    /// 全库引用查询，只读取精确数量和最多 20 个标题，不装配会话正文。
    fn provider_usage(
        &self,
        id: assistant_protocol::ProviderInstanceId,
    ) -> StoreFuture<'_, assistant_protocol::ProviderUsage>;
    fn load_model_settings(&self) -> StoreFuture<'_, assistant_protocol::ModelSettings>;
    /// 全局 Shell 默认仅用于新 Session；不修改既有绑定。
    fn load_default_agent_shell(&self) -> StoreFuture<'_, Option<assistant_protocol::ShellKind>>;
    fn save_default_agent_shell(&self, kind: assistant_protocol::ShellKind) -> StoreFuture<'_, ()>;
    /// 默认选择变更时，同一提交更新所有默认跟随 Session 的续接周期；None 不失效。
    fn save_model_settings(
        &self,
        settings: assistant_protocol::ModelSettings,
        server_history_key: Option<String>,
    ) -> StoreFuture<'_, ()>;
    /// 全局生成参数换代时，原子更新全部 Session 的远端续接周期，不改写本地正文。
    fn invalidate_server_history_bindings(&self, key: String) -> StoreFuture<'_, ()>;
    fn get_model_fixed_config(
        &self,
        selection: assistant_protocol::ModelSelection,
    ) -> StoreFuture<'_, Option<assistant_protocol::ModelFixedConfig>>;
    fn list_model_fixed_configs(
        &self,
        id: assistant_protocol::ProviderInstanceId,
        offset: u32,
        limit: u32,
    ) -> StoreFuture<'_, Vec<assistant_protocol::ModelFixedConfig>>;
    /// 固定参数及受影响 Session（含当前默认跟随者）的周期必须原子提交。
    fn put_model_fixed_config(
        &self,
        config: assistant_protocol::ModelFixedConfig,
        server_history_key: Option<crate::FixedModelHistoryInvalidation>,
    ) -> StoreFuture<'_, ()>;
    /// 重置固定参数共享相同失效边界；不存在或同值操作传 None。
    fn reset_model_fixed_config(
        &self,
        selection: assistant_protocol::ModelSelection,
        server_history_key: Option<crate::FixedModelHistoryInvalidation>,
    ) -> StoreFuture<'_, ()>;

    /// 只查询标题；文件目录局部失败通过同一分页契约报告，不创建或恢复执行。
    fn search_conversation_titles(
        &self,
        request: ConversationSearchRequest,
    ) -> StoreFuture<'_, ConversationSearchPage<assistant_protocol::ConversationHistoryHit>>;

    /// 启动只读取全局设备与工作区事实，不恢复或加载历史会话。
    fn load_runtime_globals(&self) -> StoreFuture<'_, RecoveredRuntime>;

    /// 读取目标会话结构状态；不启动执行，不修复历史写操作。
    fn load_session_environment(
        &self,
        session_id: &SessionId,
    ) -> StoreFuture<'_, crate::SessionExecutionEnvironment>;

    fn load_session_state(&self, session_id: &SessionId) -> StoreFuture<'_, LoadedSession>;

    /// 用户显式操作前收敛目标会话的未完成提交；不重放工具、不调度 Run。
    fn prepare_session_execution(&self, session_id: &SessionId) -> StoreFuture<'_, LoadedSession>;

    fn move_sidebar_item(
        &self,
        request: assistant_protocol::MoveSidebarItemRequest,
    ) -> StoreFuture<'_, ()>;

    fn reset_sidebar_order(
        &self,
        request: assistant_protocol::ResetSidebarOrderRequest,
    ) -> StoreFuture<'_, ()>;

    fn query_workspaces(
        &self,
        request: assistant_protocol::ListWorkspacesRequest,
    ) -> StoreFuture<'_, WorkspacePage>;

    fn query_sidebar(
        &self,
        request: assistant_protocol::GetApplicationSnapshotRequest,
    ) -> StoreFuture<'_, SidebarSnapshot>;

    fn query_session_summaries(
        &self,
        query: SessionSummaryQuery,
    ) -> StoreFuture<'_, Vec<assistant_protocol::SessionSummary>>;

    /// 仅查询持久队列身份，包含尚未装配的会话。
    fn queued_input_ids(&self) -> StoreFuture<'_, Vec<assistant_protocol::InputId>>;

    /// 恢复未完成提交并加载 Runtime 的结构化启动投影。
    fn load_runtime(&self) -> StoreFuture<'_, RecoveredRuntime>;

    fn register_paired_device(&self, device: NewPairedDevice) -> StoreFuture<'_, PairedDevice>;

    fn rename_device(&self, change: DeviceNameChange) -> StoreFuture<'_, PairedDevice>;

    fn revoke_device(&self, change: DeviceRevocation) -> StoreFuture<'_, DeviceRevocationResult>;

    /// v0.37.0：设置或清除终端归属；只对已配对终端生效，相同值为 no-op。
    fn assign_device(&self, change: DeviceAssignment) -> StoreFuture<'_, PairedDevice>;

    fn set_pc_output_hosting(&self, change: PcOutputHostingChange) -> StoreFuture<'_, bool>;

    /// 为新 Session 一致读取当前 Persona 与 Pinned Memory。
    fn load_memory_context(&self) -> StoreFuture<'_, MemoryContextSnapshot>;

    /// 读取用户显式保存的全局 Skill 名称开关；缺少记录的名称默认启用。
    fn list_skill_name_states(&self) -> StoreFuture<'_, Vec<SkillNameState>>;

    /// 以通过格式校验的名称为唯一键原子写入一个全局 Skill 开关。
    fn set_skill_enabled(&self, change: SkillNameStateChange) -> StoreFuture<'_, SkillNameState>;

    fn chat_messages(
        &self,
        assistant_id: assistant_protocol::AssistantId,
        read: crate::ChatRead,
    ) -> StoreFuture<'_, Vec<assistant_protocol::AssistantChatMessage>>;
    /// 右侧栏的文件列表与聊天搜索；只读，助理在删除中时返回空结果。
    fn browse_chat(
        &self,
        assistant_id: assistant_protocol::AssistantId,
        browse: crate::ChatBrowse,
    ) -> StoreFuture<'_, crate::ChatBrowseResult>;
    fn append_chat_message(
        &self,
        message: crate::NewChatMessage,
    ) -> StoreFuture<'_, assistant_protocol::AssistantChatMessage>;
    fn record_chat_handoff(&self, handoff: crate::ChatHandoff) -> StoreFuture<'_, ()>;
    /// 某助理尚待发送的外部投递分段，按消息序号与分段序号排列。
    fn pending_chat_deliveries(
        &self,
        assistant_id: assistant_protocol::AssistantId,
    ) -> StoreFuture<'_, Vec<crate::StoredChatDelivery>>;
    /// 写入一个分段的状态转换。
    fn update_chat_delivery(&self, update: crate::ChatDeliveryUpdate) -> StoreFuture<'_, ()>;
    /// 启动恢复：把残留的“发送中”分段改为“未知”，返回仍有待发分段的助理。
    fn recover_chat_deliveries(&self) -> StoreFuture<'_, Vec<assistant_protocol::AssistantId>>;
    fn save_chat_file(
        &self,
        request: crate::NewChatFile,
    ) -> StoreFuture<'_, assistant_protocol::AssistantChatFile>;
    fn get_chat_file(
        &self,
        assistant_id: assistant_protocol::AssistantId,
        file_id: assistant_protocol::AssistantFileId,
    ) -> StoreFuture<'_, Option<crate::StoredChatFile>>;
    /// 同一批的附件和交接身份一起登记，成功返回时目标可读取所有文件。
    fn import_session_files(
        &self,
        request: crate::ImportSessionFiles,
    ) -> StoreFuture<'_, Vec<crate::StoredAttachment>>;
    fn link_chat_file(&self, link: crate::ChatFileLink)
    -> StoreFuture<'_, crate::StoredAttachment>;
    fn assistant_deletion_scope(
        &self,
        id: assistant_protocol::AssistantId,
    ) -> StoreFuture<'_, Option<crate::AssistantDeletionScope>>;
    fn mark_assistant_deleting(
        &self,
        id: assistant_protocol::AssistantId,
        now: i64,
    ) -> StoreFuture<'_, ()>;
    /// 完成已标记的删除，返回同时接纳到其他主控的未答请求通知。
    /// 在线调用方在提交后投影并唤醒目标会话；启动续办时由持久队列承担投递。
    fn finish_assistant_deletion(
        &self,
        id: assistant_protocol::AssistantId,
    ) -> StoreFuture<'_, Vec<AcceptedInput>>;
    fn set_assistant_avatar(
        &self,
        id: assistant_protocol::AssistantId,
        upload: crate::StagedBlobUpload,
        now: i64,
    ) -> StoreFuture<'_, ()>;
    fn assistant_avatar(
        &self,
        id: assistant_protocol::AssistantId,
    ) -> StoreFuture<'_, Option<crate::StoredAssistantAvatar>>;
    fn expire_chat_files(&self, cutoff: i64) -> StoreFuture<'_, ()>;
    fn assistants(
        &self,
        lookup: crate::AssistantLookup,
    ) -> StoreFuture<'_, Vec<crate::StoredAssistant>>;
    fn update_assistant(
        &self,
        snapshot: assistant_protocol::AssistantSnapshot,
    ) -> StoreFuture<'_, ()>;
    /// v0.34.0 升级后待补全能力白名单的助理；补全需要当前 Skill 与插件目录，只能由 Runtime 完成。
    fn pending_capability_backfills(&self)
    -> StoreFuture<'_, Vec<assistant_protocol::AssistantId>>;
    /// 在同一事务内写入补全后的能力并移除标记；`None` 只移除标记（助理已不存在或删除中）。
    fn finish_capability_backfill(
        &self,
        id: assistant_protocol::AssistantId,
        capabilities: Option<assistant_protocol::AssistantCapabilities>,
    ) -> StoreFuture<'_, ()>;

    /// 读取本用户域全部外部渠道连接（含凭据），供 Host 启动连接与命令投影。
    fn assistant_channels(&self) -> StoreFuture<'_, Vec<crate::StoredAssistantChannel>>;
    /// 新建连接。助理不存在或删除中、违反平台唯一约束时返回 `Conflict`，消息见
    /// [`crate::ChannelInsertConflict`]。
    fn insert_assistant_channel(
        &self,
        channel: crate::NewAssistantChannel,
    ) -> StoreFuture<'_, crate::StoredAssistantChannel>;
    /// 设置或清除主人绑定，返回更新后的连接；连接不存在时返回 `None`。
    fn set_channel_owner(
        &self,
        channel_id: assistant_protocol::AssistantChannelId,
        owner: Option<crate::ChannelOwnerBinding>,
        updated_at_ms: i64,
    ) -> StoreFuture<'_, Option<crate::StoredAssistantChannel>>;
    /// 替换接待设置，返回更新后的记录；不存在时返回 `None`。
    fn set_channel_reception(
        &self,
        channel_id: assistant_protocol::AssistantChannelId,
        reception: assistant_protocol::AssistantChannelReception,
        updated_at_ms: i64,
    ) -> StoreFuture<'_, Option<crate::StoredAssistantChannel>>;
    /// 替换一个群的接待设置；不是群时返回空。
    fn set_group_reception(
        &self,
        contact_id: assistant_protocol::AssistantContactId,
        reception: assistant_protocol::AssistantChannelReception,
        updated_at_ms: i64,
    ) -> StoreFuture<'_, Option<crate::StoredAssistantContact>>;
    /// 登记或更新一位联系人或一个群（同连接同账号唯一）；连接不存在时返回 `Conflict`。
    fn upsert_assistant_contact(
        &self,
        contact: crate::NewAssistantContact,
    ) -> StoreFuture<'_, crate::StoredAssistantContact>;
    /// 某助理的全部联系人，带各自私聊的最近消息时间。
    fn assistant_contacts(
        &self,
        assistant_id: assistant_protocol::AssistantId,
    ) -> StoreFuture<'_, Vec<crate::StoredAssistantContact>>;
    /// 停用或恢复连接（可同时更新 Secret），返回更新后的记录；不存在时返回 `None`。
    /// 断开只停用，连接、联系人与接待数据保留，随删除助理清理。
    fn set_assistant_channel_activation(
        &self,
        activation: crate::ChannelActivation,
    ) -> StoreFuture<'_, Option<crate::StoredAssistantChannel>>;

    fn list_custom_agents(&self) -> StoreFuture<'_, Vec<crate::StoredCustomAgent>>;
    /// 内容摘要 CAS：创建必须不存在，编辑/删除必须匹配读取到的完整配置。
    fn mutate_custom_agent(
        &self,
        mutation: crate::CustomAgentMutation,
    ) -> StoreFuture<'_, Option<crate::StoredCustomAgent>>;

    /// 插件事实按用户域分库；独立 Skill/MCP 不属于此列表。
    fn list_plugins(&self) -> StoreFuture<'_, Vec<StoredPlugin>>;
    fn change_plugin_settings(&self, change: PluginSettingsChange)
    -> StoreFuture<'_, StoredPlugin>;
    fn list_plugin_operations(&self) -> StoreFuture<'_, Vec<StoredPluginOperation>>;
    /// 同 key、同意图返回原记录；异意图冲突。仅接受 accepted 初始记录。
    fn accept_plugin_operation(
        &self,
        operation: StoredPluginOperation,
    ) -> StoreFuture<'_, StoredPluginOperation>;
    /// 操作相位与插件事实在同一存储事务内推进；外部文件发布另由 Host 协调。
    fn advance_plugin_operation(
        &self,
        update: PluginOperationUpdate,
    ) -> StoreFuture<'_, StoredPluginOperation>;

    /// 读取一个 Session 的当前 WorkPlan；不存在时返回 `None`。
    fn load_work_plan(&self, session_id: &SessionId) -> StoreFuture<'_, Option<StoredWorkPlan>>;

    /// 原子执行完整 WorkPlan 替换；全部 Todo 完成时同事务清除当前计划。
    /// 同 operation id 即使已自动清除，也返回首次成功结果。
    fn mutate_work_plan(
        &self,
        mutation: WorkPlanMutation,
    ) -> StoreFuture<'_, WorkPlanMutationResult>;

    /// 以当前修订号 CAS 清除 WorkPlan；空计划与 expected revision 0 幂等成功。
    fn clear_work_plan(&self, clear: WorkPlanClear) -> StoreFuture<'_, ()>;

    /// 读取单例 Persona 的当前权威投影。
    fn get_persona(&self) -> StoreFuture<'_, PersonaSnapshot>;

    /// 使用修订号 CAS 更新单例 Persona。
    fn set_persona(&self, mutation: PersonaMutation) -> StoreFuture<'_, PersonaSnapshot>;

    /// 查询后台预授权条目。
    fn list_permission_grants(
        &self,
        include_exhausted: bool,
    ) -> StoreFuture<'_, Vec<crate::StoredPermissionGrant>>;

    /// 持久化一条新的后台预授权条目。
    fn create_permission_grant(
        &self,
        grant: crate::StoredPermissionGrant,
    ) -> StoreFuture<'_, crate::StoredPermissionGrant>;

    /// 原子检查并扣减一条预授权的剩余次数；未命中或已失效返回 `Ok(None)`。
    fn consume_permission_grant(
        &self,
        grant_id: &str,
        consumed_at_ms: i64,
    ) -> StoreFuture<'_, Option<crate::StoredPermissionGrant>>;

    /// 撤销并删除一条预授权条目。
    fn revoke_permission_grant(&self, grant_id: &str) -> StoreFuture<'_, bool>;

    /// v0.37.1 调试图谱：与该助理有过来往的每位助理的通信汇总，最近来往在前。只读。
    fn assistant_peer_summaries(
        &self,
        assistant_id: assistant_protocol::AssistantId,
    ) -> StoreFuture<'_, Vec<assistant_protocol::AssistantDebugPeer>>;

    /// v0.37.1 调试页：两位助理之间的来往记录。送达会话与消息取自目标输入；
    /// 输入已随会话清空或删除时为空，仍在排队时没有消息。只读。
    fn assistant_peer_exchanges(
        &self,
        query: crate::PeerExchangeQuery,
    ) -> StoreFuture<'_, Vec<assistant_protocol::AssistantPeerExchange>>;

    /// 按过滤条件读取某助理的事项，按最后更新时间倒序。
    fn assistant_matters(
        &self,
        query: crate::MatterQuery,
    ) -> StoreFuture<'_, Vec<crate::StoredMatter>>;

    /// 新建或按修订号更新一条事项，返回保存后的事项。
    ///
    /// 助理不存在或删除中、事项不存在或不在过滤范围内、超出未结束上限时返回 `InvalidInput`，
    /// 消息分别为 [`crate::MATTER_ASSISTANT_MISSING`]、[`crate::MATTER_MISSING`]、[`crate::MATTER_LIMIT_REACHED`]；修订号不符返回 `Conflict`。
    fn save_matter(&self, change: crate::MatterChange) -> StoreFuture<'_, crate::StoredMatter>;

    /// 全部活动助理的汇总进度。
    fn matter_digest_states(&self) -> StoreFuture<'_, Vec<crate::MatterDigestState>>;

    /// 推进一个助理的汇总水位与运行时间；带输入时同一事务接纳该输入。助理不存在或删除中时不写入并返回 `None`。
    fn commit_matter_digest(
        &self,
        commit: crate::MatterDigestCommit,
    ) -> StoreFuture<'_, Option<crate::AcceptedInput>>;

    /// 读取订阅及其待送达情况。
    fn subscriptions(
        &self,
        query: crate::SubscriptionQuery,
    ) -> StoreFuture<'_, Vec<crate::SubscriptionState>>;

    /// 新建、修改或删除订阅；目标订阅不存在，或新建时助理已删除则返回 `false`。
    fn save_subscription(&self, change: crate::SubscriptionChange) -> StoreFuture<'_, bool>;

    /// 去重并保存一个事件，返回后事件已可靠落库。
    fn accept_subscription_event(
        &self,
        event: crate::NewSubscriptionEvent,
    ) -> StoreFuture<'_, crate::SubscriptionEventAdmission>;

    /// 按收到的先后读取待送达事件。
    fn pending_subscription_events(
        &self,
        id: assistant_protocol::SubscriptionId,
        limit: u32,
    ) -> StoreFuture<'_, Vec<crate::PendingSubscriptionEvent>>;

    /// 在同一事务中写入合并消息并把所含事件标记为已送达。
    /// 订阅已停用或删除、任一事件不再待送达时不写入，返回 `None`。
    fn commit_subscription_batch(
        &self,
        batch: crate::SubscriptionBatch,
    ) -> StoreFuture<'_, Option<crate::AcceptedInput>>;

    /// 按条件读取内置群；`All` 按最近消息倒序。
    fn assistant_groups(
        &self,
        lookup: crate::GroupLookup,
    ) -> StoreFuture<'_, Vec<crate::StoredGroup>>;

    /// 创建、修改或解散内置群；创建与修改返回保存后的群，解散返回 `None`。
    ///
    /// 群不存在时返回 `InvalidInput`（[`crate::GROUP_MISSING`]）；加入的助理不存在或删除中时返回
    /// `InvalidInput`（[`crate::GROUP_MEMBER_MISSING`]）。
    fn save_assistant_group(
        &self,
        change: crate::GroupChange,
    ) -> StoreFuture<'_, Option<crate::StoredGroup>>;

    /// 读取群消息。
    fn group_messages(
        &self,
        read: crate::GroupRead,
    ) -> StoreFuture<'_, Vec<assistant_protocol::AssistantGroupMessage>>;

    /// 追加一条群消息；主人发言在同一事务写入转交记录。重复回执返回首次保存的消息。
    ///
    /// 群不存在或发言助理不在群里时返回 `InvalidInput`，消息分别为 [`crate::GROUP_MISSING`]、
    /// [`crate::GROUP_MEMBER_MISSING`]。
    fn append_group_message(
        &self,
        message: crate::NewGroupMessage,
    ) -> StoreFuture<'_, assistant_protocol::AssistantGroupMessage>;

    /// 保存一个群文件（主人上传或成员助理发布），尚未绑定到消息。
    ///
    /// 群不存在、来源会话不属于该成员助理或来源无效时返回 `InvalidInput`。
    fn save_group_file(
        &self,
        file: crate::NewGroupFile,
    ) -> StoreFuture<'_, assistant_protocol::AssistantChatFile>;

    /// 读取本群的一个文件；不存在时返回 `None`。
    fn get_group_file(
        &self,
        group_id: assistant_protocol::AssistantGroupId,
        file_id: assistant_protocol::AssistantFileId,
    ) -> StoreFuture<'_, Option<crate::StoredChatFile>>;

    /// 把群文件登记为成员与主人对话的附件；同一内容在同一会话只登记一次。
    fn link_group_file(
        &self,
        link: crate::GroupFileLink,
    ) -> StoreFuture<'_, crate::StoredAttachment>;

    /// 某助理在各群里待处理的群消息（序号大于其已读序号、且为未 @ 的主人消息或 @ 了它的消息，
    /// 含转交失败的那条），按序号正序。
    fn pending_group_handoffs(
        &self,
        assistant_id: assistant_protocol::AssistantId,
    ) -> StoreFuture<'_, Vec<crate::PendingGroupHandoff>>;

    /// 记录一条群转交结果：成功时推进该成员的已读序号并清除失败序号，失败时记下失败序号。
    fn record_group_handoff(&self, handoff: crate::GroupHandoff) -> StoreFuture<'_, ()>;

    /// 读取一个范围内的全部 Pinned Memory 及该范围的集合修订。助理不存在时返回 NotFound。
    fn load_pinned_collection(
        &self,
        scope: crate::PinnedMemoryScope,
    ) -> StoreFuture<'_, crate::PinnedMemoryCollection>;

    /// 在指定范围内原子执行一条 Pinned Memory CAS 变更，只递增该范围的集合修订。
    ///
    /// 修改或删除的条目必须属于该范围，否则按修订冲突拒绝，避免跨范围误改。
    fn mutate_pinned_memory(
        &self,
        scope: crate::PinnedMemoryScope,
        mutation: PinnedMemoryMutation,
    ) -> StoreFuture<'_, PinnedMemoryMutationResult>;

    /// 原子清空一个范围的全部条目并递增其集合修订，返回清空后的集合。
    fn clear_pinned_memories(
        &self,
        scope: crate::PinnedMemoryScope,
    ) -> StoreFuture<'_, crate::PinnedMemoryCollection>;

    /// 登记一条助理记忆变更申请：联系人须属于该助理；相同的待处理申请返回已有申请，
    /// 该联系人待处理申请达到上限时不登记。
    fn submit_memory_request(
        &self,
        request: crate::StoredMemoryRequest,
    ) -> StoreFuture<'_, crate::MemoryRequestSubmission>;

    /// 列出助理的待处理申请，按提出时间排序。
    fn list_memory_requests(
        &self,
        assistant_id: assistant_protocol::AssistantId,
    ) -> StoreFuture<'_, Vec<crate::StoredMemoryRequest>>;

    /// 处理一条申请：应用时在助理范围执行变更并删除申请，同一事务；变更冲突时申请保留。
    /// 申请不存在时返回 InvalidInput。
    fn resolve_memory_request(
        &self,
        assistant_id: assistant_protocol::AssistantId,
        request_id: String,
        resolution: crate::MemoryRequestResolution,
    ) -> StoreFuture<'_, Option<PinnedMemoryMutationResult>>;

    /// 按 canonical path 幂等登记或恢复 Workspace。
    fn register_workspace(
        &self,
        registration: NewWorkspaceRegistration,
    ) -> StoreFuture<'_, StoredWorkspace>;

    /// 更新 Workspace 当前元数据，不修改既有 Session 冻结资源。
    fn update_workspace(&self, update: WorkspaceUpdate) -> StoreFuture<'_, StoredWorkspace>;

    /// 假删 Workspace，不删除任何目录或历史绑定。
    fn remove_workspace(&self, removal: WorkspaceRemoval) -> StoreFuture<'_, StoredWorkspace>;

    /// 按稳定 ID 恢复 Workspace；重复恢复活动记录幂等返回当前事实。
    fn restore_workspace(
        &self,
        restoration: WorkspaceRestoration,
    ) -> StoreFuture<'_, StoredWorkspace>;

    /// 完成已流式接收到 staging 的上传；同 Session、同 Blob Hash 返回首次结果。
    fn upload_attachment(&self, upload: NewAttachmentUpload) -> StoreFuture<'_, StoredAttachment>;

    /// 创建 Session 稳定事实及其空 Conversation。
    fn create_session(&self, session: NewStoredSession) -> StoreFuture<'_, StoredSession>;

    /// 原子物化新 Session、附件、首个 Input 及其 Goal/Skill 伴随事实。
    fn materialize_session(
        &self,
        materialization: NewStoredSessionMaterialization,
    ) -> StoreFuture<'_, StoredSessionMaterialization>;

    /// 只读查找已有首次物化事实；`None` 不排除并发上传稍后提交。
    fn get_session_materialization(
        &self,
        key: &IdempotencyKey,
    ) -> StoreFuture<'_, Option<StoredSessionMaterialization>>;

    /// 基于已校验的正文前缀原子创建独立 Session，并重写 Attachment 稳定视图。
    fn fork_session(&self, fork: SessionFork) -> StoreFuture<'_, StoredSessionFork>;

    /// 读取永久删除的当前精确影响；实现不得缓存这个结果。
    fn inspect_session_deletion(
        &self,
        session_id: &SessionId,
    ) -> StoreFuture<'_, assistant_protocol::DeleteSessionImpact>;

    /// 在再次核对影响后永久删除 Session 私有事实。
    fn delete_session(&self, deletion: SessionDeletion) -> StoreFuture<'_, ()>;

    /// 原子切换到空 Conversation generation、刷新冻结上下文并删除旧历史事实。
    ///
    /// 权威切换后的物理清理失败不得作为业务回滚，而应通过结果中的
    /// `Pending` 状态与启动恢复继续收敛。
    fn clear_session_history(
        &self,
        clear: SessionHistoryClear,
    ) -> StoreFuture<'_, SessionHistoryClearResult>;

    /// 幂等登记手动压缩；同一 operation 的既有终态直接返回。
    fn prepare_session_compaction(
        &self,
        preparation: SessionHistoryCompactionPreparation,
    ) -> StoreFuture<'_, SessionHistoryCompactionPreparationResult>;

    /// 将尚未提交 replacement 的手动压缩收敛为 no-op、cancelled 或 interrupted。
    fn finish_session_compaction(
        &self,
        finish: SessionHistoryCompactionFinish,
    ) -> StoreFuture<'_, ()>;

    /// 创建 accepted 子任务关系及其空的 generation 1 正文。
    fn create_child_task(&self, task: NewStoredChildTask) -> StoreFuture<'_, StoredChildTask>;

    /// 写入初始 User Message，并把 accepted 子任务可靠切到 running。
    fn start_child_task(&self, start: ChildTaskStart) -> StoreFuture<'_, ()>;

    /// 在任何子任务工具副作用前保存完整 Tool Call 批次。
    fn begin_child_tool_exchange(&self, pending: PendingChildToolExchange) -> StoreFuture<'_, ()>;

    /// 在子任务 Tool SPI 产生副作用前写入 started 标记。
    fn mark_child_tool_execution_started(
        &self,
        start: ChildToolExecutionStart,
    ) -> StoreFuture<'_, ()>;

    /// 提交子任务完整工具结果并清除对应 pending 事实。
    fn complete_child_tool_exchange(
        &self,
        completed: CompletedChildToolExchange,
    ) -> StoreFuture<'_, ()>;

    /// 可靠写入最终消息并结算子任务终态。
    fn settle_child_task(&self, settlement: StoredChildTaskSettlement) -> StoreFuture<'_, ()>;

    /// 在发布活动 child 取消令牌前可靠记录取消意图；终态任务幂等返回原投影。
    fn request_child_task_cancellation(
        &self,
        session_id: &SessionId,
        child_task_id: &ChildTaskId,
    ) -> StoreFuture<'_, StoredChildTask>;

    /// 加载子任务独立的完整规范 Conversation，同时核对 Session 所有权。
    fn load_child_conversation(
        &self,
        session_id: &SessionId,
        child_task_id: &ChildTaskId,
    ) -> StoreFuture<'_, ConversationSnapshot>;

    /// 把父 Run、child 或空闲 Session 的压缩上下文合并进完整产品历史并可靠切换 generation。
    fn replace_context(
        &self,
        replacement: ContextReplacement,
    ) -> StoreFuture<'_, ContextReplacementResult>;

    /// 检查当前会话的可靠历史及控制是否已占用候选身份。
    fn new_conversation_identity_available(
        &self,
        session: &SessionId,
        identity: super::NewConversationIdentity,
    ) -> StoreFuture<'_, bool>;

    /// 读取单个 Run 的正文范围及其归属，用于精确回读原接纳结果。
    fn load_run_conversation(
        &self,
        session: &SessionId,
        run: &assistant_protocol::RunId,
    ) -> StoreFuture<'_, StoredConversationRawWindow>;

    /// 在准备输入资源之前读取同 owner 的原接纳。文件读取失败必须返回错误。
    fn find_request_acceptance(
        &self,
        session: &SessionId,
        key: &IdempotencyKey,
    ) -> StoreFuture<'_, Option<super::StoredRequestAcceptance>>;

    /// 无输入时预检并返回原请求摘要；最终接纳在同一事务内复核、写消息和目标输入。
    fn accept_assistant_message(
        &self,
        send: crate::PeerSend,
        input: Option<NewStoredInput>,
    ) -> StoreFuture<'_, crate::PeerAdmission>;

    /// 只暂存可撤销 Input；幂等命中返回原输入及已经存在的首次 Run（未领取时为空）。
    fn accept_input(&self, input: NewStoredInput) -> StoreFuture<'_, AcceptedInput>;

    /// 在同一事务中原子暂存多条跨会话 Input（如关卡放行与发送方回执）；任一条失败整体回滚。
    fn accept_input_batch(
        &self,
        inputs: Vec<NewStoredInput>,
    ) -> StoreFuture<'_, Vec<AcceptedInput>>;

    /// 实际领取时创建首次 Run；同 Session mutation 内调用，成功后才安装内存执行投影。
    /// 输入必须仍未领取且会话可执行，失败不得生成历史或消费正文。
    ///
    /// # Errors
    /// 输入已领取、会话不具备执行条件、身份冲突或可靠提交失败时返回错误，保留原暂存输入。
    fn claim_input(
        &self,
        run: StoredRun,
        goal_resume: Option<GoalHeldInputResume>,
    ) -> StoreFuture<'_, ()>;

    /// 原子接受一个不创建 Run 的结构化 Session Command。
    fn accept_session_command(
        &self,
        command: NewStoredSessionCommand,
    ) -> StoreFuture<'_, AcceptedStoredSessionCommand>;

    /// 删除尚未实际领取的暂存 Input 及其选择。
    fn cancel_queued_input(
        &self,
        session_id: &SessionId,
        input_id: &InputId,
    ) -> StoreFuture<'_, ()>;

    /// 可靠调整尚未开始的输入优先级；不得改写原始接收时间或 Conversation。
    fn prioritize_queued_input(&self, change: QueuePriorityChange) -> StoreFuture<'_, ()>;

    /// 为最新的 Failed/Interrupted Run 创建递增 attempt。
    fn create_run_attempt(&self, attempt: NewStoredRunAttempt) -> StoreFuture<'_, StoredRun>;

    /// 可靠写入 User Message，并将对应 Run 从 accepted 转为 running。
    fn commit_user_message(&self, commit: UserMessageCommit) -> StoreFuture<'_, ()>;

    /// 原子提交 Command 结果及其 Runtime user-role Conversation 消息。
    fn commit_session_command(
        &self,
        commit: SessionCommandCommit,
    ) -> StoreFuture<'_, super::StoredSessionCommand>;

    /// 在任何工具副作用前保存完整 Tool Call 批次并返回确认。
    fn begin_tool_exchange(&self, pending: PendingToolExchange) -> StoreFuture<'_, ()>;

    /// 在 Tool SPI 产生任何外部副作用前写入临时 started 标记。
    fn mark_tool_execution_started(&self, start: ToolExecutionStart) -> StoreFuture<'_, ()>;

    /// 保存完整结果、整批提交正文并清除对应 pending 事实。
    fn complete_tool_exchange(&self, completed: CompletedToolExchange) -> StoreFuture<'_, ()>;

    /// 在活动 Run 保持 running 时可靠追加下一次 AgentExecution 所需的消息与领域效果。
    fn commit_run_continuation(
        &self,
        continuation: StoredRunContinuation,
    ) -> StoreFuture<'_, StoredRunContinuationResult>;

    /// 可靠写入本 Run 尚未提交的完整消息，并同时结算 Run 终态。
    fn settle_run(
        &self,
        settlement: StoredRunSettlement,
    ) -> StoreFuture<'_, StoredRunSettlementResult>;

    /// 定向提交终态 Run 自身遗留的 queued Input；已正确提交时幂等返回。
    fn reconcile_terminal_run_input(
        &self,
        reconciliation: StoredTerminalRunInputReconciliation,
    ) -> StoreFuture<'_, ()>;

    /// CAS 暂停 Goal、作废排队 continuation，并可靠记录活动 Run 取消意图。
    fn stop_goal(&self, stop: GoalStop) -> StoreFuture<'_, GoalStopResult>;

    /// CAS 删除非运行中的 Goal 控制器；WorkPlan 与普通用户队列保持不变。
    fn clear_goal(&self, clear: GoalClear) -> StoreFuture<'_, ()>;

    /// 原子把一条 held 用户 Input 绑定到恢复后的新 Goal generation。
    fn resume_goal_with_held_input(
        &self,
        resume: GoalHeldInputResume,
    ) -> StoreFuture<'_, GoalHeldInputResumeResult>;

    /// 按当前权威 generation 加载并校验完整规范 Conversation。
    fn load_conversation(&self, session_id: &SessionId) -> StoreFuture<'_, ConversationSnapshot>;

    /// 顺序恢复当前有效上下文；正式文件实现边扫描边裁剪，扫描结束前不执行业务。
    fn load_execution_window(
        &self,
        session_id: &SessionId,
    ) -> StoreFuture<'_, crate::ExecutionWindow> {
        let session_id = session_id.clone();
        Box::pin(async move {
            crate::ExecutionWindow::from_snapshot(self.load_conversation(&session_id).await?)
        })
    }

    /// 读取 Session 已可靠提交的模型请求用量汇总。
    fn get_session_usage(&self, session_id: &SessionId) -> StoreFuture<'_, StoredSessionUsage>;

    /// 当前上下文及累计统计快照；正式 Store 直接读统计表，不读取历史正文。
    fn get_conversation_usage(
        &self,
        owner: assistant_protocol::ConversationOwner,
    ) -> StoreFuture<'_, super::StoredConversationUsage> {
        Box::pin(async move {
            let snapshot = match owner {
                assistant_protocol::ConversationOwner::MainSession { session_id } => {
                    self.load_conversation(&session_id).await?
                }
                assistant_protocol::ConversationOwner::ChildTask {
                    session_id,
                    child_task_id,
                } => {
                    self.load_child_conversation(&session_id, &child_task_id)
                        .await?
                }
            };
            let mut usage = super::StoredConversationUsage::default();
            for message in &snapshot.messages {
                let tokens = match message {
                    agent_types::ConversationMessage::Assistant(message) => message.usage.as_ref(),
                    agent_types::ConversationMessage::ContextSummary(message) => {
                        message.usage.as_ref()
                    }
                    _ => None,
                };
                if let Some(tokens) = tokens {
                    usage.accumulate(tokens);
                }
            }
            usage.replace_context(&snapshot.project_provider_context().map_err(|_| {
                super::StoreError::new(super::StoreErrorKind::InvalidData, "invalid usage context")
            })?);
            Ok(usage)
        })
    }

    /// 按可显示 User/Assistant 消息边界读取历史窗口；实现可使用可重建的私有索引。
    fn load_conversation_window(
        &self,
        request: ConversationWindowRequest,
    ) -> StoreFuture<'_, StoredConversationWindow>;

    /// 读取有界缩略 ID 页或单条获准预览，不安装执行状态。
    fn read_conversation_navigation(
        &self,
        request: ConversationNavigationRequest,
    ) -> StoreFuture<'_, StoredConversationNavigation>;

    /// 按权威 JSONL 原始消息序号读取有限窗口，仅供签名 Recall 引用二次定位。
    fn load_conversation_raw_window(
        &self,
        request: ConversationRawWindowRequest,
    ) -> StoreFuture<'_, StoredConversationRawWindow>;

    /// 在当前权威 generation 中按稳定 Message ID 定位；不存在时返回 `None`。
    fn locate_conversation_message(
        &self,
        request: ConversationMessageLocationRequest,
    ) -> StoreFuture<'_, Option<StoredConversationMessageLocation>>;

    /// 检索可重建的 Conversation 派生索引；不得以索引正文替代权威 JSONL。
    fn search_conversations(
        &self,
        request: ConversationSearchRequest,
    ) -> StoreFuture<'_, ConversationSearchPage>;

    /// 原子切换 Session 归档状态；正文和运行历史保持不变。
    fn set_session_archive(&self, change: ArchiveChange) -> StoreFuture<'_, ()>;

    /// 跨助理返回早于给定时间的活动工作会话，按（最近活动时间，ID）升序。
    /// 不含定时执行会话、协作会话和删除中助理的会话。
    fn idle_work_sessions(
        &self,
        query: crate::IdleWorkSessionQuery,
    ) -> StoreFuture<'_, Vec<crate::IdleWorkSession>>;

    /// 显式设置普通 Session 的主控代理终态。
    fn set_session_proxy(&self, change: SessionProxyChange) -> StoreFuture<'_, ()>;

    /// 修改 Session 标题并持久化用户来源。
    fn rename_session(&self, change: SessionTitleChange) -> StoreFuture<'_, ()>;

    /// 手动触发开始前可靠撤销后续自动标题资格。
    fn disable_automatic_title(&self, session_id: &SessionId) -> StoreFuture<'_, ()>;

    /// 原子结算标题候选、自动资格与旁路模型用量。
    fn commit_session_title_generation(
        &self,
        commit: SessionTitleGenerationCommit,
    ) -> StoreFuture<'_, SessionTitleGenerationCommitResult>;

    /// 幂等设置 Session 固定状态。
    fn set_session_pinned(&self, change: SessionPinnedChange) -> StoreFuture<'_, ()>;

    /// 保存或清除 Assistant Message 反馈。
    fn set_message_feedback(&self, change: MessageFeedbackChange) -> StoreFuture<'_, ()>;

    /// 加载 Session 当前仍有效的 Assistant Message 反馈。
    fn load_message_feedback(
        &self,
        session_id: &SessionId,
    ) -> StoreFuture<'_, Vec<StoredMessageFeedback>>;

    /// 原子切换 Session 后续 Run 使用的模型 key。
    fn set_session_model(&self, change: ModelChange) -> StoreFuture<'_, ()>;

    fn set_session_reasoning_effort(&self, change: ReasoningEffortChange) -> StoreFuture<'_, ()>;

    /// 原子切换 Session 当前 Agent 变体。
    fn set_session_variant(&self, change: VariantChange) -> StoreFuture<'_, ()>;

    /// 原子切换 Session 当前审批模式。
    fn set_session_approval_mode(&self, change: ApprovalModeChange) -> StoreFuture<'_, ()>;

    /// 原子切换正文 generation、销毁目标及尾段关联，并创建新的 committed Input。
    fn rewrite_from_user(&self, rewrite: ConversationRewrite) -> StoreFuture<'_, RewriteResult>;

    /// 停止接收新命令，flush 已接受操作并等待基础设施 worker 退出。
    fn shutdown(&self) -> StoreFuture<'_, ()>;
}
