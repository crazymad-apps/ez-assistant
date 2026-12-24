//! Assistant 各层共享的请求、事件和标识类型。
//!
//! 该 crate 应保持轻量，避免依赖具体 UI、存储或模型实现。

mod background;
mod command;
mod compatibility;
mod config;
mod custom_agent;
mod device_gateway;
mod error;
mod event;
mod feedback;
mod feedback_center;
mod host;
mod host_access;
mod host_network;
mod host_registration;
pub use host_network::{
    HostNetworkCapability, HostNetworkCommand, HostNetworkDevice, HostNetworkResult,
};
mod card;
mod id;
mod materialization;
mod mcp;
pub use card::{
    ListMessageCardsRequest, ListMessageCardsResult, MessageCardSnapshot, MessageCardSource,
    MessageCardSummary, MountMessageCardRequest, MountMessageCardResult, ReleaseMessageCardRequest,
    ResolveCardInteractionRequest, ResolveCardInteractionResult, SaveMessageCardSnapshotRequest,
    SaveMessageCardSnapshotResult,
};
mod ui;
mod notification;
pub use notification::{
    AgentNotificationAction, AgentNotificationLevel, AgentNotificationMode,
    PublishAgentNotificationRequest, PublishAgentNotificationResult,
};
pub use mcp::{
    ListMcpUiResourcesRequest, ListMcpUiResourcesResult, McpUiCsp, McpUiResource,
    McpUiResourceMeta, McpUiResourceSummary, ReadMcpUiResourceRequest, ReadMcpUiResourceResult,
};
pub use ui::*;
mod assistant;
mod assistant_channel;
pub use assistant_channel::*;
mod assistant_debug;
pub use assistant_debug::*;
mod assistant_group;
pub use assistant_group::*;
mod memory;
mod model_management;
mod permission;
mod plugin;
mod product;
mod resource;
pub use assistant::*;
pub use id::{
    AssistantChannelId, AssistantConfirmationId, AssistantContactId, AssistantFileId,
    AssistantGroupId, AssistantId, AssistantMessageId,
};
mod sidebar;
mod skill;
pub use sidebar::{
    MoveSidebarItemRequest, ResetSidebarOrderRequest, SidebarOrderResult, SidebarPlacement,
};
mod schedule;
mod subscription;
pub use subscription::*;
mod snapshot;
mod software_version;

pub use id::{ScheduleExecutionId, ScheduleId, SubscriptionId};
pub use schedule::{
    CreateScheduleRequest, ListScheduleExecutionsRequest, ListScheduleExecutionsResult,
    ListSchedulesRequest, ListSchedulesResult, PreviewScheduleRequest, PreviewScheduleResult,
    ReadScheduleBackgroundOutputRequest, RunScheduleNowRequest, RunScheduleNowResult,
    ScheduleAction, ScheduleAgentResult, ScheduleBackgroundExit, ScheduleBackgroundTarget,
    ScheduleConfiguration, ScheduleDelivery, ScheduleExecution, ScheduleExecutionReason,
    ScheduleExecutionStatus, ScheduleExecutionSummary, ScheduleExecutionTarget, ScheduleOwner,
    ScheduleReportTarget, ScheduleResultFile, ScheduleRule, ScheduleScriptResult, ScheduleSettings,
    ScheduleSnapshot, ScheduleTarget, ScheduleWeekday, SetScheduleEnabledRequest,
    UpdateScheduleRequest,
};

pub use compatibility::{
    CLIENT_VERSION_HEADER, ClientCompatibility, MIN_COMPATIBLE_VERSION_HEADER,
    RuntimeCompatibilityError, RuntimeCompatibilityErrorCode, check_compatibility,
};

pub use background::{
    BackgroundRunStatus, BackgroundRunSummary, ListBackgroundRunsRequest, ListBackgroundRunsResult,
    ReadBackgroundOutputRequest, ReadBackgroundOutputResult, StopBackgroundRunRequest,
    StopBackgroundRunResult,
};

pub use software_version::parse_software_version;

