//! Runtime 持久化端口及跨基础设施边界的存储 DTO。
//!
//! 本模块使用业务操作表达 Runtime 对存储的需求，不暴露 SQL、路径、文件 offset 或
//! SQLite 实体。正式本地实现由 Runtime Host 装配；Runtime crate 不依赖具体数据库。

mod assistant;
pub use assistant::{
    AssistantDeletionScope, AssistantLookup, ChatBrowse, ChatBrowseResult, ChatChannel,
    ChatDeliveryState, ChatDeliveryUpdate, ChatFileLink, ChatFileSource, ChatHandoff,
    ChatPartLayout, ChatRead, ChatReceipt, ChatSearchRow, ImportSessionFiles,
    MAX_ASSISTANT_AVATAR_BYTES, NewAssistant, NewChatFile, NewChatMessage, PeerAdmission,
    PeerExchangeQuery, PeerSend, StagedBlobUpload, StoredAssistant, StoredAssistantAvatar,
    StoredChatDelivery, StoredChatFile, summarize_deliveries,
};
mod card;
mod child_task;
pub use card::{MessageCardSnapshotWrite, NewMessageCard, StoredMessageCard, message_card_owner};
mod contract;
mod conversation;
mod custom_agent;
mod error;
mod execution;
mod goal;
mod group;
pub use group::{
    GROUP_MEMBER_MISSING, GROUP_MESSAGE_ID_PREFIX, GROUP_MISSING, GroupChange, GroupFileLink,
    GroupHandoff, GroupLookup, GroupRead, GroupReceipt, NewGroupFile, NewGroupMessage,
    PendingGroupHandoff, StoredGroup, StoredGroupMember,
};
mod history;
mod matter;
pub use matter::{
    MATTER_ASSISTANT_MISSING, MATTER_LIMIT_REACHED, MATTER_MISSING, MAX_MATTER_DETAIL_BYTES,
    MAX_MATTER_SUMMARY_BYTES, MAX_OPEN_MATTERS, MatterChange, MatterDigestCommit,
    MatterDigestState, MatterFilter, MatterQuery, MatterStatus, StoredMatter,
};
mod model_management;
mod plugin;
mod schedule;
mod session;
mod subscription;
pub use subscription::{
    MAX_PENDING_SUBSCRIPTION_EVENTS, NewSubscriptionEvent, PendingSubscriptionEvent,
    SUBSCRIPTION_EVENT_ID_RETENTION_MS, StoredSubscription, SubscriptionBatch, SubscriptionChange,
    SubscriptionEvent, SubscriptionEventAdmission, SubscriptionQuery, SubscriptionState,
};
mod usage;
mod volatile;
pub use usage::StoredConversationUsage;
mod work_plan;
mod workspace;

