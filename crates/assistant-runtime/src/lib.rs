//! Assistant 应用运行时。
//!
//! Runtime 持有业务权威状态，并负责协调多会话、Agent Run 和配置。正式产品由独立
//! Runtime Host 进程装配本 crate；本 crate 不依赖 Tauri 或具体进程通信方式。

mod agent_variant;
mod artifact;
pub use artifact::ArtifactFiles;
mod assistant_channel;
mod channel;
pub mod config;
mod context_compaction;
mod conversation_recall;
mod custom_agent;
mod delegation;
mod device;
mod environment;
mod error;
mod factory;
mod feedback;
pub use feedback::FeedbackMutation;
mod execution_window;
mod goal;
mod id;
mod internal_boundary;
mod journal;
pub use execution_window::ExecutionWindow;
mod cards;
mod mcp;
mod memory;
mod observation;
mod permission;
mod plugin;
pub use cards::validate_plugin_ui;
pub use plugin::detect_external_software_path;
pub use storage::{
    MessageCardSnapshotWrite, NewMessageCard, StoredMessageCard, message_card_owner,
};
pub mod request_diagnostics;
mod run;
mod runtime;
mod session;
mod skill;
pub use storage::{
    AssistantDeletionScope, AssistantLookup, ChatBrowse, ChatBrowseResult, ChatChannel,
    ChatDeliveryState, ChatDeliveryUpdate, ChatFileLink, ChatFileSource, ChatHandoff,
    ChatPartLayout, ChatRead, ChatReceipt, ChatSearchRow, ImportSessionFiles,
    MAX_ASSISTANT_AVATAR_BYTES, NewAssistant, NewChatFile, NewChatMessage, PeerAdmission,
    PeerExchangeQuery, PeerSend, StagedBlobUpload, StoredAssistant, StoredAssistantAvatar,
    StoredChatDelivery, StoredChatFile, summarize_deliveries,
};
mod storage;
pub use runtime::{
    OpenedConfirmationAttachment, PluginReceptionAgentOption, PluginReceptionAssistantOption,
    PluginReceptionHistoryItem, PluginReceptionReply, PluginReceptionRequest,
    PluginReceptionTarget, PluginReceptionTargets, ScheduleScriptExecutor, ScheduleScriptFuture,
    SubscriptionPush, SubscriptionPushOutcome,
};
pub use storage::{
    ResolvedScheduleFile, ScheduleAdmission, ScheduleAdmitted, ScheduleMaintenance,
    ScheduleReportCommit, ScheduleResult, ScheduleSettlement, ScheduleTrigger, StoredSchedule,
    StoredSchedulePage,
};
mod work_plan;
mod workspace;

