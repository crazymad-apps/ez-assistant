//! 异步存储客户端与阻塞存储线程之间的类型化命令。

use assistant_protocol::{ChildTaskId, InputId, RunId, SessionId};
use assistant_runtime::{
    AcceptedInput, AcceptedStoredSessionCommand, ApprovalModeChange, ArchiveChange, ChildTaskStart,
    ChildToolExecutionStart, CompletedChildToolExchange, CompletedToolExchange, ContextReplacement,
    ContextReplacementResult, ConversationMessageLocationRequest, ConversationNavigationRequest,
    ConversationRawWindowRequest, ConversationRewrite, ConversationSearchPage,
    ConversationSearchRequest, ConversationWindowRequest, DeviceNameChange, DeviceRevocation,
    DeviceRevocationResult, GoalClear, GoalHeldInputResume, GoalHeldInputResumeResult, GoalStop,
    GoalStopResult, MemoryContextSnapshot, MessageFeedbackChange, ModelChange, NewAttachmentUpload,
    NewPairedDevice, NewStoredChildTask, NewStoredInput, NewStoredRunAttempt, NewStoredSession,
    NewStoredSessionCommand, NewStoredSessionMaterialization, NewWorkspaceRegistration,
    PairedDevice, PcOutputHostingChange, PendingChildToolExchange, PendingToolExchange,
    PermissionFileLoad, PermissionFileRevision, PermissionFileScope, PersonaMutation,
    PersonaSnapshot, PinnedMemoryMutation, PinnedMemoryMutationResult, QueuePriorityChange,
    ReasoningEffortChange, RecoveredRuntime, RewriteResult, SessionCommandCommit, SessionDeletion,
    SessionFork, SessionHistoryClear, SessionHistoryClearResult, SessionHistoryCompactionFinish,
    SessionHistoryCompactionPreparation, SessionHistoryCompactionPreparationResult,
    SessionPinnedChange, SessionProxyChange, SessionTitleChange, SessionTitleGenerationCommit,
    SessionTitleGenerationCommitResult, SkillNameState, SkillNameStateChange, StoreError,
    StoredAttachment, StoredChildTask, StoredChildTaskSettlement,
    StoredConversationMessageLocation, StoredConversationNavigation, StoredConversationRawWindow,
    StoredConversationWindow, StoredMcpAlwaysGrant, StoredMessageFeedback, StoredPermissionGrant,
    StoredRun,
    StoredRunContinuation, StoredRunContinuationResult, StoredRunSettlement,
    StoredRunSettlementResult, StoredSession, StoredSessionCommand, StoredSessionFork,
    StoredSessionMaterialization, StoredSessionUsage, StoredTerminalRunInputReconciliation,
    StoredWorkPlan, StoredWorkspace, ToolExecutionStart, UserMessageCommit, VariantChange,
    WorkPlanClear, WorkPlanMutation, WorkPlanMutationResult, WorkspaceRemoval,
    WorkspaceRestoration, WorkspaceUpdate,
};
use tokio::sync::oneshot;