/// 当前软件发布版本；与 Host、Desktop 和随包 Web 同源。
pub const SOFTWARE_VERSION: &str = env!("CARGO_PKG_VERSION");
/// 当前发布要求的应用协议最低兼容软件版本，不表达数据库格式。
pub const MIN_COMPATIBLE_VERSION: &str = env!("EZ_ASSISTANT_MIN_COMPATIBLE_VERSION");

pub use host_registration::{
    HostNetworkState, HostRegistrationCommand, HostRegistrationDevice, HostRegistrationIntent,
    HostRegistrationState, HostRegistrationStatus,
};

pub use host_access::{
    DesktopUpdateContext, HostAccessCommand, HostAccessConfiguration, HostAccessScheme,
    HostAccessStatus, HostIdentityKind, HostListenerState, HostLoginRequest, HostLoginResult,
    HostLogoutResult, HostMode, HostOrganization, HostOrganizationSelection,
    HostOrganizationSwitchRequest, HostOrganizationSwitchResult, HostPasswordRequest,
    HostUserIdentity,
};

pub use command::{
    ArchiveSessionRequest, ArchiveSessionResult, CancelChildTaskRequest, CancelChildTaskResult,
    CancelQueuedInputRequest, CancelQueuedInputResult, CancelRunRequest, CancelRunResult,
    CancelSessionCompactionRequest, CancelSessionCompactionResult, ClearGoalRequest,
    ClearGoalResult, ClearSessionRequest, ClearSessionResult, ClearWorkPlanRequest,
    ClearWorkPlanResult, CompactSessionOutcome, CompactSessionRequest, CompactSessionResult,
    ConnectionValidationFailure, ConnectionValidationFailureKind, ConnectionValidationOutcome,
    ContextPage, ContextPageRequest, CreatePinnedMemoryRequest, CreateSessionRequest,
    CreateSessionResult, DecideApprovalRequest, DecideApprovalResult, DeletePinnedMemoryRequest,
    DeleteSessionImpact, DeleteSessionRequest, DeleteSessionResult, ForkSessionRequest,
    ForkSessionResult, GenerateSessionTitleRequest, GenerateSessionTitleResult,
    GetAttachmentRequest, GetAttachmentResult, GetChildTaskRequest, GetChildTaskResult,
    GetConfigStatusRequest, GetConfigStatusResult, GetMemoryCapabilitiesRequest,
    GetMemoryCapabilitiesResult, GetPermissionDocumentRequest, GetPermissionDocumentResult,
    GetPersonaRequest, GetPersonaResult, GetRunRequest, GetRunResult,
    GetSessionMaterializationRequest, GetSessionMaterializationResult, GetSessionRequest,
    GetSessionResult, GetSkillDetailRequest, GetSkillDetailResult, GetSystemContextRequest,
    GetSystemContextResult, GetUserMessageEditRequest, GetUserMessageEditResult,
    GetWorkspaceRequest, GetWorkspaceResult, InputDelivery, InterveneQueuedInputRequest,
    InterventionNotExecuted, ListArtifactsRequest, ListArtifactsResult, ListAttachmentsRequest,
    ListAttachmentsResult, ListChildTasksRequest, ListChildTasksResult,
    ListPendingApprovalsRequest, ListPendingApprovalsResult, ListPinnedMemoriesRequest,
    ListPinnedMemoriesResult, ListRunsRequest, ListRunsResult, ListSessionsRequest,
    ListSessionsResult, ListSkillsRequest, ListSkillsResult, ListWorkspacesRequest,
    ListWorkspacesResult, PinnedMemoryMutationResult, PrepareDeleteSessionRequest,
    PrepareDeleteSessionResult, ReenterFromUserMessageRequest, ReenterFromUserMessageResult,
    RegisterWorkspaceRequest, RegisterWorkspaceResult, ReloadConfigRequest, ReloadConfigResult,
    ReloadControllerPermissionsRequest, ReloadControllerPermissionsResult,
    ReloadPermissionsRequest, ReloadPermissionsResult, RemoveWorkspaceRequest,
    RemoveWorkspaceResult, RenameSessionRequest, RenameSessionResult,
    ReplacePermissionDocumentRequest, ReplacePermissionDocumentResult, RestoreSessionRequest,
    RestoreSessionResult, RestoreWorkspaceRequest, RestoreWorkspaceResult, ResumeGoalRequest,
    ResumeGoalResult, ResumeSessionRequest, ResumeSessionResult, RetryRunRequest, RetryRunResult,
    RuntimeCommand, RuntimeCommandResult, SecretValue, SessionHistoryCleanupStatus,
    SetAuxiliaryVisionModelRequest, SetDefaultModelRequest, SetMessageFeedbackRequest,
    SetMessageFeedbackResult, SetPersonaRequest, SetPersonaResult, SetSessionApprovalModeRequest,
    SetSessionApprovalModeResult, SetSessionModelRequest, SetSessionModelResult,
    SetSessionPinnedRequest, SetSessionPinnedResult, SetSessionReasoningEffortRequest,
    SetSessionReasoningEffortResult, SetSessionVariantRequest, SetSessionVariantResult,
    SetSkillEnabledRequest, SetSkillEnabledResult, ShutdownRuntimeRequest, ShutdownRuntimeResult,
    StopGoalRequest, StopGoalResult, SubmitInputMode, SubmitInputRequest, SubmitInputResult,
    TestProviderConnectionRequest, TestProviderConnectionResult, UpdatePinnedMemoryRequest,
    UpdateWorkspaceRequest, UpdateWorkspaceResult, UploadAttachmentResult,
    UserMessageEditBlockedReason, UserMessageEditPreparation, UserMessageMcpEdit,
    UserMessageSkillEdit, ValidateModelConnectionRequest, ValidateModelConnectionResult,
};
pub use config::{
    ConfigurationIssue, ConfigurationIssueCode, ConfigurationState, ConfigurationStatus,
};
pub use custom_agent::{
    AgentCapabilityReference, AgentDependencySnapshot, AgentDependencyStatus, CustomAgentConfig,
    CustomAgentListSnapshot, CustomAgentSelection, CustomAgentSnapshot, CustomAgentSource,
    DeletePersonalAgentRequest, DeletedPersonalAgentResult, PrepareCustomAgentRequest,
    PreparedCustomAgentSnapshot, SavePersonalAgentRequest,
};
pub use device_gateway::{
    AsrConfigurationSnapshot, AsrProfileSnapshot, AssignDeviceRequest,
    CloseDevicePairingWindowRequest, ConfirmDevicePairingRequest, ConnectDiscoveredDeviceRequest,
    DeleteSpeechProfileRequest, DeviceCapabilitiesSnapshot, DeviceConnectionSnapshot,
    DeviceConsoleModeSnapshot, DeviceConsoleSnapshot, DeviceGatewayCommand,
    DeviceGatewayCommandResult, DeviceGatewayEvent, DeviceGatewayMutationResult,
    DeviceGatewaySnapshot, DeviceLifecycleSnapshot, DevicePairingModeSnapshot,
    DevicePairingWindowSnapshot, DeviceSpeechServicesSnapshot, DeviceSummarySnapshot,
    DiscoveredDeviceSnapshot, GetDeviceGatewaySnapshotRequest, GetSpeechConfigurationRequest,
    OpenDevicePairingWindowRequest, PendingDevicePairingSnapshot, RejectDevicePairingRequest,
    RenameDeviceRequest, RevokeDeviceRequest, SaveAsrProfileRequest, SaveTtsProfileRequest,
    SetActiveSpeechProfileRequest, SetDeviceAccessEnabledRequest, SpeechCapabilityKind,
    SpeechConfigurationSnapshot, SpeechProviderKind, SpeechServiceStatusSnapshot,
    TestAsrConfigurationRequest, TestAsrConfigurationResult, TestTtsConfigurationRequest,
    TestTtsConfigurationResult, TtsConfigurationSnapshot, TtsProfileSnapshot,
    UpdateAsrConfigurationInput, UpdateSpeechConfigurationRequest, UpdateSpeechConfigurationResult,
    UpdateTtsConfigurationInput,
};
pub use error::{ModelFailureKind, RuntimeErrorCode, RuntimeErrorInfo};
pub use event::{
    ChildTaskEvent, RuntimeEvent, RuntimeEventEnvelope, SessionCompactionFinishedOutcome,
    SessionTitleGenerationFinishedOutcome,
};
pub use host::{
    RuntimeHostCapabilities, RuntimeHostFeature, RuntimeHostHealth, RuntimeHostHealthStatus,
    RuntimeHostStartupError, RuntimeHostStartupProgress, RuntimeHostStartupStage,
};
pub use id::{
    ApprovalId, AttachmentId, ChildTaskId, DeleteConfirmationToken, DeviceId, GoalId,
    IdempotencyKey, IdentifierError, InputId, McpServerKey, McpServerKeyError, MessageId, PartId,
    ProviderInstanceId, ResourceRefId, RunId, SessionId, TodoItemId, ToolCallId, WorkspaceId,
};
pub use materialization::{
    SessionMaterializationAttachment, SessionMaterializationManifest, SessionMaterializationResult,
};
pub use mcp::{
    AcceptedSessionCommand, CancelMcpServerTestRequest, CancelMcpServerTestResult,
    GetMcpConfigurationRequest, GetMcpConfigurationResult, ListMcpServerOptionsRequest,
    ListMcpServerOptionsResult, McpConfigurationMutation, McpConfigurationSnapshot,
    McpConnectionTestOutcome, McpConnectionTestStage, McpDiagnosticCode, McpDiagnosticSnapshot,
    McpFieldChange, McpImportPreviewEntry, McpManagedConfigurationSnapshot,
    McpManagedServerTestDraft, McpRefreshControlResultSnapshot, McpRefreshOutcome, McpSecretChange,
    McpSelectionTagSnapshot, McpServerDraft, McpServerOptionSnapshot, McpServerOptionsContext,
    McpServerRefreshOutcome, McpServerRefreshResultSnapshot, McpServerRuntimeState,
    McpServerSnapshot, McpServerSource, McpServerTarget, McpServerTransportDraft, McpToolIdentity,
    McpTransportKind, MutateMcpConfigurationRequest, MutateMcpConfigurationResult,
    PermissionMcpMatcher, PermissionMcpServerMatch, PermissionMcpToolMatch,
    PreviewMcpImportRequest, PreviewMcpImportResult, QueuedSessionCommandSnapshot,
    QueuedSessionItemSnapshot, RefreshMcpServerRequest, SessionCommand, SessionCommandQueueState,
    SubmitSessionCommandRequest, SubmitSessionCommandResult, TestMcpServerRequest,
    TestMcpServerResult,
};
pub use memory::{
    MemoryAttributeValue, MemoryCapabilities, PersonaSnapshot, PinnedMemoryCollectionSnapshot,
    PinnedMemoryCreatedBy, PinnedMemorySnapshot, SystemContextSnapshot,
};
pub use permission::{
    CreatePermissionGrantRequest, CreatePermissionGrantResult, ListMcpAlwaysGrantsRequest,
    ListMcpAlwaysGrantsResult, ListPermissionGrantsRequest, ListPermissionGrantsResult,
    McpAlwaysGrantSnapshot, PermissionCommandMatch, PermissionDocumentDraft,
    PermissionDocumentRevision, PermissionDocumentScope, PermissionDocumentSnapshot,
    PermissionFileMatcher, PermissionFileOperationDefinition, PermissionGeneralMatcher,
    PermissionGrantSnapshot, PermissionPathMatch, PermissionProcessModeDefinition,
    PermissionRuleDefinition, PermissionRuleEffect, PermissionRuleMatcher, PermissionShellMatcher,
    RevokeMcpAlwaysGrantRequest, RevokeMcpAlwaysGrantResult, RevokePermissionGrantRequest,
    RevokePermissionGrantResult,
};
pub use plugin::{
    BeginPluginInstallRequest, InstalledPluginSnapshot, MutatePluginSettingsRequest,
    MutatePluginSettingsResult, PluginArchiveFormat, PluginCategory, PluginConfigFileSnapshot,
    PluginConfigFilesSnapshot, PluginConfigurationFieldSnapshot, PluginListSnapshot,
    PluginMarketEntry, PluginMarketSnapshot, PluginMarketSource, PluginMarketVersion,
    PluginOperationKind, PluginOperationRequest, PluginOperationSnapshot, PluginOperationStatus,
    PluginPackageOrigin, PluginPackageSelection, PluginPackageState, PluginPlatform,
    PluginSettingsMutation, PluginSoftwareFieldSnapshot, PluginUiEntrySummary, PluginUiSummary,
    ResolvePluginPackageRequest, UninstallPluginRequest,
};
pub use product::{
    ApplicationCapabilities, ApplicationSnapshot, ApprovalQueueSnapshot, AssistantMessageSnapshot,
    AssistantSegment, AuxiliaryUsageSnapshot, ChildTaskTreeItemSnapshot, ChildTaskUsageSnapshot,
    ChildTaskViewSnapshot, ComposerCapabilitiesSnapshot, ContextManagementModeSnapshot,
    ContextUsageAccuracy, ContextUsageSnapshot, ConversationFileReference, ConversationHistoryHit,
    ConversationHistoryMatchKind, ConversationHistoryScope, ConversationInputSourceSnapshot,
    ConversationItem, ConversationMessagePreview, ConversationNavigationItem,
    ConversationNavigationPage, ConversationOwner, ConversationPage, GetApplicationSnapshotRequest,
    GetApplicationSnapshotResult, GetChildTaskViewRequest, GetChildTaskViewResult,
    GetConversationMessagePreviewRequest, GetConversationMessagePreviewResult,
    GetConversationPageAroundMessageRequest, GetConversationPageAroundMessageResult,
    GetConversationPageAroundRunRequest, GetConversationPageAroundRunResult,
    GetConversationRecallWindowRequest, GetConversationRecallWindowResult, GetSessionViewRequest,
    GetSessionViewResult, GetToolDetailRequest, GetToolDetailResult, GoalBudgetSnapshot,
    GoalPauseReasonSnapshot, GoalSnapshot, GoalStateSnapshot, ImageHandlingMode,
    ImageInspectionDetailSnapshot, InputModalitySnapshot, InternalContextPartSnapshot,
    InterruptRunRequest, InterruptRunResult, ListConversationNavigationRequest,
    ListConversationNavigationResult, ListConversationPageRequest, ListConversationPageResult,
    MessageFeedback, ObservedSnapshot, OutputPreferenceSnapshot, PrioritizeQueuedInputRequest,
    PrioritizeQueuedInputResult, QueueExecutionState, QueueSnapshot, QueuedInputSnapshot,
    QuotedTextSnapshot, QuotedTextSourceRoleSnapshot, ReasoningEffortOptionSnapshot,
    ReasoningPartSnapshot, ReasoningSource, RecallNavigationTarget, RecallToolDetailFailure,
    RecallToolDetailItem, RecallToolDetailSnapshot, RejectApprovalAndStopRunRequest,
    RejectApprovalAndStopRunResult, ResumeQueuedInputRequest, ResumeQueuedInputResult,
    SearchConversationHistoryRequest, SearchConversationHistoryResult, SessionGroup,
    SessionGroupRequest, SessionGroupSnapshot, SessionUsageSnapshot, SessionViewSnapshot,
    SessionWorkspaceSnapshot, TodoItemStatusSnapshot, ToolDetailSnapshot, ToolEventSnapshot,
    ToolFileReference, ToolFileResourceOrigin, ToolFileResourceState, ToolInputProjection,
    ToolInputSnapshot, UsageTotals, UserMessageSnapshot, WorkPlanItemSnapshot, WorkPlanSnapshot,
};
pub use resource::{
    HostFileEntry, HostFileRequest, ListHostFilesRequest, ListHostFilesResult,
    ListSessionResourceFilesRequest, ListSessionResourceFilesResult,
    PreviewSessionResourceFileRequest, PreviewSessionResourceFileResult, SessionArtifact,
    SessionResourceEntry, SessionResourceEntryKind, SessionResourceEntryState,
    SessionResourceFileInfo, SessionResourceLocator, SessionResourcePreviewKind,
    SessionResourceRoot,
};
pub use skill::{
    ActiveSkillSnapshot, SkillActivationTagSnapshot, SkillActivationTriggerSnapshot,
    SkillDetailSnapshot, SkillDiagnosticSeveritySnapshot, SkillDiagnosticSnapshot,
    SkillHealthSnapshot, SkillManagementSnapshot, SkillSourceSnapshot, SkillSummarySnapshot,
};
pub use snapshot::{
    AgentVariant, ApprovalDecision, ApprovalMode, ApprovalSnapshot, ApprovalStatus,
    AttachmentState, AttachmentSummary, ChildTaskSnapshot, ChildTaskStatus,
    ControllerAvailabilitySnapshot, GuardrailKind, GuardrailMode, ModelRequestStatus,
    PcOutputHostingSnapshot, PermissionDiagnostic, PermissionDiagnosticCode, PermissionFileStatus,
    PermissionFileSummary, PermissionScope, ReasoningEffortKey, RunSnapshot, RunStatus,
    RuntimeLifecycle, SessionCompactionReasonSnapshot, SessionCompactionSnapshot,
    SessionCompactionTriggerSnapshot, SessionLifecycle, SessionListFilter, SessionProxySnapshot,
    SessionRoleSnapshot, SessionSummary, SessionTitleGenerationSnapshot,
    SessionTitleGenerationTriggerSnapshot, SessionTitleOrigin, TokenUsageSnapshot,
    ToolActivitySnapshot, ToolActivityStatus, ToolApprovalSubject, ToolOutputChannel,
    WorkspaceLifecycle, WorkspaceSummary,
};