pub use assistant_channel::{
    ChannelAcceptance, ChannelActivation, ChannelGroup, ChannelInbound, ChannelInsertConflict,
    ChannelOwnerBinding, ChannelQuote, ChannelSenderClass, NewAssistantChannel,
    NewAssistantContact, StoredAssistantChannel, StoredAssistantContact,
};
pub use channel::{
    ChannelOutput, ChannelOutputDispatchError, ChannelOutputDispatcher, ChannelOutputFuture,
    ChannelSpeechRequirementFuture, ChannelSpeechSegment, DesktopInputSource,
    DeviceDeliveryPreference, DeviceInputSource, InputChannelSource, InputModality,
    OutputCycleState, OutputPreference, ReplyRoute, ResolvedChannelDelivery,
    SubmitSessionInputRequest,
};
pub use channel::{
    ChannelRecipient, ChannelSendFuture, ChannelSendOutcome, ChannelSendRequest, ChatChannelPort,
    ChatFragmentKind, ChatPartKind, OutboundPart, OutboundQuote, PlannedFragment,
};
pub use config::{
    ConfigCompilation, ConfigDocument, ConfigIssue, ConfigIssueCode, ConfigProjection,
    ConfigSourceFailure, ConfigSourceFailureKind, ConfigSourceFuture, ConfigSourceLoad,
    ConfigSourceReplace, ConfigSourceReplaceFuture, ConfigState, DelegationConfig,
    ExternalModelConfiguration, ExternalModelSet, ModelProtocol, ModelSource, ReasoningEffortKey,
    ReasoningEffortWireValue, ResolvedConfig, ResolvedModelCapabilities, ResolvedModelConfig,
    ResolvedReasoningCapability, ResolvedReasoningEffort, RuntimeConfig, RuntimeConfigSource,
    RuntimeModelTransportConfig, compile_runtime_config,
};
pub use conversation_recall::HmacRecallReferenceCodec;
pub use custom_agent::{CenterCustomAgentDirectory, CustomAgentDirectorySource};
pub use delegation::DELEGATE_TASK_TOOL_NAME;
pub use device::{
    DeviceAssignment, DeviceInbound, DeviceLifecycle, DeviceNameChange, DevicePublicKey,
    DeviceRevocation, DeviceRevocationResult, NewPairedDevice, PairedDevice, PcOutputHosting,
    PcOutputHostingChange,
};
pub use environment::{
    ForkSessionEnvironmentFactoryRequest, PreparedSessionEnvironment, SessionEnvironmentFactory,
    SessionEnvironmentFactoryError, SessionEnvironmentFactoryRequest, SessionExecutionEnvironment,
    WorkspaceEnvironmentSource,
};
pub use error::{RuntimeError, RuntimeResult};
pub use plugin::{
    CommittedPluginChange, PluginAudit, PluginConfigLease, PluginFileError, PluginFilePort,
    PluginMcpDiscovery, PluginUseLease, PreparedPluginPackage,
};
mod shell;
pub use shell::FrozenShellEnvironment;