/// 异步 RuntimeStore 到单一阻塞 StorageEngine 的类型化调用集合。
///
/// 每个变体只携带业务参数和一次性回复通道；命令按 mpsc 接收顺序在同一线程执行，
/// 因此不得在调用方假设并行数据库事务或另存一份存储状态。
pub(super) enum Command {
    NextScheduleMaintenance {
        after: Option<String>,
        reply: oneshot::Sender<
            Result<Option<(String, assistant_runtime::ScheduleMaintenance)>, StoreError>,
        >,
    },
    MarkScheduleDeleting {
        id: assistant_protocol::ScheduleId,
        reply: oneshot::Sender<Result<bool, StoreError>>,
    },
    RetireLegacyController {
        id: assistant_protocol::SessionId,
        reply: oneshot::Sender<Result<bool, StoreError>>,
    },
    DropScheduleReportTarget {
        id: assistant_protocol::ScheduleExecutionId,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    InvalidateScheduleTargets {
        target: assistant_protocol::ScheduleReportTarget,
        reply: oneshot::Sender<Result<u32, StoreError>>,
    },
    ArchiveScheduleResult {
        id: assistant_protocol::ScheduleExecutionId,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    CommitScheduleReport {
        commit: assistant_runtime::ScheduleReportCommit,
        reply: oneshot::Sender<Result<Option<assistant_runtime::AcceptedInput>, StoreError>>,
    },
    FinishScheduleResult {
        id: assistant_protocol::ScheduleExecutionId,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    ResolveScheduleFile {
        id: assistant_protocol::ScheduleExecutionId,
        file_id: String,
        reply: oneshot::Sender<Result<Option<assistant_runtime::ResolvedScheduleFile>, StoreError>>,
    },
    NextScheduleDue {
        reply: oneshot::Sender<Result<Option<assistant_runtime::StoredSchedule>, StoreError>>,
    },
    AdmitSchedule {
        command: assistant_runtime::ScheduleAdmission,
        reply: oneshot::Sender<Result<assistant_runtime::ScheduleAdmitted, StoreError>>,
    },
    SettleScheduleExecution {
        settlement: assistant_runtime::ScheduleSettlement,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    RecoverScheduleExecutions {
        now: i64,
        cleanup_verified: bool,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    GetScheduleExecution {
        id: assistant_protocol::ScheduleExecutionId,
        reply: oneshot::Sender<Result<Option<assistant_protocol::ScheduleExecution>, StoreError>>,
    },
    ListScheduleExecutions {
        id: assistant_protocol::ScheduleId,
        offset: u32,
        limit: u32,
        reply: oneshot::Sender<
            Result<Option<assistant_protocol::ListScheduleExecutionsResult>, StoreError>,
        >,
    },
    ListSchedules {
        offset: u32,
        limit: u32,
        owner: Option<assistant_protocol::ScheduleOwner>,
        reply: oneshot::Sender<Result<assistant_runtime::StoredSchedulePage, StoreError>>,
    },
    GetSchedule {
        id: assistant_protocol::ScheduleId,
        reply: oneshot::Sender<Result<Option<assistant_runtime::StoredSchedule>, StoreError>>,
    },
    InsertSchedule {
        schedule: assistant_runtime::StoredSchedule,
        reply: oneshot::Sender<Result<bool, StoreError>>,
    },
    ReplaceSchedule {
        schedule: assistant_runtime::StoredSchedule,
        reply: oneshot::Sender<Result<bool, StoreError>>,
    },
    DeleteSchedule {
        id: assistant_protocol::ScheduleId,
        reply: oneshot::Sender<Result<bool, StoreError>>,
    },
    PublishMessageCard {
        card: assistant_runtime::NewMessageCard,
        reply: oneshot::Sender<Result<assistant_runtime::StoredMessageCard, StoreError>>,
    },
    ListMessageCards {
        request: assistant_protocol::ListMessageCardsRequest,
        reply: oneshot::Sender<Result<assistant_protocol::ListMessageCardsResult, StoreError>>,
    },
    GetMessageCard {
        owner: assistant_protocol::ConversationOwner,
        card_id: String,
        reply: oneshot::Sender<Result<Option<assistant_runtime::StoredMessageCard>, StoreError>>,
    },
    SaveMessageCardSnapshot {
        write: assistant_runtime::MessageCardSnapshotWrite,
        reply:
            oneshot::Sender<Result<assistant_protocol::SaveMessageCardSnapshotResult, StoreError>>,
    },
    LoadConversationHistory {
        owner: assistant_protocol::ConversationOwner,
        reply: oneshot::Sender<Result<assistant_runtime::StoredConversationHistory, StoreError>>,
    },
    LoadFeedback {
        session_id: SessionId,
        reply:
            oneshot::Sender<Result<Vec<assistant_protocol::FeedbackRequestSnapshot>, StoreError>>,
    },
    MutateFeedback {
        mutation: assistant_runtime::FeedbackMutation,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    ListCustomAgents {
        reply: oneshot::Sender<Result<Vec<assistant_runtime::StoredCustomAgent>, StoreError>>,
    },
    MutateCustomAgent {
        mutation: assistant_runtime::CustomAgentMutation,
        reply: oneshot::Sender<Result<Option<assistant_runtime::StoredCustomAgent>, StoreError>>,
    },
    BindPluginOrganization {
        key: crate::access::enterprise::UserKey,
        legacy_home: bool,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    ListPlugins {
        reply: oneshot::Sender<Result<Vec<assistant_runtime::StoredPlugin>, StoreError>>,
    },
    ChangePluginSettings {
        change: assistant_runtime::PluginSettingsChange,
        reply: oneshot::Sender<Result<assistant_runtime::StoredPlugin, StoreError>>,
    },
    ListPluginOperations {
        reply: oneshot::Sender<Result<Vec<assistant_runtime::StoredPluginOperation>, StoreError>>,
    },
    AcceptPluginOperation {
        operation: assistant_runtime::StoredPluginOperation,
        reply: oneshot::Sender<Result<assistant_runtime::StoredPluginOperation, StoreError>>,
    },
    AdvancePluginOperation {
        update: assistant_runtime::PluginOperationUpdate,
        reply: oneshot::Sender<Result<assistant_runtime::StoredPluginOperation, StoreError>>,
    },
    LoadDefaultAgentShell {
        reply: oneshot::Sender<Result<Option<assistant_protocol::ShellKind>, StoreError>>,
    },
    SaveDefaultAgentShell {
        kind: assistant_protocol::ShellKind,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    LoadProviders {
        reply: oneshot::Sender<Result<Vec<assistant_runtime::StoredProvider>, StoreError>>,
    },
    PutProvider {
        provider: assistant_runtime::StoredProvider,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    ReplaceProviderModelCatalog {
        replacement: assistant_runtime::ProviderModelCatalogReplacement,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    RemoveProvider {
        id: assistant_protocol::ProviderInstanceId,
        reply: oneshot::Sender<Result<assistant_protocol::ProviderUsage, StoreError>>,
    },
    ProviderUsage {
        id: assistant_protocol::ProviderInstanceId,
        reply: oneshot::Sender<Result<assistant_protocol::ProviderUsage, StoreError>>,
    },
    LoadModelSettings {
        reply: oneshot::Sender<Result<assistant_protocol::ModelSettings, StoreError>>,
    },
    SaveModelSettings {
        settings: assistant_protocol::ModelSettings,
        server_history_key: Option<String>,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    InvalidateServerHistoryBindings {
        key: String,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    GetModelFixedConfig {
        selection: assistant_protocol::ModelSelection,
        reply: oneshot::Sender<Result<Option<assistant_protocol::ModelFixedConfig>, StoreError>>,
    },
    ListModelFixedConfigs {
        id: assistant_protocol::ProviderInstanceId,
        offset: u32,
        limit: u32,
        reply: oneshot::Sender<Result<Vec<assistant_protocol::ModelFixedConfig>, StoreError>>,
    },
    PutModelFixedConfig {
        config: assistant_protocol::ModelFixedConfig,
        server_history_key: Option<assistant_runtime::FixedModelHistoryInvalidation>,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    ResetModelFixedConfig {
        selection: assistant_protocol::ModelSelection,
        server_history_key: Option<assistant_runtime::FixedModelHistoryInvalidation>,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },

    #[cfg(test)]
    PanicForTest {
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    SearchConversationTitles {
        request: ConversationSearchRequest,
        reply: oneshot::Sender<
            Result<ConversationSearchPage<assistant_protocol::ConversationHistoryHit>, StoreError>,
        >,
    },
    LoadRuntimeGlobals {
        reply: oneshot::Sender<Result<RecoveredRuntime, StoreError>>,
    },
    PrepareSessionExecution {
        session_id: SessionId,
        reply: oneshot::Sender<Result<assistant_runtime::LoadedSession, StoreError>>,
    },
    LoadSessionEnvironment {
        session_id: SessionId,
        reply: oneshot::Sender<Result<assistant_runtime::SessionExecutionEnvironment, StoreError>>,
    },
    LoadSessionState {
        session_id: SessionId,
        reply: oneshot::Sender<Result<assistant_runtime::LoadedSession, StoreError>>,
    },
    MoveSidebarItem {
        request: assistant_protocol::MoveSidebarItemRequest,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    ResetSidebarOrder {
        request: assistant_protocol::ResetSidebarOrderRequest,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    QueryWorkspaces {
        request: assistant_protocol::ListWorkspacesRequest,
        reply: oneshot::Sender<Result<assistant_runtime::WorkspacePage, StoreError>>,
    },
    QuerySidebar {
        request: assistant_protocol::GetApplicationSnapshotRequest,
        reply: oneshot::Sender<Result<assistant_runtime::SidebarSnapshot, StoreError>>,
    },
    QuerySessionSummaries {
        query: assistant_runtime::SessionSummaryQuery,
        reply: oneshot::Sender<Result<Vec<assistant_protocol::SessionSummary>, StoreError>>,
    },
    QueuedInputIds {
        reply: oneshot::Sender<Result<Vec<InputId>, StoreError>>,
    },
    LoadRuntime {
        reply: oneshot::Sender<Result<RecoveredRuntime, StoreError>>,
    },
    RegisterPairedDevice {
        device: NewPairedDevice,
        reply: oneshot::Sender<Result<PairedDevice, StoreError>>,
    },
    RenameDevice {
        change: DeviceNameChange,
        reply: oneshot::Sender<Result<PairedDevice, StoreError>>,
    },
    RevokeDevice {
        change: DeviceRevocation,
        reply: oneshot::Sender<Result<DeviceRevocationResult, StoreError>>,
    },
    AssignDevice {
        change: assistant_runtime::DeviceAssignment,
        reply: oneshot::Sender<Result<PairedDevice, StoreError>>,
    },
    SetPcOutputHosting {
        change: PcOutputHostingChange,
        reply: oneshot::Sender<Result<bool, StoreError>>,
    },
    LoadMemoryContext {
        reply: oneshot::Sender<Result<MemoryContextSnapshot, StoreError>>,
    },
    ListSkillNameStates {
        reply: oneshot::Sender<Result<Vec<SkillNameState>, StoreError>>,
    },
    SetSkillEnabled {
        change: SkillNameStateChange,
        reply: oneshot::Sender<Result<SkillNameState, StoreError>>,
    },
    LoadWorkPlan {
        session_id: SessionId,
        reply: oneshot::Sender<Result<Option<StoredWorkPlan>, StoreError>>,
    },
    MutateWorkPlan {
        mutation: WorkPlanMutation,
        reply: oneshot::Sender<Result<WorkPlanMutationResult, StoreError>>,
    },
    ClearWorkPlan {
        clear: WorkPlanClear,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    GetPersona {
        reply: oneshot::Sender<Result<PersonaSnapshot, StoreError>>,
    },
    SetPersona {
        mutation: PersonaMutation,
        reply: oneshot::Sender<Result<PersonaSnapshot, StoreError>>,
    },
    AssistantGroups {
        lookup: assistant_runtime::GroupLookup,
        reply: oneshot::Sender<Result<Vec<assistant_runtime::StoredGroup>, StoreError>>,
    },
    SaveAssistantGroup {
        change: assistant_runtime::GroupChange,
        reply: oneshot::Sender<Result<Option<assistant_runtime::StoredGroup>, StoreError>>,
    },
    GroupMessages {
        read: assistant_runtime::GroupRead,
        reply: oneshot::Sender<Result<Vec<assistant_protocol::AssistantGroupMessage>, StoreError>>,
    },
    AppendGroupMessage {
        message: assistant_runtime::NewGroupMessage,
        reply: oneshot::Sender<Result<assistant_protocol::AssistantGroupMessage, StoreError>>,
    },
    SaveGroupFile {
        file: assistant_runtime::NewGroupFile,
        reply: oneshot::Sender<Result<assistant_protocol::AssistantChatFile, StoreError>>,
    },
    GetGroupFile {
        group_id: assistant_protocol::AssistantGroupId,
        file_id: assistant_protocol::AssistantFileId,
        reply: oneshot::Sender<Result<Option<assistant_runtime::StoredChatFile>, StoreError>>,
    },
    LinkGroupFile {
        link: assistant_runtime::GroupFileLink,
        reply: oneshot::Sender<Result<assistant_runtime::StoredAttachment, StoreError>>,
    },
    PendingGroupHandoffs {
        assistant_id: assistant_protocol::AssistantId,
        reply: oneshot::Sender<Result<Vec<assistant_runtime::PendingGroupHandoff>, StoreError>>,
    },
    RecordGroupHandoff {
        handoff: assistant_runtime::GroupHandoff,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    AssistantPeerSummaries {
        assistant_id: assistant_protocol::AssistantId,
        reply: oneshot::Sender<Result<Vec<assistant_protocol::AssistantDebugPeer>, StoreError>>,
    },
    AssistantPeerExchanges {
        query: assistant_runtime::PeerExchangeQuery,
        reply: oneshot::Sender<Result<Vec<assistant_protocol::AssistantPeerExchange>, StoreError>>,
    },
    AssistantMatters {
        query: assistant_runtime::MatterQuery,
        reply: oneshot::Sender<Result<Vec<assistant_runtime::StoredMatter>, StoreError>>,
    },
    SaveMatter {
        change: assistant_runtime::MatterChange,
        reply: oneshot::Sender<Result<assistant_runtime::StoredMatter, StoreError>>,
    },
    IdleWorkSessions {
        query: assistant_runtime::IdleWorkSessionQuery,
        reply: oneshot::Sender<Result<Vec<assistant_runtime::IdleWorkSession>, StoreError>>,
    },
    MatterDigestStates {
        reply: oneshot::Sender<Result<Vec<assistant_runtime::MatterDigestState>, StoreError>>,
    },
    CommitMatterDigest {
        commit: assistant_runtime::MatterDigestCommit,
        reply: oneshot::Sender<Result<Option<assistant_runtime::AcceptedInput>, StoreError>>,
    },
    Subscriptions {
        query: assistant_runtime::SubscriptionQuery,
        reply: oneshot::Sender<Result<Vec<assistant_runtime::SubscriptionState>, StoreError>>,
    },
    SaveSubscription {
        change: assistant_runtime::SubscriptionChange,
        reply: oneshot::Sender<Result<bool, StoreError>>,
    },
    AcceptSubscriptionEvent {
        event: assistant_runtime::NewSubscriptionEvent,
        reply: oneshot::Sender<Result<assistant_runtime::SubscriptionEventAdmission, StoreError>>,
    },
    PendingSubscriptionEvents {
        id: assistant_protocol::SubscriptionId,
        limit: u32,
        reply:
            oneshot::Sender<Result<Vec<assistant_runtime::PendingSubscriptionEvent>, StoreError>>,
    },
    CommitSubscriptionBatch {
        batch: assistant_runtime::SubscriptionBatch,
        reply: oneshot::Sender<Result<Option<assistant_runtime::AcceptedInput>, StoreError>>,
    },
    LoadPinnedCollection {
        scope: assistant_runtime::PinnedMemoryScope,
        reply: oneshot::Sender<Result<assistant_runtime::PinnedMemoryCollection, StoreError>>,
    },
    MutatePinnedMemory {
        scope: assistant_runtime::PinnedMemoryScope,
        mutation: PinnedMemoryMutation,
        reply: oneshot::Sender<Result<PinnedMemoryMutationResult, StoreError>>,
    },
    ClearPinnedMemories {
        scope: assistant_runtime::PinnedMemoryScope,
        reply: oneshot::Sender<Result<assistant_runtime::PinnedMemoryCollection, StoreError>>,
    },
    SubmitMemoryRequest {
        request: assistant_runtime::StoredMemoryRequest,
        reply: oneshot::Sender<Result<assistant_runtime::MemoryRequestSubmission, StoreError>>,
    },
    ListMemoryRequests {
        assistant_id: assistant_protocol::AssistantId,
        reply: oneshot::Sender<Result<Vec<assistant_runtime::StoredMemoryRequest>, StoreError>>,
    },
    ResolveMemoryRequest {
        assistant_id: assistant_protocol::AssistantId,
        request_id: String,
        resolution: assistant_runtime::MemoryRequestResolution,
        reply: oneshot::Sender<Result<Option<PinnedMemoryMutationResult>, StoreError>>,
    },
    RegisterWorkspace {
        registration: NewWorkspaceRegistration,
        reply: oneshot::Sender<Result<StoredWorkspace, StoreError>>,
    },
    UpdateWorkspace {
        update: WorkspaceUpdate,
        reply: oneshot::Sender<Result<StoredWorkspace, StoreError>>,
    },
    RemoveWorkspace {
        removal: WorkspaceRemoval,
        reply: oneshot::Sender<Result<StoredWorkspace, StoreError>>,
    },
    RestoreWorkspace {
        restoration: WorkspaceRestoration,
        reply: oneshot::Sender<Result<StoredWorkspace, StoreError>>,
    },
    UploadAttachment {
        upload: NewAttachmentUpload,
        reply: oneshot::Sender<Result<StoredAttachment, StoreError>>,
    },
    BrowseChat {
        assistant_id: assistant_protocol::AssistantId,
        browse: assistant_runtime::ChatBrowse,
        reply: oneshot::Sender<Result<assistant_runtime::ChatBrowseResult, StoreError>>,
    },
    ChatMessages {
        assistant_id: assistant_protocol::AssistantId,
        read: assistant_runtime::ChatRead,
        reply: oneshot::Sender<Result<Vec<assistant_protocol::AssistantChatMessage>, StoreError>>,
    },
    AppendChatMessage {
        message: assistant_runtime::NewChatMessage,
        reply: oneshot::Sender<Result<assistant_protocol::AssistantChatMessage, StoreError>>,
    },
    RecordChatHandoff {
        handoff: assistant_runtime::ChatHandoff,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    PendingChatDeliveries {
        assistant_id: assistant_protocol::AssistantId,
        reply: oneshot::Sender<Result<Vec<assistant_runtime::StoredChatDelivery>, StoreError>>,
    },
    UpdateChatDelivery {
        update: assistant_runtime::ChatDeliveryUpdate,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    RecoverChatDeliveries {
        reply: oneshot::Sender<Result<Vec<assistant_protocol::AssistantId>, StoreError>>,
    },
    AssistantChannels {
        reply: oneshot::Sender<Result<Vec<assistant_runtime::StoredAssistantChannel>, StoreError>>,
    },
    InsertAssistantChannel {
        channel: assistant_runtime::NewAssistantChannel,
        reply: oneshot::Sender<Result<assistant_runtime::StoredAssistantChannel, StoreError>>,
    },
    SetChannelOwner {
        channel_id: assistant_protocol::AssistantChannelId,
        owner: Option<assistant_runtime::ChannelOwnerBinding>,
        updated_at_ms: i64,
        reply:
            oneshot::Sender<Result<Option<assistant_runtime::StoredAssistantChannel>, StoreError>>,
    },
    SetChannelReception {
        channel_id: assistant_protocol::AssistantChannelId,
        reception: assistant_protocol::AssistantChannelReception,
        updated_at_ms: i64,
        reply:
            oneshot::Sender<Result<Option<assistant_runtime::StoredAssistantChannel>, StoreError>>,
    },
    SetGroupReception {
        contact_id: assistant_protocol::AssistantContactId,
        reception: assistant_protocol::AssistantChannelReception,
        updated_at_ms: i64,
        reply:
            oneshot::Sender<Result<Option<assistant_runtime::StoredAssistantContact>, StoreError>>,
    },
    UpsertAssistantContact {
        contact: assistant_runtime::NewAssistantContact,
        reply: oneshot::Sender<Result<assistant_runtime::StoredAssistantContact, StoreError>>,
    },
    AssistantContacts {
        assistant_id: assistant_protocol::AssistantId,
        reply: oneshot::Sender<Result<Vec<assistant_runtime::StoredAssistantContact>, StoreError>>,
    },
    SetAssistantChannelActivation {
        activation: assistant_runtime::ChannelActivation,
        reply:
            oneshot::Sender<Result<Option<assistant_runtime::StoredAssistantChannel>, StoreError>>,
    },
    SaveChatFile {
        request: assistant_runtime::NewChatFile,
        reply: oneshot::Sender<Result<assistant_protocol::AssistantChatFile, StoreError>>,
    },
    GetChatFile {
        assistant_id: assistant_protocol::AssistantId,
        file_id: assistant_protocol::AssistantFileId,
        reply: oneshot::Sender<Result<Option<assistant_runtime::StoredChatFile>, StoreError>>,
    },
    ImportSessionFiles {
        request: assistant_runtime::ImportSessionFiles,
        reply: oneshot::Sender<Result<Vec<StoredAttachment>, StoreError>>,
    },
    LinkChatFile {
        link: assistant_runtime::ChatFileLink,
        reply: oneshot::Sender<Result<assistant_runtime::StoredAttachment, StoreError>>,
    },
    AssistantDeletionScope {
        id: assistant_protocol::AssistantId,
        reply:
            oneshot::Sender<Result<Option<assistant_runtime::AssistantDeletionScope>, StoreError>>,
    },
    MarkAssistantDeleting {
        id: assistant_protocol::AssistantId,
        now: i64,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    FinishAssistantDeletion {
        id: assistant_protocol::AssistantId,
        reply: oneshot::Sender<Result<Vec<AcceptedInput>, StoreError>>,
    },
    SetAssistantAvatar {
        id: assistant_protocol::AssistantId,
        upload: assistant_runtime::StagedBlobUpload,
        now: i64,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    AssistantAvatar {
        id: assistant_protocol::AssistantId,
        reply:
            oneshot::Sender<Result<Option<assistant_runtime::StoredAssistantAvatar>, StoreError>>,
    },
    CollectUnusedBlobs,
    ExpireChatFiles {
        cutoff: i64,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    Assistants {
        lookup: assistant_runtime::AssistantLookup,
        reply: oneshot::Sender<Result<Vec<assistant_runtime::StoredAssistant>, StoreError>>,
    },
    UpdateAssistant {
        snapshot: assistant_protocol::AssistantSnapshot,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    PendingCapabilityBackfills {
        reply: oneshot::Sender<Result<Vec<assistant_protocol::AssistantId>, StoreError>>,
    },
    FinishCapabilityBackfill {
        id: assistant_protocol::AssistantId,
        capabilities: Option<assistant_protocol::AssistantCapabilities>,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    CreateSession {
        session: Box<NewStoredSession>,
        reply: oneshot::Sender<Result<StoredSession, StoreError>>,
    },
    MaterializeSession {
        materialization: Box<NewStoredSessionMaterialization>,
        reply: oneshot::Sender<Result<StoredSessionMaterialization, StoreError>>,
    },
    GetSessionMaterialization {
        key: assistant_protocol::IdempotencyKey,
        reply: oneshot::Sender<Result<Option<StoredSessionMaterialization>, StoreError>>,
    },
    ForkSession {
        fork: Box<SessionFork>,
        reply: oneshot::Sender<Result<StoredSessionFork, StoreError>>,
    },
    InspectSessionDeletion {
        session_id: SessionId,
        reply: oneshot::Sender<Result<assistant_protocol::DeleteSessionImpact, StoreError>>,
    },
    DeleteSession {
        deletion: SessionDeletion,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    ClearSessionHistory {
        clear: Box<SessionHistoryClear>,
        reply: oneshot::Sender<Result<SessionHistoryClearResult, StoreError>>,
    },
    PrepareSessionCompaction {
        preparation: SessionHistoryCompactionPreparation,
        reply: oneshot::Sender<Result<SessionHistoryCompactionPreparationResult, StoreError>>,
    },
    FinishSessionCompaction {
        finish: SessionHistoryCompactionFinish,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    CreateChildTask {
        task: NewStoredChildTask,
        reply: oneshot::Sender<Result<StoredChildTask, StoreError>>,
    },
    StartChildTask {
        start: ChildTaskStart,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    BeginChildToolExchange {
        pending: PendingChildToolExchange,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    MarkChildToolExecutionStarted {
        start: ChildToolExecutionStart,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    CompleteChildToolExchange {
        completed: CompletedChildToolExchange,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    SettleChildTask {
        settlement: StoredChildTaskSettlement,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    RequestChildTaskCancellation {
        session_id: SessionId,
        child_task_id: ChildTaskId,
        reply: oneshot::Sender<Result<StoredChildTask, StoreError>>,
    },
    LoadChildConversation {
        session_id: SessionId,
        child_task_id: ChildTaskId,
        reply: oneshot::Sender<Result<agent_types::ConversationSnapshot, StoreError>>,
    },
    ReplaceContext {
        replacement: ContextReplacement,
        reply: oneshot::Sender<Result<ContextReplacementResult, StoreError>>,
    },
    ClaimInput {
        run: StoredRun,
        goal_resume: Option<Box<GoalHeldInputResume>>,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    CheckConversationIdentity {
        session_id: SessionId,
        identity: assistant_runtime::NewConversationIdentity,
        reply: oneshot::Sender<Result<bool, StoreError>>,
    },
    LoadRunConversation {
        session_id: SessionId,
        run_id: RunId,
        reply: oneshot::Sender<Result<assistant_runtime::StoredConversationRawWindow, StoreError>>,
    },
    FindRequestAcceptance {
        session_id: SessionId,
        key: assistant_protocol::IdempotencyKey,
        reply:
            oneshot::Sender<Result<Option<assistant_runtime::StoredRequestAcceptance>, StoreError>>,
    },
    AcceptAssistantMessage {
        send: Box<assistant_runtime::PeerSend>,
        input: Option<Box<NewStoredInput>>,
        reply: oneshot::Sender<Result<assistant_runtime::PeerAdmission, StoreError>>,
    },
    AcceptInput {
        input: Box<NewStoredInput>,
        reply: oneshot::Sender<Result<AcceptedInput, StoreError>>,
    },
    AcceptInputBatch {
        inputs: Vec<NewStoredInput>,
        reply: oneshot::Sender<Result<Vec<AcceptedInput>, StoreError>>,
    },
    AcceptSessionControl {
        command: Box<NewStoredSessionCommand>,
        reply: oneshot::Sender<Result<AcceptedStoredSessionCommand, StoreError>>,
    },
    CancelQueuedInput {
        session_id: SessionId,
        input_id: InputId,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    PrioritizeQueuedInput {
        change: QueuePriorityChange,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    CreateRunAttempt {
        attempt: NewStoredRunAttempt,
        reply: oneshot::Sender<Result<StoredRun, StoreError>>,
    },
    CommitUserMessage {
        commit: UserMessageCommit,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    CommitSessionControl {
        commit: Box<SessionCommandCommit>,
        reply: oneshot::Sender<Result<StoredSessionCommand, StoreError>>,
    },
    BeginToolExchange {
        pending: PendingToolExchange,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    MarkToolExecutionStarted {
        start: ToolExecutionStart,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    CompleteToolExchange {
        completed: CompletedToolExchange,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    CommitRunContinuation {
        continuation: Box<StoredRunContinuation>,
        reply: oneshot::Sender<Result<StoredRunContinuationResult, StoreError>>,
    },
    SettleRun {
        settlement: Box<StoredRunSettlement>,
        reply: oneshot::Sender<Result<StoredRunSettlementResult, StoreError>>,
    },
    ReconcileTerminalRunInput {
        reconciliation: Box<StoredTerminalRunInputReconciliation>,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    StopGoal {
        stop: GoalStop,
        reply: oneshot::Sender<Result<GoalStopResult, StoreError>>,
    },
    ClearGoal {
        clear: GoalClear,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    ResumeGoalWithHeldInput {
        resume: GoalHeldInputResume,
        reply: oneshot::Sender<Result<GoalHeldInputResumeResult, StoreError>>,
    },
    LoadExecutionWindow {
        session_id: SessionId,
        reply: oneshot::Sender<Result<assistant_runtime::ExecutionWindow, StoreError>>,
    },
    LoadConversation {
        session_id: SessionId,
        reply: oneshot::Sender<Result<agent_types::ConversationSnapshot, StoreError>>,
    },
    GetConversationUsage {
        owner: assistant_protocol::ConversationOwner,
        reply: oneshot::Sender<Result<assistant_runtime::StoredConversationUsage, StoreError>>,
    },
    GetSessionUsage {
        session_id: SessionId,
        reply: oneshot::Sender<Result<StoredSessionUsage, StoreError>>,
    },
    LoadConversationWindow {
        request: ConversationWindowRequest,
        reply: oneshot::Sender<Result<StoredConversationWindow, StoreError>>,
    },
    ReadConversationNavigation {
        request: ConversationNavigationRequest,
        reply: oneshot::Sender<Result<StoredConversationNavigation, StoreError>>,
    },
    LoadConversationRawWindow {
        request: ConversationRawWindowRequest,
        reply: oneshot::Sender<Result<StoredConversationRawWindow, StoreError>>,
    },
    LocateConversationMessage {
        request: ConversationMessageLocationRequest,
        reply: oneshot::Sender<Result<Option<StoredConversationMessageLocation>, StoreError>>,
    },
    SearchConversations {
        request: ConversationSearchRequest,
        reply: oneshot::Sender<Result<ConversationSearchPage, StoreError>>,
    },
    SetSessionArchive {
        change: ArchiveChange,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    SetSessionProxy {
        change: SessionProxyChange,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    RenameSession {
        change: SessionTitleChange,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    DisableAutomaticTitle {
        session_id: SessionId,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    CommitSessionTitleGeneration {
        commit: SessionTitleGenerationCommit,
        reply: oneshot::Sender<Result<SessionTitleGenerationCommitResult, StoreError>>,
    },
    SetSessionPinned {
        change: SessionPinnedChange,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    SetMessageFeedback {
        change: MessageFeedbackChange,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    LoadMessageFeedback {
        session_id: SessionId,
        reply: oneshot::Sender<Result<Vec<StoredMessageFeedback>, StoreError>>,
    },
    SetSessionModel {
        change: ModelChange,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    SetSessionReasoningEffort {
        change: ReasoningEffortChange,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    SetSessionVariant {
        change: VariantChange,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    SetSessionApprovalMode {
        change: ApprovalModeChange,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    RewriteFromUser {
        rewrite: Box<ConversationRewrite>,
        reply: oneshot::Sender<Result<RewriteResult, StoreError>>,
    },
    LoadPermissionFile {
        scope: PermissionFileScope,
        reply: oneshot::Sender<Result<PermissionFileLoad, StoreError>>,
    },
    ReplacePermissionFile {
        scope: PermissionFileScope,
        expected_revision: PermissionFileRevision,
        content: Vec<u8>,
        reply: oneshot::Sender<Result<PermissionFileRevision, StoreError>>,
    },
    LoadMcpAlwaysGrants {
        reply: oneshot::Sender<Result<Vec<StoredMcpAlwaysGrant>, StoreError>>,
    },
    SaveMcpAlwaysGrants {
        grants: Vec<StoredMcpAlwaysGrant>,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    ListPermissionGrants {
        include_exhausted: bool,
        reply: oneshot::Sender<Result<Vec<StoredPermissionGrant>, StoreError>>,
    },
    CreatePermissionGrant {
        grant: StoredPermissionGrant,
        reply: oneshot::Sender<Result<StoredPermissionGrant, StoreError>>,
    },
    ConsumePermissionGrant {
        grant_id: String,
        now_ms: i64,
        reply: oneshot::Sender<Result<Option<StoredPermissionGrant>, StoreError>>,
    },
    RevokePermissionGrant {
        grant_id: String,
        reply: oneshot::Sender<Result<bool, StoreError>>,
    },
    Shutdown {
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
}