mod user_terminal;
pub use user_terminal::{
    AgentShellSettings, ShellCatalogEntry, ShellKind, UserTerminalControl, UserTerminalNotice,
    UserTerminalShellEntry, UserTerminalSize, UserTerminalSource,
};

pub use model_management::{
    CreateProviderRequest, DiscoveredModel, GetModelConfigurationRequest, GetModelSettingsRequest,
    ListFixedModelConfigsRequest, ListProvidersRequest, ModelCatalogDiagnosticCode,
    ModelConfigOrigin, ModelConfigurationDetail, ModelConfigurationSource,
    ModelConfigurationSummary, ModelDiscoveryFormat, ModelFeatureSupport, ModelFixedConfig,
    ModelManagementStatus, ModelParameters, ModelReasoningMode, ModelSelection,
    ModelSelectionSource, ModelSettings, ModelTokenLimit, ModelToolChoiceSupport,
    ModelToolImageProjection, ProviderConnection, ProviderCredentialChange,
    ProviderModelCatalogSnapshot, ProviderProtocolPreference, ProviderRequest,
    ProviderSessionUsage, ProviderSummary, ProviderType, ProviderUsage,
    SaveModelFixedConfigRequest, UnavailableOrganizationModel, UpdateProviderRequest,
};

pub use feedback::{
    AnswerFeedbackRequest, CancelFeedbackRequest, FeedbackAnswer, FeedbackMode, FeedbackOption,
    FeedbackQuestion, FeedbackRequestSnapshot, FeedbackStatus, ListFeedbackRequestsRequest,
};

pub use feedback_center::{
    FeedbackClientEnvironment, FeedbackClientKind, FeedbackContent, FeedbackEnvironment,
    FeedbackFailure, FeedbackResponse, FeedbackSource, FeedbackSupport, FeedbackTarget,
    FeedbackTargetKind, GetSubmittedFeedbackRequest, ListSubmittedFeedbackRequest,
    SubmitFeedbackRequest, SubmittedFeedback, SubmittedFeedbackPage, SubmittedFeedbackStatus,
    SubmittedFeedbackSummary,
};

mod desktop_view;
pub use desktop_view::{DesktopDisplay, DesktopInput, DesktopInputFrame, DesktopViewOpenRequest};