pub use factory::{
    ChildTaskWorkspaceError, ChildTaskWorkspaceFactory, ChildTaskWorkspaceFuture,
    ChildTaskWorkspaceLease, DiscoveredModel, ModelDiscoveryError, ModelDiscoveryErrorKind,
    ModelDiscoveryFormat, ModelDiscoveryFuture, ModelDiscoveryRequest, ModelFeatureSupport,
    ModelParameterError, ModelParameterSource, ModelParameters, ModelReasoningMode,
    ModelServiceFactory, ModelServiceFactoryError, ModelServiceFactoryRequest, ModelTokenLimit,
    ResolvedModelParameters, RunToolBundle, RunToolFactory, RunToolFactoryError,
    RunToolFactoryErrorKind, RunToolFactoryRequest, resolve_model_parameters,
    validate_fixed_model_parameters,
};
pub use mcp::{
    ManagedMcpServerDefinition, McpConfigSource, McpConnection, McpConnectionError,
    McpConnectionFactory, McpConnectionFailureKind, McpConnectionFuture, McpConnectionOptions,
    McpImageMaterializationFailure, McpImageMaterializationFuture, McpImageMaterializer,
    McpRawCallResult, McpRawContent, McpSecret, McpServerConfig, McpServerTransportConfig,
    McpToolDefinition, McpToolPage, McpUiResourcePage, device_mcp_server_key,
};
pub use memory::{
    MAX_PENDING_MEMORY_REQUESTS_PER_CONTACT, MemoryContextSnapshot, MemoryProposal,
    MemoryRequestAction, MemoryRequestResolution, MemoryRequestSubmission, MemoryRequestTarget,
    PersonaMutation, PersonaSnapshot, PinnedMemoryCollection, PinnedMemoryCreatedBy,
    PinnedMemoryMutation, PinnedMemoryMutationResult, PinnedMemoryScope, RuntimePinnedMemoryStore,
    StoredMemoryRequest, StoredPinnedMemory, contact_memory_limits, pinned_memory_limits,
};
pub use permission::{
    CommandMatch, FilePermissionMatcher, GeneralPermissionMatcher, McpPermissionMatcher,
    McpPermissionServerMatch, McpPermissionToolMatch, PathMatch, PermissionDocument,
    PermissionDocumentError, PermissionEffect, PermissionFileLoad, PermissionFileOperation,
    PermissionFileRevision, PermissionFileScope, PermissionFileStore, PermissionMatcher,
    PermissionProcessMode, PermissionRule, PermissionRuleSource, PermissionSourceDiagnostic,
    PermissionStoreFuture, StoredMcpAlwaysGrant, ShellPermissionMatcher, StoredPermissionGrant, file_matcher_matches,
    resolve_permission_path,
};
pub use runtime::{
    AssistantRuntime, BackgroundRunExit, BackgroundRunOrigin, BackgroundShellStart,
    ExternalModelPublication, ResolvedToolFileResource, ShutdownWork, StagedAttachmentUpload,
    StagedSessionAttachment, StartBackgroundShell,
};
pub use skill::{
    BUILTIN_GUIDE_REFERENCES, BUILTIN_GUIDE_SKILL_NAME, MAX_CATALOG_SKILLS,
    MAX_SKILL_REFERENCE_BYTES, PluginSkillPackage, SkillActivationOwner,
    SkillActivationResolveError, SkillActivationTrigger, SkillCandidate, SkillCatalog,
    SkillCatalogStatus, SkillDefinition, SkillDiagnostic, SkillDiagnosticCode,
    SkillDiagnosticSeverity, SkillDiscovery, SkillDiscoveryStatus, SkillMetadata, SkillName,
    SkillNameError, SkillNameState, SkillNameStateChange, SkillPackageSource,
    SkillPackageSourceError, SkillScanFuture, SkillScanRequest, SkillScanResult, SkillSource,
    StoredSkillActivation, compile_skill_discovery, explicit_skill_states, sort_diagnostics,
};
pub use skill::{SkillReferenceFuture, SkillReferenceRequest};
pub use storage::{
    AcceptedInput, AcceptedStoredSessionCommand, ApprovalModeChange, ArchiveChange, ChildTaskStart,
    ChildToolExecutionStart, CompletedChildToolExchange, CompletedToolExchange, ContextReplacement,
    ContextReplacementResult, ContextReplacementTarget, ConversationMessageLocationRequest,
    ConversationRawWindowRequest, ConversationRewrite, ConversationSearchHit,
    ConversationSearchPage, ConversationSearchRequest, ConversationSearchScope,
    ConversationTurnBoundaries, ConversationWindowEnd, ConversationWindowRequest,
    CrossSessionInputBinding, CrossSessionInputEnvelope, CustomAgentMutation,
    FixedModelHistoryInvalidation, ForkedAttachmentReference, ForkedSessionCommand, GoalClear,
    GoalHeldInputResume, GoalHeldInputResumeResult, GoalInputBinding, GoalStop, GoalStopResult,
    IdleWorkSession, IdleWorkSessionQuery, InputMessageValidationError, InputOrigin, LoadedSession,
    MessageFeedbackChange, ModelChange, NewAttachmentUpload, NewConversationIdentity,
    NewStoredChildTask, NewStoredInput, NewStoredRunAttempt, NewStoredSession,
    NewStoredSessionCommand, NewStoredSessionMaterialization, NewWorkspaceRegistration,
    PendingChildToolExchange, PendingToolExchange, PluginOperationKind, PluginOperationPhase,
    PluginOperationUpdate, PluginRecordChange, PluginSettingsChange, PluginSource,
    ProviderModelCatalogReplacement, QueuePriorityChange, ReasoningEffortChange, RecoveredRuntime,
    RewriteGoalEffect, RewriteResult, RuntimeStore, SIDEBAR_PAGE_SIZE, SessionCommandCommit,
    SessionDeletion, SessionFork, SessionHistoryClear, SessionHistoryClearResult,
    SessionHistoryCompactionFinish, SessionHistoryCompactionFinishKind,
    SessionHistoryCompactionPreparation, SessionHistoryCompactionPreparationResult,
    SessionPinnedChange, SessionProxyChange, SessionProxyState, SessionRole, SessionSummaryQuery,
    SessionTitleChange, SessionTitleGenerationCommit, SessionTitleGenerationCommitResult,
    SidebarSnapshot, StoreError, StoreErrorKind, StoreFuture, StoredAttachment,
    StoredAttachmentState, StoredChildTask, StoredChildTaskHistory, StoredChildTaskSettlement,
    StoredConversationHistory, StoredConversationMessageLocation, StoredConversationRawWindow,
    StoredConversationState, StoredConversationWindow, StoredCustomAgent, StoredGoal,
    StoredGoalBudget, StoredGoalObjective, StoredGoalObjectivePart, StoredGoalPauseReason,
    StoredGoalSettlementEffect, StoredGoalState, StoredHistoryAttachment, StoredHistoryFacts,
    StoredHistoryFeedback, StoredInput, StoredInputHistory, StoredInputState, StoredMcpSelection,
    StoredMessageFeedback, StoredMessageOrigin, StoredModelCatalog, StoredPlugin,
    StoredPluginOperation, StoredProvider, StoredQueueItem, StoredRequestAcceptance, StoredRun,
    StoredRunContinuation, StoredRunContinuationResult, StoredRunHistory, StoredRunSettlement,
    StoredRunSettlementResult, StoredSession, StoredSessionCommand, StoredSessionCommandResult,
    StoredSessionCommandState, StoredSessionFork, StoredSessionLifecycle,
    StoredSessionMaterialization, StoredSessionUsage, StoredTerminalRunInputReconciliation,
    StoredTodoItemStatus, StoredWorkPlan, StoredWorkPlanItem, StoredWorkspace,
    StoredWorkspaceLifecycle, ToolExecutionStart, UserMessageCommit, VariantChange, WorkPlanClear,
    WorkPlanMutation, WorkPlanMutationResult, WorkspacePage, WorkspaceRemoval,
    WorkspaceRestoration, WorkspaceUpdate, attachment_blob_hasher, attachment_stable_view_path,
    custom_agent_revision, execution_context_from_product_history,
    merge_context_replacement_with_product_history, normalize_context_usage_adjustments,
    stored_model_catalog_is_valid, valid_custom_agent_config, valid_custom_agent_name,
    validate_input_message, validate_input_message_with_channel_source,
};
pub use storage::{
    ConversationNavigationIndex, ConversationNavigationRead, ConversationNavigationRequest,
    NavigationBoundary, NavigationHistory, NavigationMessageKind, NavigationReplyContext,
    StoredConversationNavigation, StoredConversationUsage, conversation_preview_text,
};
pub use storage::{
    GROUP_MEMBER_MISSING, GROUP_MESSAGE_ID_PREFIX, GROUP_MISSING, GroupChange, GroupFileLink,
    GroupHandoff, GroupLookup, GroupRead, GroupReceipt, NewGroupFile, NewGroupMessage,
    PendingGroupHandoff, StoredGroup, StoredGroupMember,
};
pub use storage::{
    MATTER_ASSISTANT_MISSING, MATTER_LIMIT_REACHED, MATTER_MISSING, MAX_MATTER_DETAIL_BYTES,
    MAX_MATTER_SUMMARY_BYTES, MAX_OPEN_MATTERS, MatterChange, MatterDigestCommit,
    MatterDigestState, MatterFilter, MatterQuery, MatterStatus, StoredMatter,
};
pub use storage::{
    MAX_PENDING_SUBSCRIPTION_EVENTS, NewSubscriptionEvent, PendingSubscriptionEvent,
    SUBSCRIPTION_EVENT_ID_RETENTION_MS, StoredSubscription, SubscriptionBatch, SubscriptionChange,
    SubscriptionEvent, SubscriptionEventAdmission, SubscriptionQuery, SubscriptionState,
};

/// 每个助理可以同时保有的活动工作会话数。
pub const MAX_ASSISTANT_WORK_SESSIONS: usize = 100;