pub use child_task::{
    ChildTaskStart, ChildToolExecutionStart, CompletedChildToolExchange, NewStoredChildTask,
    PendingChildToolExchange, StoredChildTask, StoredChildTaskSettlement,
};
pub use contract::{
    LoadedSession, RecoveredRuntime, RuntimeStore, SIDEBAR_PAGE_SIZE, SessionSummaryQuery,
    SidebarSnapshot, WorkspacePage,
};
pub(crate) use conversation::user_text_parts;
pub use conversation::{
    ContextReplacement, ContextReplacementResult, ContextReplacementTarget,
    ConversationMessageLocationRequest, ConversationNavigationIndex, ConversationNavigationRead,
    ConversationNavigationRequest, ConversationRawWindowRequest, ConversationRewrite,
    ConversationSearchHit, ConversationSearchPage, ConversationSearchRequest,
    ConversationSearchScope, ConversationTurnBoundaries, ConversationWindowEnd,
    ConversationWindowRequest, NavigationBoundary, NavigationHistory, NavigationMessageKind,
    NavigationReplyContext, RewriteGoalEffect, RewriteResult, StoredConversationMessageLocation,
    StoredConversationNavigation, StoredConversationRawWindow, StoredConversationWindow,
    conversation_preview_text, execution_context_from_product_history,
    merge_context_replacement_with_product_history, normalize_context_usage_adjustments,
};
pub(crate) fn valid_assistant_capabilities(
    capabilities: &assistant_protocol::AssistantCapabilities,
) -> bool {
    custom_agent::valid_assistant_allowlists(capabilities)
}
pub use custom_agent::{
    CustomAgentMutation, StoredCustomAgent, custom_agent_revision, valid_custom_agent_config,
    valid_name as valid_custom_agent_name,
};
pub use error::{StoreError, StoreErrorKind, StoreFuture};
pub use execution::{
    AcceptedInput, AcceptedStoredSessionCommand, CompletedToolExchange, CrossSessionInputBinding,
    CrossSessionInputEnvelope, GoalInputBinding, InputMessageValidationError, InputOrigin,
    NewConversationIdentity, NewStoredInput, NewStoredRunAttempt, NewStoredSessionCommand,
    PendingToolExchange, QueuePriorityChange, SessionCommandCommit, StoredGoalSettlementEffect,
    StoredInput, StoredInputState, StoredMcpSelection, StoredQueueItem, StoredRequestAcceptance,
    StoredRun, StoredRunContinuation, StoredRunContinuationResult, StoredRunSettlement,
    StoredRunSettlementResult, StoredSessionCommand, StoredSessionCommandResult,
    StoredSessionCommandState, StoredTerminalRunInputReconciliation, ToolExecutionStart,
    UserMessageCommit, validate_input_message, validate_input_message_with_channel_source,
};
pub use goal::{
    GoalClear, GoalHeldInputResume, GoalHeldInputResumeResult, GoalStop, GoalStopResult,
    StoredGoal, StoredGoalBudget, StoredGoalObjective, StoredGoalObjectivePart,
    StoredGoalPauseReason, StoredGoalState,
};
pub use history::{
    StoredChildTaskHistory, StoredConversationHistory, StoredHistoryAttachment, StoredHistoryFacts,
    StoredHistoryFeedback, StoredInputHistory, StoredMessageOrigin, StoredRunHistory,
};
pub use plugin::{
    PluginOperationKind, PluginOperationPhase, PluginOperationUpdate, PluginRecordChange,
    PluginSettingsChange, PluginSource, StoredPlugin, StoredPluginOperation,
};
pub use schedule::{
    ResolvedScheduleFile, ScheduleAdmission, ScheduleAdmitted, ScheduleMaintenance,
    ScheduleReportCommit, ScheduleResult, ScheduleSettlement, ScheduleTrigger, StoredSchedule,
    StoredSchedulePage,
};
pub use session::{
    ApprovalModeChange, ArchiveChange, ForkedAttachmentReference, ForkedSessionCommand,
    IdleWorkSession, IdleWorkSessionQuery, MessageFeedbackChange, ModelChange, NewStoredSession,
    ReasoningEffortChange, SessionDeletion, SessionFork, SessionHistoryClear,
    SessionHistoryClearResult, SessionHistoryCompactionFinish, SessionHistoryCompactionFinishKind,
    SessionHistoryCompactionPreparation, SessionHistoryCompactionPreparationResult,
    SessionPinnedChange, SessionProxyChange, SessionProxyState, SessionRole, SessionTitleChange,
    SessionTitleGenerationCommit, SessionTitleGenerationCommitResult, StoredConversationState,
    StoredMessageFeedback, StoredSession, StoredSessionFork, StoredSessionLifecycle,
    StoredSessionUsage, VariantChange,
};
pub(crate) use volatile::VolatileRuntimeStore;
pub use work_plan::{
    StoredTodoItemStatus, StoredWorkPlan, StoredWorkPlanItem, WorkPlanClear, WorkPlanMutation,
    WorkPlanMutationResult,
};
pub use workspace::{
    NewAttachmentUpload, NewStoredSessionMaterialization, NewWorkspaceRegistration,
    StoredAttachment, StoredAttachmentState, StoredSessionMaterialization, StoredWorkspace,
    StoredWorkspaceLifecycle, WorkspaceRemoval, WorkspaceRestoration, WorkspaceUpdate,
    attachment_blob_hasher, attachment_stable_view_path,
};

pub use model_management::{
    FixedModelHistoryInvalidation, ProviderModelCatalogReplacement, StoredModelCatalog,
    StoredProvider, stored_model_catalog_is_valid,
};
