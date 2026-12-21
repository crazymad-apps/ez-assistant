//! RuntimeStore 的异步队列客户端与 worker 生命周期所有权。

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
};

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
    PermissionFileLoad, PermissionFileRevision, PermissionFileScope, PermissionFileStore,
    PermissionStoreFuture, PersonaMutation, PersonaSnapshot, PinnedMemoryMutation,
    PinnedMemoryMutationResult, QueuePriorityChange, ReasoningEffortChange, RecoveredRuntime,
    RewriteResult, RuntimeStore, SessionCommandCommit, SessionDeletion, SessionFork,
    SessionHistoryClear, SessionHistoryClearResult, SessionHistoryCompactionFinish,
    SessionHistoryCompactionPreparation, SessionHistoryCompactionPreparationResult,
    SessionPinnedChange, SessionProxyChange, SessionTitleChange, SessionTitleGenerationCommit,
    SessionTitleGenerationCommitResult, SkillNameState, SkillNameStateChange, StoreError,
    StoreErrorKind, StoreFuture, StoredAttachment, StoredChildTask, StoredChildTaskSettlement,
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
use tokio::sync::{Mutex as AsyncMutex, mpsc, oneshot};

use super::{
    command::Command,
    thread::{run_worker, worker_unavailable},
};

const WORKER_NAME: &str = "runtime-storage";

impl PermissionFileStore for LocalRuntimeStore {
    fn load_permission_file(
        &self,
        scope: &PermissionFileScope,
    ) -> PermissionStoreFuture<'_, PermissionFileLoad> {
        let scope = scope.clone();
        Box::pin(async move {
            self.request(|reply| Command::LoadPermissionFile { scope, reply })
                .await
        })
    }

    fn replace_permission_file(
        &self,
        scope: &PermissionFileScope,
        expected_revision: &PermissionFileRevision,
        content: Vec<u8>,
    ) -> PermissionStoreFuture<'_, PermissionFileRevision> {
        let scope = scope.clone();
        let expected_revision = expected_revision.clone();
        Box::pin(async move {
            self.request(|reply| Command::ReplacePermissionFile {
                scope,
                expected_revision,
                content,
                reply,
            })
            .await
        })
    }

    fn load_mcp_always_grants(&self) -> PermissionStoreFuture<'_, Vec<StoredMcpAlwaysGrant>> {
        Box::pin(async move {
            self.request(|reply| Command::LoadMcpAlwaysGrants { reply })
                .await
        })
    }

    fn save_mcp_always_grants(
        &self,
        grants: Vec<StoredMcpAlwaysGrant>,
    ) -> PermissionStoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::SaveMcpAlwaysGrants { grants, reply })
                .await
        })
    }
}

/// Host 本地 RuntimeStore；所有阻塞 I/O 均由其拥有的命名线程执行。
pub(crate) struct LocalRuntimeStore {
    user_home: PathBuf,
    sender: mpsc::Sender<Command>,
    send_gate: AsyncMutex<()>,
    worker: Arc<Mutex<Option<JoinHandle<()>>>>,
    is_closing: std::sync::atomic::AtomicBool,
}

impl LocalRuntimeStore {
    pub(crate) async fn enqueue_blob_collection(&self) -> Result<(), StoreError> {
        self.enqueue(Command::CollectUnusedBlobs).await
    }
    #[cfg(test)]
    pub(crate) async fn open(runtime_home: &Path, capacity: usize) -> Result<Self, StoreError> {
        Self::open_with_progress(
            runtime_home,
            capacity,
            None,
            Arc::new(crate::user_paths::UserPaths::new(runtime_home, Vec::new())),
        )
        .await
    }

    pub(crate) async fn open_with_progress(
        runtime_home: &Path,
        capacity: usize,
        progress: Option<tokio::sync::watch::Sender<crate::storage::DatabaseStartupProgress>>,
        paths: Arc<crate::user_paths::UserPaths>,
    ) -> Result<Self, StoreError> {
        if capacity == 0 {
            return Err(StoreError::new(
                StoreErrorKind::InvalidInput,
                "runtime storage queue capacity must be greater than zero",
            ));
        }
        let (sender, receiver) = mpsc::channel(capacity);
        let (ready_sender, ready_receiver) = oneshot::channel();
        let user_home = runtime_home.to_owned();
        let runtime_home = PathBuf::from(runtime_home);
        let worker = thread::Builder::new()
            .name(WORKER_NAME.to_owned())
            .spawn(move || run_worker(runtime_home, receiver, ready_sender, progress, paths))
            .map_err(|source| {
                StoreError::with_source(
                    StoreErrorKind::Unavailable,
                    "runtime storage worker could not be started",
                    source,
                )
            })?;

        match ready_receiver.await {
            Ok(Ok(())) => Ok(Self {
                user_home,
                sender,
                send_gate: AsyncMutex::new(()),
                worker: Arc::new(Mutex::new(Some(worker))),
                is_closing: std::sync::atomic::AtomicBool::new(false),
            }),
            Ok(Err(error)) => {
                let _ = worker.join();
                Err(error)
            }
            Err(_) => {
                let _ = worker.join();
                Err(worker_unavailable())
            }
        }
    }

    pub(crate) async fn bind_plugin_organization(
        &self,
        key: crate::access::enterprise::UserKey,
        legacy_home: bool,
    ) -> Result<(), StoreError> {
        self.request(|reply| Command::BindPluginOrganization {
            key,
            legacy_home,
            reply,
        })
        .await
    }

    async fn enqueue(&self, command: Command) -> Result<(), StoreError> {
        use std::sync::atomic::Ordering;

        let _gate = self.send_gate.lock().await;
        if self.is_closing.load(Ordering::Acquire) {
            return Err(worker_unavailable());
        }
        self.sender
            .send(command)
            .await
            .map_err(|_| worker_unavailable())
    }

    async fn request<T>(
        &self,
        build: impl FnOnce(oneshot::Sender<Result<T, StoreError>>) -> Command,
    ) -> Result<T, StoreError> {
        let (reply, result) = oneshot::channel();
        {
            let _phase = assistant_runtime::request_diagnostics::request_phase(
                assistant_runtime::request_diagnostics::RequestPhase::StoreQueue,
            );
            self.enqueue(build(reply)).await?;
        }
        let _phase = assistant_runtime::request_diagnostics::request_phase(
            assistant_runtime::request_diagnostics::RequestPhase::StoreReply,
        );
        result.await.map_err(|_| worker_unavailable())?
    }

    async fn begin_shutdown(&self, command: Command) -> Result<(), StoreError> {
        use std::sync::atomic::Ordering;

        let _gate = self.send_gate.lock().await;
        if self.is_closing.load(Ordering::Acquire) {
            return Ok(());
        }
        self.sender
            .send(command)
            .await
            .map_err(|_| worker_unavailable())?;
        // 只在 Shutdown 命令已进入 worker 队列后关闭后续准入。若 send future 被
        // 上层关闭超时取消，下一次 shutdown 仍可安全重试，而不会遗漏退出命令。
        self.is_closing.store(true, Ordering::Release);
        Ok(())
    }

    async fn join_worker(&self) -> Result<(), StoreError> {
        let worker = self.worker.lock().map_err(|_| worker_unavailable())?.take();
        let Some(worker) = worker else {
            return Ok(());
        };
        tokio::task::spawn_blocking(move || worker.join())
            .await
            .map_err(|_| worker_unavailable())?
            .map_err(|_| worker_unavailable())
    }

    /// 只供所有权回归测试使用：让命名 worker 异常退出并观察调用方错误。
    #[cfg(test)]
    pub(in crate::storage) async fn panic_worker_for_test(&self) -> Result<(), StoreError> {
        let (reply, result) = oneshot::channel();
        self.enqueue(Command::PanicForTest { reply }).await?;
        result.await.map_err(|_| worker_unavailable())?
    }
}

impl RuntimeStore for LocalRuntimeStore {
    fn next_schedule_maintenance(
        &self,
        after: Option<String>,
    ) -> StoreFuture<'_, Option<(String, assistant_runtime::ScheduleMaintenance)>> {
        Box::pin(async move {
            self.request(|reply| Command::NextScheduleMaintenance { after, reply })
                .await
        })
    }

    fn mark_schedule_deleting(&self, id: assistant_protocol::ScheduleId) -> StoreFuture<'_, bool> {
        Box::pin(async move {
            self.request(|reply| Command::MarkScheduleDeleting { id, reply })
                .await
        })
    }

    fn retire_legacy_controller(&self, id: assistant_protocol::SessionId) -> StoreFuture<'_, bool> {
        Box::pin(async move {
            self.request(|reply| Command::RetireLegacyController { id, reply })
                .await
        })
    }

    fn drop_schedule_report_target(
        &self,
        id: assistant_protocol::ScheduleExecutionId,
    ) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::DropScheduleReportTarget { id, reply })
                .await
        })
    }

    fn invalidate_schedule_targets(
        &self,
        target: assistant_protocol::ScheduleReportTarget,
    ) -> StoreFuture<'_, u32> {
        Box::pin(async move {
            self.request(|reply| Command::InvalidateScheduleTargets { target, reply })
                .await
        })
    }

    fn archive_schedule_result(
        &self,
        id: assistant_protocol::ScheduleExecutionId,
    ) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::ArchiveScheduleResult { id, reply })
                .await
        })
    }

    fn commit_schedule_report(
        &self,
        commit: assistant_runtime::ScheduleReportCommit,
    ) -> StoreFuture<'_, Option<assistant_runtime::AcceptedInput>> {
        Box::pin(async move {
            self.request(|reply| Command::CommitScheduleReport { commit, reply })
                .await
        })
    }

    fn finish_schedule_result(
        &self,
        id: assistant_protocol::ScheduleExecutionId,
    ) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::FinishScheduleResult { id, reply })
                .await
        })
    }

    fn resolve_schedule_file(
        &self,
        id: assistant_protocol::ScheduleExecutionId,
        file_id: String,
    ) -> StoreFuture<'_, Option<assistant_runtime::ResolvedScheduleFile>> {
        Box::pin(async move {
            self.request(|reply| Command::ResolveScheduleFile { id, file_id, reply })
                .await
        })
    }

    fn next_schedule_due(&self) -> StoreFuture<'_, Option<assistant_runtime::StoredSchedule>> {
        Box::pin(async move {
            self.request(|reply| Command::NextScheduleDue { reply })
                .await
        })
    }

    fn admit_schedule(
        &self,
        command: assistant_runtime::ScheduleAdmission,
    ) -> StoreFuture<'_, assistant_runtime::ScheduleAdmitted> {
        Box::pin(async move {
            self.request(|reply| Command::AdmitSchedule { command, reply })
                .await
        })
    }

    fn settle_schedule_execution(
        &self,
        settlement: assistant_runtime::ScheduleSettlement,
    ) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::SettleScheduleExecution { settlement, reply })
                .await
        })
    }

    fn recover_schedule_executions(&self, now: i64, cleanup_verified: bool) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::RecoverScheduleExecutions {
                now,
                cleanup_verified,
                reply,
            })
            .await
        })
    }

    fn get_schedule_execution(
        &self,
        id: assistant_protocol::ScheduleExecutionId,
    ) -> StoreFuture<'_, Option<assistant_protocol::ScheduleExecution>> {
        Box::pin(async move {
            self.request(|reply| Command::GetScheduleExecution { id, reply })
                .await
        })
    }

    fn list_schedule_executions(
        &self,
        id: assistant_protocol::ScheduleId,
        offset: u32,
        limit: u32,
    ) -> StoreFuture<'_, Option<assistant_protocol::ListScheduleExecutionsResult>> {
        Box::pin(async move {
            self.request(|reply| Command::ListScheduleExecutions {
                id,
                offset,
                limit,
                reply,
            })
            .await
        })
    }

    fn list_schedules(
        &self,
        offset: u32,
        limit: u32,
        owner: Option<assistant_protocol::ScheduleOwner>,
    ) -> StoreFuture<'_, assistant_runtime::StoredSchedulePage> {
        Box::pin(async move {
            self.request(|reply| Command::ListSchedules {
                offset,
                limit,
                owner,
                reply,
            })
            .await
        })
    }

    fn get_schedule(
        &self,
        id: assistant_protocol::ScheduleId,
    ) -> StoreFuture<'_, Option<assistant_runtime::StoredSchedule>> {
        Box::pin(async move {
            self.request(|reply| Command::GetSchedule { id, reply })
                .await
        })
    }

    fn insert_schedule(
        &self,
        schedule: assistant_runtime::StoredSchedule,
    ) -> StoreFuture<'_, bool> {
        Box::pin(async move {
            self.request(|reply| Command::InsertSchedule { schedule, reply })
                .await
        })
    }

    fn replace_schedule(
        &self,
        schedule: assistant_runtime::StoredSchedule,
    ) -> StoreFuture<'_, bool> {
        Box::pin(async move {
            self.request(|reply| Command::ReplaceSchedule { schedule, reply })
                .await
        })
    }

    fn delete_schedule(&self, id: assistant_protocol::ScheduleId) -> StoreFuture<'_, bool> {
        Box::pin(async move {
            self.request(|reply| Command::DeleteSchedule { id, reply })
                .await
        })
    }

    fn publish_message_card(
        &self,
        card: assistant_runtime::NewMessageCard,
    ) -> StoreFuture<'_, assistant_runtime::StoredMessageCard> {
        Box::pin(async move {
            self.request(|reply| Command::PublishMessageCard { card, reply })
                .await
        })
    }
    fn list_message_cards(
        &self,
        request: assistant_protocol::ListMessageCardsRequest,
    ) -> StoreFuture<'_, assistant_protocol::ListMessageCardsResult> {
        Box::pin(async move {
            self.request(|reply| Command::ListMessageCards { request, reply })
                .await
        })
    }
    fn get_message_card(
        &self,
        owner: assistant_protocol::ConversationOwner,
        card_id: String,
    ) -> StoreFuture<'_, Option<assistant_runtime::StoredMessageCard>> {
        Box::pin(async move {
            self.request(|reply| Command::GetMessageCard {
                owner,
                card_id,
                reply,
            })
            .await
        })
    }
    fn save_message_card_snapshot(
        &self,
        write: assistant_runtime::MessageCardSnapshotWrite,
    ) -> StoreFuture<'_, assistant_protocol::SaveMessageCardSnapshotResult> {
        Box::pin(async move {
            self.request(|reply| Command::SaveMessageCardSnapshot { write, reply })
                .await
        })
    }
    fn queued_input_ids(&self) -> StoreFuture<'_, Vec<assistant_protocol::InputId>> {
        Box::pin(async move {
            self.request(|reply| Command::QueuedInputIds { reply })
                .await
        })
    }

    fn load_conversation_history(
        &self,
        owner: assistant_protocol::ConversationOwner,
    ) -> StoreFuture<'_, assistant_runtime::StoredConversationHistory> {
        Box::pin(async move {
            self.request(|reply| Command::LoadConversationHistory { owner, reply })
                .await
        })
    }
    fn load_feedback(
        &self,
        session_id: &SessionId,
    ) -> StoreFuture<'_, Vec<assistant_protocol::FeedbackRequestSnapshot>> {
        let session_id = session_id.clone();
        Box::pin(async move {
            self.request(|reply| Command::LoadFeedback { session_id, reply })
                .await
        })
    }
    fn mutate_feedback(
        &self,
        mutation: assistant_runtime::FeedbackMutation,
    ) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::MutateFeedback { mutation, reply })
                .await
        })
    }

    fn browse_chat(
        &self,
        assistant_id: assistant_protocol::AssistantId,
        browse: assistant_runtime::ChatBrowse,
    ) -> StoreFuture<'_, assistant_runtime::ChatBrowseResult> {
        Box::pin(async move {
            self.request(|reply| Command::BrowseChat {
                assistant_id,
                browse,
                reply,
            })
            .await
        })
    }

    fn chat_messages(
        &self,
        assistant_id: assistant_protocol::AssistantId,
        read: assistant_runtime::ChatRead,
    ) -> StoreFuture<'_, Vec<assistant_protocol::AssistantChatMessage>> {
        Box::pin(async move {
            self.request(|reply| Command::ChatMessages {
                assistant_id,
                read,
                reply,
            })
            .await
        })
    }
    fn append_chat_message(
        &self,
        message: assistant_runtime::NewChatMessage,
    ) -> StoreFuture<'_, assistant_protocol::AssistantChatMessage> {
        Box::pin(async move {
            self.request(|reply| Command::AppendChatMessage { message, reply })
                .await
        })
    }
    fn pending_chat_deliveries(
        &self,
        assistant_id: assistant_protocol::AssistantId,
    ) -> StoreFuture<'_, Vec<assistant_runtime::StoredChatDelivery>> {
        Box::pin(async move {
            self.request(|reply| Command::PendingChatDeliveries {
                assistant_id,
                reply,
            })
            .await
        })
    }
    fn update_chat_delivery(
        &self,
        update: assistant_runtime::ChatDeliveryUpdate,
    ) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::UpdateChatDelivery { update, reply })
                .await
        })
    }
    fn recover_chat_deliveries(&self) -> StoreFuture<'_, Vec<assistant_protocol::AssistantId>> {
        Box::pin(async move {
            self.request(|reply| Command::RecoverChatDeliveries { reply })
                .await
        })
    }
    fn assistant_channels(
        &self,
    ) -> StoreFuture<'_, Vec<assistant_runtime::StoredAssistantChannel>> {
        Box::pin(async move {
            self.request(|reply| Command::AssistantChannels { reply })
                .await
        })
    }
    fn insert_assistant_channel(
        &self,
        channel: assistant_runtime::NewAssistantChannel,
    ) -> StoreFuture<'_, assistant_runtime::StoredAssistantChannel> {
        Box::pin(async move {
            self.request(|reply| Command::InsertAssistantChannel { channel, reply })
                .await
        })
    }
    fn set_channel_owner(
        &self,
        channel_id: assistant_protocol::AssistantChannelId,
        owner: Option<assistant_runtime::ChannelOwnerBinding>,
        updated_at_ms: i64,
    ) -> StoreFuture<'_, Option<assistant_runtime::StoredAssistantChannel>> {
        Box::pin(async move {
            self.request(|reply| Command::SetChannelOwner {
                channel_id,
                owner,
                updated_at_ms,
                reply,
            })
            .await
        })
    }
    fn set_channel_reception(
        &self,
        channel_id: assistant_protocol::AssistantChannelId,
        reception: assistant_protocol::AssistantChannelReception,
        updated_at_ms: i64,
    ) -> StoreFuture<'_, Option<assistant_runtime::StoredAssistantChannel>> {
        Box::pin(async move {
            self.request(|reply| Command::SetChannelReception {
                channel_id,
                reception,
                updated_at_ms,
                reply,
            })
            .await
        })
    }
    fn set_group_reception(
        &self,
        contact_id: assistant_protocol::AssistantContactId,
        reception: assistant_protocol::AssistantChannelReception,
        updated_at_ms: i64,
    ) -> StoreFuture<'_, Option<assistant_runtime::StoredAssistantContact>> {
        Box::pin(async move {
            self.request(|reply| Command::SetGroupReception {
                contact_id,
                reception,
                updated_at_ms,
                reply,
            })
            .await
        })
    }
    fn upsert_assistant_contact(
        &self,
        contact: assistant_runtime::NewAssistantContact,
    ) -> StoreFuture<'_, assistant_runtime::StoredAssistantContact> {
        Box::pin(async move {
            self.request(|reply| Command::UpsertAssistantContact { contact, reply })
                .await
        })
    }
    fn assistant_contacts(
        &self,
        assistant_id: assistant_protocol::AssistantId,
    ) -> StoreFuture<'_, Vec<assistant_runtime::StoredAssistantContact>> {
        Box::pin(async move {
            self.request(|reply| Command::AssistantContacts {
                assistant_id,
                reply,
            })
            .await
        })
    }
    fn set_assistant_channel_activation(
        &self,
        activation: assistant_runtime::ChannelActivation,
    ) -> StoreFuture<'_, Option<assistant_runtime::StoredAssistantChannel>> {
        Box::pin(async move {
            self.request(|reply| Command::SetAssistantChannelActivation { activation, reply })
                .await
        })
    }
    fn record_chat_handoff(&self, handoff: assistant_runtime::ChatHandoff) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::RecordChatHandoff { handoff, reply })
                .await
        })
    }
    fn save_chat_file(
        &self,
        request: assistant_runtime::NewChatFile,
    ) -> StoreFuture<'_, assistant_protocol::AssistantChatFile> {
        Box::pin(async move {
            self.request(|reply| Command::SaveChatFile { request, reply })
                .await
        })
    }
    fn get_chat_file(
        &self,
        assistant_id: assistant_protocol::AssistantId,
        file_id: assistant_protocol::AssistantFileId,
    ) -> StoreFuture<'_, Option<assistant_runtime::StoredChatFile>> {
        Box::pin(async move {
            self.request(|reply| Command::GetChatFile {
                assistant_id,
                file_id,
                reply,
            })
            .await
        })
    }
    fn import_session_files(
        &self,
        request: assistant_runtime::ImportSessionFiles,
    ) -> StoreFuture<'_, Vec<assistant_runtime::StoredAttachment>> {
        Box::pin(async move {
            self.request(|reply| Command::ImportSessionFiles { request, reply })
                .await
        })
    }
    fn link_chat_file(
        &self,
        link: assistant_runtime::ChatFileLink,
    ) -> StoreFuture<'_, assistant_runtime::StoredAttachment> {
        Box::pin(async move {
            self.request(|reply| Command::LinkChatFile { link, reply })
                .await
        })
    }
    fn assistant_deletion_scope(
        &self,
        id: assistant_protocol::AssistantId,
    ) -> StoreFuture<'_, Option<assistant_runtime::AssistantDeletionScope>> {
        Box::pin(async move {
            self.request(|reply| Command::AssistantDeletionScope { id, reply })
                .await
        })
    }
    fn mark_assistant_deleting(
        &self,
        id: assistant_protocol::AssistantId,
        now: i64,
    ) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::MarkAssistantDeleting { id, now, reply })
                .await
        })
    }
    fn finish_assistant_deletion(
        &self,
        id: assistant_protocol::AssistantId,
    ) -> StoreFuture<'_, Vec<AcceptedInput>> {
        Box::pin(async move {
            self.request(|reply| Command::FinishAssistantDeletion { id, reply })
                .await
        })
    }
    fn set_assistant_avatar(
        &self,
        id: assistant_protocol::AssistantId,
        upload: assistant_runtime::StagedBlobUpload,
        now: i64,
    ) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::SetAssistantAvatar {
                id,
                upload,
                now,
                reply,
            })
            .await
        })
    }
    fn assistant_avatar(
        &self,
        id: assistant_protocol::AssistantId,
    ) -> StoreFuture<'_, Option<assistant_runtime::StoredAssistantAvatar>> {
        Box::pin(async move {
            self.request(|reply| Command::AssistantAvatar { id, reply })
                .await
        })
    }
    fn expire_chat_files(&self, cutoff: i64) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::ExpireChatFiles { cutoff, reply })
                .await
        })
    }
    fn assistants(
        &self,
        lookup: assistant_runtime::AssistantLookup,
    ) -> StoreFuture<'_, Vec<assistant_runtime::StoredAssistant>> {
        Box::pin(async move {
            self.request(|reply| Command::Assistants { lookup, reply })
                .await
        })
    }
    fn update_assistant(
        &self,
        snapshot: assistant_protocol::AssistantSnapshot,
    ) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::UpdateAssistant { snapshot, reply })
                .await
        })
    }
    fn pending_capability_backfills(
        &self,
    ) -> StoreFuture<'_, Vec<assistant_protocol::AssistantId>> {
        Box::pin(async move {
            self.request(|reply| Command::PendingCapabilityBackfills { reply })
                .await
        })
    }
    fn finish_capability_backfill(
        &self,
        id: assistant_protocol::AssistantId,
        capabilities: Option<assistant_protocol::AssistantCapabilities>,
    ) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::FinishCapabilityBackfill {
                id,
                capabilities,
                reply,
            })
            .await
        })
    }

    fn list_custom_agents(&self) -> StoreFuture<'_, Vec<assistant_runtime::StoredCustomAgent>> {
        Box::pin(async move {
            self.request(|reply| Command::ListCustomAgents { reply })
                .await
        })
    }

    fn mutate_custom_agent(
        &self,
        mutation: assistant_runtime::CustomAgentMutation,
    ) -> StoreFuture<'_, Option<assistant_runtime::StoredCustomAgent>> {
        Box::pin(async move {
            self.request(|reply| Command::MutateCustomAgent { mutation, reply })
                .await
        })
    }

    fn list_plugins(&self) -> StoreFuture<'_, Vec<assistant_runtime::StoredPlugin>> {
        Box::pin(async move { self.request(|reply| Command::ListPlugins { reply }).await })
    }

    fn change_plugin_settings(
        &self,
        change: assistant_runtime::PluginSettingsChange,
    ) -> StoreFuture<'_, assistant_runtime::StoredPlugin> {
        Box::pin(async move {
            self.request(|reply| Command::ChangePluginSettings { change, reply })
                .await
        })
    }

    fn list_plugin_operations(
        &self,
    ) -> StoreFuture<'_, Vec<assistant_runtime::StoredPluginOperation>> {
        Box::pin(async move {
            self.request(|reply| Command::ListPluginOperations { reply })
                .await
        })
    }

    fn accept_plugin_operation(
        &self,
        operation: assistant_runtime::StoredPluginOperation,
    ) -> StoreFuture<'_, assistant_runtime::StoredPluginOperation> {
        Box::pin(async move {
            self.request(|reply| Command::AcceptPluginOperation { operation, reply })
                .await
        })
    }

    fn advance_plugin_operation(
        &self,
        update: assistant_runtime::PluginOperationUpdate,
    ) -> StoreFuture<'_, assistant_runtime::StoredPluginOperation> {
        Box::pin(async move {
            self.request(|reply| Command::AdvancePluginOperation { update, reply })
                .await
        })
    }
    fn current_recorded_resource_path(
        &self,
        path: &str,
        environment: &assistant_runtime::SessionExecutionEnvironment,
    ) -> String {
        super::super::resource_reference::current_recorded_resource_path(
            &self.user_home,
            path,
            environment,
        )
    }
    fn historical_attachment_path(&self, attachment: &StoredAttachment) -> Option<String> {
        super::super::resource_reference::historical_attachment_path(&self.user_home, attachment)
    }

    fn load_default_agent_shell(&self) -> StoreFuture<'_, Option<assistant_protocol::ShellKind>> {
        Box::pin(async move {
            self.request(|reply| Command::LoadDefaultAgentShell { reply })
                .await
        })
    }
    fn save_default_agent_shell(&self, kind: assistant_protocol::ShellKind) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::SaveDefaultAgentShell { kind, reply })
                .await
        })
    }
    fn load_providers(&self) -> StoreFuture<'_, Vec<assistant_runtime::StoredProvider>> {
        Box::pin(async move { self.request(|reply| Command::LoadProviders { reply }).await })
    }
    fn put_provider(&self, provider: assistant_runtime::StoredProvider) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::PutProvider { provider, reply })
                .await
        })
    }
    fn replace_provider_model_catalog(
        &self,
        replacement: assistant_runtime::ProviderModelCatalogReplacement,
    ) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::ReplaceProviderModelCatalog { replacement, reply })
                .await
        })
    }
    fn remove_provider(
        &self,
        id: assistant_protocol::ProviderInstanceId,
    ) -> StoreFuture<'_, assistant_protocol::ProviderUsage> {
        Box::pin(async move {
            self.request(|reply| Command::RemoveProvider { id, reply })
                .await
        })
    }
    fn provider_usage(
        &self,
        id: assistant_protocol::ProviderInstanceId,
    ) -> StoreFuture<'_, assistant_protocol::ProviderUsage> {
        Box::pin(async move {
            self.request(|reply| Command::ProviderUsage { id, reply })
                .await
        })
    }
    fn load_model_settings(&self) -> StoreFuture<'_, assistant_protocol::ModelSettings> {
        Box::pin(async move {
            self.request(|reply| Command::LoadModelSettings { reply })
                .await
        })
    }
    fn save_model_settings(
        &self,
        settings: assistant_protocol::ModelSettings,
        server_history_key: Option<String>,
    ) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::SaveModelSettings {
                settings,
                server_history_key,
                reply,
            })
            .await
        })
    }
    fn invalidate_server_history_bindings(&self, key: String) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::InvalidateServerHistoryBindings { key, reply })
                .await
        })
    }

    fn get_model_fixed_config(
        &self,
        selection: assistant_protocol::ModelSelection,
    ) -> StoreFuture<'_, Option<assistant_protocol::ModelFixedConfig>> {
        Box::pin(async move {
            self.request(|reply| Command::GetModelFixedConfig { selection, reply })
                .await
        })
    }
    fn list_model_fixed_configs(
        &self,
        id: assistant_protocol::ProviderInstanceId,
        offset: u32,
        limit: u32,
    ) -> StoreFuture<'_, Vec<assistant_protocol::ModelFixedConfig>> {
        Box::pin(async move {
            self.request(|reply| Command::ListModelFixedConfigs {
                id,
                offset,
                limit,
                reply,
            })
            .await
        })
    }
    fn put_model_fixed_config(
        &self,
        config: assistant_protocol::ModelFixedConfig,
        server_history_key: Option<assistant_runtime::FixedModelHistoryInvalidation>,
    ) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::PutModelFixedConfig {
                config,
                server_history_key,
                reply,
            })
            .await
        })
    }
    fn reset_model_fixed_config(
        &self,
        selection: assistant_protocol::ModelSelection,
        server_history_key: Option<assistant_runtime::FixedModelHistoryInvalidation>,
    ) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::ResetModelFixedConfig {
                selection,
                server_history_key,
                reply,
            })
            .await
        })
    }

    fn search_conversation_titles(
        &self,
        request: ConversationSearchRequest,
    ) -> StoreFuture<'_, ConversationSearchPage<assistant_protocol::ConversationHistoryHit>> {
        Box::pin(async move {
            self.request(|reply| Command::SearchConversationTitles { request, reply })
                .await
        })
    }
    fn load_runtime_globals(&self) -> StoreFuture<'_, RecoveredRuntime> {
        Box::pin(async move {
            self.request(|reply| Command::LoadRuntimeGlobals { reply })
                .await
        })
    }
    fn prepare_session_execution(
        &self,
        session_id: &SessionId,
    ) -> StoreFuture<'_, assistant_runtime::LoadedSession> {
        let session_id = session_id.clone();
        Box::pin(async move {
            self.request(|reply| Command::PrepareSessionExecution { session_id, reply })
                .await
        })
    }
    fn load_session_environment(
        &self,
        session_id: &SessionId,
    ) -> StoreFuture<'_, assistant_runtime::SessionExecutionEnvironment> {
        let session_id = session_id.clone();
        Box::pin(async move {
            self.request(|reply| Command::LoadSessionEnvironment { session_id, reply })
                .await
        })
    }
    fn load_session_state(
        &self,
        session_id: &SessionId,
    ) -> StoreFuture<'_, assistant_runtime::LoadedSession> {
        let session_id = session_id.clone();
        Box::pin(async move {
            self.request(|reply| Command::LoadSessionState { session_id, reply })
                .await
        })
    }
    fn move_sidebar_item(
        &self,
        request: assistant_protocol::MoveSidebarItemRequest,
    ) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::MoveSidebarItem { request, reply })
                .await
        })
    }

    fn reset_sidebar_order(
        &self,
        request: assistant_protocol::ResetSidebarOrderRequest,
    ) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::ResetSidebarOrder { request, reply })
                .await
        })
    }

    fn query_workspaces(
        &self,
        request: assistant_protocol::ListWorkspacesRequest,
    ) -> StoreFuture<'_, assistant_runtime::WorkspacePage> {
        Box::pin(async move {
            self.request(|reply| Command::QueryWorkspaces { request, reply })
                .await
        })
    }

    fn query_sidebar(
        &self,
        request: assistant_protocol::GetApplicationSnapshotRequest,
    ) -> StoreFuture<'_, assistant_runtime::SidebarSnapshot> {
        Box::pin(async move {
            self.request(|reply| Command::QuerySidebar { request, reply })
                .await
        })
    }

    fn query_session_summaries(
        &self,
        query: assistant_runtime::SessionSummaryQuery,
    ) -> StoreFuture<'_, Vec<assistant_protocol::SessionSummary>> {
        Box::pin(async move {
            self.request(|reply| Command::QuerySessionSummaries { query, reply })
                .await
        })
    }

    fn load_runtime(&self) -> StoreFuture<'_, RecoveredRuntime> {
        Box::pin(async move { self.request(|reply| Command::LoadRuntime { reply }).await })
    }

    fn register_paired_device(&self, device: NewPairedDevice) -> StoreFuture<'_, PairedDevice> {
        Box::pin(async move {
            self.request(|reply| Command::RegisterPairedDevice { device, reply })
                .await
        })
    }

    fn rename_device(&self, change: DeviceNameChange) -> StoreFuture<'_, PairedDevice> {
        Box::pin(async move {
            self.request(|reply| Command::RenameDevice { change, reply })
                .await
        })
    }

    fn revoke_device(&self, change: DeviceRevocation) -> StoreFuture<'_, DeviceRevocationResult> {
        Box::pin(async move {
            self.request(|reply| Command::RevokeDevice { change, reply })
                .await
        })
    }

    fn assign_device(
        &self,
        change: assistant_runtime::DeviceAssignment,
    ) -> StoreFuture<'_, PairedDevice> {
        Box::pin(async move {
            self.request(|reply| Command::AssignDevice { change, reply })
                .await
        })
    }

    fn set_pc_output_hosting(&self, change: PcOutputHostingChange) -> StoreFuture<'_, bool> {
        Box::pin(async move {
            self.request(|reply| Command::SetPcOutputHosting { change, reply })
                .await
        })
    }

    fn load_memory_context(&self) -> StoreFuture<'_, MemoryContextSnapshot> {
        Box::pin(async move {
            self.request(|reply| Command::LoadMemoryContext { reply })
                .await
        })
    }

    fn list_skill_name_states(&self) -> StoreFuture<'_, Vec<SkillNameState>> {
        Box::pin(async move {
            self.request(|reply| Command::ListSkillNameStates { reply })
                .await
        })
    }

    fn set_skill_enabled(&self, change: SkillNameStateChange) -> StoreFuture<'_, SkillNameState> {
        Box::pin(async move {
            self.request(|reply| Command::SetSkillEnabled { change, reply })
                .await
        })
    }

    fn load_work_plan(&self, session_id: &SessionId) -> StoreFuture<'_, Option<StoredWorkPlan>> {
        let session_id = session_id.clone();
        Box::pin(async move {
            self.request(|reply| Command::LoadWorkPlan { session_id, reply })
                .await
        })
    }

    fn mutate_work_plan(
        &self,
        mutation: WorkPlanMutation,
    ) -> StoreFuture<'_, WorkPlanMutationResult> {
        Box::pin(async move {
            self.request(|reply| Command::MutateWorkPlan { mutation, reply })
                .await
        })
    }

    fn clear_work_plan(&self, clear: WorkPlanClear) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::ClearWorkPlan { clear, reply })
                .await
        })
    }

    fn get_persona(&self) -> StoreFuture<'_, PersonaSnapshot> {
        Box::pin(async move { self.request(|reply| Command::GetPersona { reply }).await })
    }

    fn set_persona(&self, mutation: PersonaMutation) -> StoreFuture<'_, PersonaSnapshot> {
        Box::pin(async move {
            self.request(|reply| Command::SetPersona { mutation, reply })
                .await
        })
    }

    fn list_permission_grants(
        &self,
        include_exhausted: bool,
    ) -> StoreFuture<'_, Vec<StoredPermissionGrant>> {
        Box::pin(async move {
            self.request(|reply| Command::ListPermissionGrants {
                include_exhausted,
                reply,
            })
            .await
        })
    }

    fn create_permission_grant(
        &self,
        grant: StoredPermissionGrant,
    ) -> StoreFuture<'_, StoredPermissionGrant> {
        Box::pin(async move {
            self.request(|reply| Command::CreatePermissionGrant { grant, reply })
                .await
        })
    }

    fn consume_permission_grant(
        &self,
        grant_id: &str,
        consumed_at_ms: i64,
    ) -> StoreFuture<'_, Option<StoredPermissionGrant>> {
        let grant_id = grant_id.to_owned();
        Box::pin(async move {
            self.request(|reply| Command::ConsumePermissionGrant {
                grant_id,
                now_ms: consumed_at_ms,
                reply,
            })
            .await
        })
    }

    fn revoke_permission_grant(&self, grant_id: &str) -> StoreFuture<'_, bool> {
        let grant_id = grant_id.to_owned();
        Box::pin(async move {
            self.request(|reply| Command::RevokePermissionGrant { grant_id, reply })
                .await
        })
    }

    fn assistant_groups(
        &self,
        lookup: assistant_runtime::GroupLookup,
    ) -> StoreFuture<'_, Vec<assistant_runtime::StoredGroup>> {
        Box::pin(async move {
            self.request(|reply| Command::AssistantGroups { lookup, reply })
                .await
        })
    }

    fn save_assistant_group(
        &self,
        change: assistant_runtime::GroupChange,
    ) -> StoreFuture<'_, Option<assistant_runtime::StoredGroup>> {
        Box::pin(async move {
            self.request(|reply| Command::SaveAssistantGroup { change, reply })
                .await
        })
    }

    fn group_messages(
        &self,
        read: assistant_runtime::GroupRead,
    ) -> StoreFuture<'_, Vec<assistant_protocol::AssistantGroupMessage>> {
        Box::pin(async move {
            self.request(|reply| Command::GroupMessages { read, reply })
                .await
        })
    }

    fn append_group_message(
        &self,
        message: assistant_runtime::NewGroupMessage,
    ) -> StoreFuture<'_, assistant_protocol::AssistantGroupMessage> {
        Box::pin(async move {
            self.request(|reply| Command::AppendGroupMessage { message, reply })
                .await
        })
    }

    fn save_group_file(
        &self,
        file: assistant_runtime::NewGroupFile,
    ) -> StoreFuture<'_, assistant_protocol::AssistantChatFile> {
        Box::pin(async move {
            self.request(|reply| Command::SaveGroupFile { file, reply })
                .await
        })
    }

    fn get_group_file(
        &self,
        group_id: assistant_protocol::AssistantGroupId,
        file_id: assistant_protocol::AssistantFileId,
    ) -> StoreFuture<'_, Option<assistant_runtime::StoredChatFile>> {
        Box::pin(async move {
            self.request(|reply| Command::GetGroupFile {
                group_id,
                file_id,
                reply,
            })
            .await
        })
    }

    fn link_group_file(
        &self,
        link: assistant_runtime::GroupFileLink,
    ) -> StoreFuture<'_, assistant_runtime::StoredAttachment> {
        Box::pin(async move {
            self.request(|reply| Command::LinkGroupFile { link, reply })
                .await
        })
    }

    fn pending_group_handoffs(
        &self,
        assistant_id: assistant_protocol::AssistantId,
    ) -> StoreFuture<'_, Vec<assistant_runtime::PendingGroupHandoff>> {
        Box::pin(async move {
            self.request(|reply| Command::PendingGroupHandoffs {
                assistant_id,
                reply,
            })
            .await
        })
    }

    fn record_group_handoff(
        &self,
        handoff: assistant_runtime::GroupHandoff,
    ) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::RecordGroupHandoff { handoff, reply })
                .await
        })
    }

    fn assistant_peer_summaries(
        &self,
        assistant_id: assistant_protocol::AssistantId,
    ) -> StoreFuture<'_, Vec<assistant_protocol::AssistantDebugPeer>> {
        Box::pin(async move {
            self.request(|reply| Command::AssistantPeerSummaries {
                assistant_id,
                reply,
            })
            .await
        })
    }

    fn assistant_peer_exchanges(
        &self,
        query: assistant_runtime::PeerExchangeQuery,
    ) -> StoreFuture<'_, Vec<assistant_protocol::AssistantPeerExchange>> {
        Box::pin(async move {
            self.request(|reply| Command::AssistantPeerExchanges { query, reply })
                .await
        })
    }

    fn assistant_matters(
        &self,
        query: assistant_runtime::MatterQuery,
    ) -> StoreFuture<'_, Vec<assistant_runtime::StoredMatter>> {
        Box::pin(async move {
            self.request(|reply| Command::AssistantMatters { query, reply })
                .await
        })
    }

    fn save_matter(
        &self,
        change: assistant_runtime::MatterChange,
    ) -> StoreFuture<'_, assistant_runtime::StoredMatter> {
        Box::pin(async move {
            self.request(|reply| Command::SaveMatter { change, reply })
                .await
        })
    }

    fn matter_digest_states(&self) -> StoreFuture<'_, Vec<assistant_runtime::MatterDigestState>> {
        Box::pin(async move {
            self.request(|reply| Command::MatterDigestStates { reply })
                .await
        })
    }

    fn commit_matter_digest(
        &self,
        commit: assistant_runtime::MatterDigestCommit,
    ) -> StoreFuture<'_, Option<assistant_runtime::AcceptedInput>> {
        Box::pin(async move {
            self.request(|reply| Command::CommitMatterDigest { commit, reply })
                .await
        })
    }

    fn subscriptions(
        &self,
        query: assistant_runtime::SubscriptionQuery,
    ) -> StoreFuture<'_, Vec<assistant_runtime::SubscriptionState>> {
        Box::pin(async move {
            self.request(|reply| Command::Subscriptions { query, reply })
                .await
        })
    }

    fn save_subscription(
        &self,
        change: assistant_runtime::SubscriptionChange,
    ) -> StoreFuture<'_, bool> {
        Box::pin(async move {
            self.request(|reply| Command::SaveSubscription { change, reply })
                .await
        })
    }

    fn accept_subscription_event(
        &self,
        event: assistant_runtime::NewSubscriptionEvent,
    ) -> StoreFuture<'_, assistant_runtime::SubscriptionEventAdmission> {
        Box::pin(async move {
            self.request(|reply| Command::AcceptSubscriptionEvent { event, reply })
                .await
        })
    }

    fn pending_subscription_events(
        &self,
        id: assistant_protocol::SubscriptionId,
        limit: u32,
    ) -> StoreFuture<'_, Vec<assistant_runtime::PendingSubscriptionEvent>> {
        Box::pin(async move {
            self.request(|reply| Command::PendingSubscriptionEvents { id, limit, reply })
                .await
        })
    }

    fn commit_subscription_batch(
        &self,
        batch: assistant_runtime::SubscriptionBatch,
    ) -> StoreFuture<'_, Option<assistant_runtime::AcceptedInput>> {
        Box::pin(async move {
            self.request(|reply| Command::CommitSubscriptionBatch { batch, reply })
                .await
        })
    }

    fn load_pinned_collection(
        &self,
        scope: assistant_runtime::PinnedMemoryScope,
    ) -> StoreFuture<'_, assistant_runtime::PinnedMemoryCollection> {
        Box::pin(async move {
            self.request(|reply| Command::LoadPinnedCollection { scope, reply })
                .await
        })
    }

    fn mutate_pinned_memory(
        &self,
        scope: assistant_runtime::PinnedMemoryScope,
        mutation: PinnedMemoryMutation,
    ) -> StoreFuture<'_, PinnedMemoryMutationResult> {
        Box::pin(async move {
            self.request(|reply| Command::MutatePinnedMemory {
                scope,
                mutation,
                reply,
            })
            .await
        })
    }

    fn clear_pinned_memories(
        &self,
        scope: assistant_runtime::PinnedMemoryScope,
    ) -> StoreFuture<'_, assistant_runtime::PinnedMemoryCollection> {
        Box::pin(async move {
            self.request(|reply| Command::ClearPinnedMemories { scope, reply })
                .await
        })
    }

    fn submit_memory_request(
        &self,
        request: assistant_runtime::StoredMemoryRequest,
    ) -> StoreFuture<'_, assistant_runtime::MemoryRequestSubmission> {
        Box::pin(async move {
            self.request(|reply| Command::SubmitMemoryRequest { request, reply })
                .await
        })
    }

    fn list_memory_requests(
        &self,
        assistant_id: assistant_protocol::AssistantId,
    ) -> StoreFuture<'_, Vec<assistant_runtime::StoredMemoryRequest>> {
        Box::pin(async move {
            self.request(|reply| Command::ListMemoryRequests {
                assistant_id,
                reply,
            })
            .await
        })
    }

    fn resolve_memory_request(
        &self,
        assistant_id: assistant_protocol::AssistantId,
        request_id: String,
        resolution: assistant_runtime::MemoryRequestResolution,
    ) -> StoreFuture<'_, Option<PinnedMemoryMutationResult>> {
        Box::pin(async move {
            self.request(|reply| Command::ResolveMemoryRequest {
                assistant_id,
                request_id,
                resolution,
                reply,
            })
            .await
        })
    }

    fn register_workspace(
        &self,
        registration: NewWorkspaceRegistration,
    ) -> StoreFuture<'_, StoredWorkspace> {
        Box::pin(async move {
            self.request(|reply| Command::RegisterWorkspace {
                registration,
                reply,
            })
            .await
        })
    }

    fn update_workspace(&self, update: WorkspaceUpdate) -> StoreFuture<'_, StoredWorkspace> {
        Box::pin(async move {
            self.request(|reply| Command::UpdateWorkspace { update, reply })
                .await
        })
    }

    fn remove_workspace(&self, removal: WorkspaceRemoval) -> StoreFuture<'_, StoredWorkspace> {
        Box::pin(async move {
            self.request(|reply| Command::RemoveWorkspace { removal, reply })
                .await
        })
    }

    fn restore_workspace(
        &self,
        restoration: WorkspaceRestoration,
    ) -> StoreFuture<'_, StoredWorkspace> {
        Box::pin(async move {
            self.request(|reply| Command::RestoreWorkspace { restoration, reply })
                .await
        })
    }

    fn upload_attachment(&self, upload: NewAttachmentUpload) -> StoreFuture<'_, StoredAttachment> {
        Box::pin(async move {
            self.request(|reply| Command::UploadAttachment { upload, reply })
                .await
        })
    }

    fn create_session(&self, session: NewStoredSession) -> StoreFuture<'_, StoredSession> {
        Box::pin(async move {
            self.request(|reply| Command::CreateSession {
                session: Box::new(session),
                reply,
            })
            .await
        })
    }

    fn materialize_session(
        &self,
        materialization: NewStoredSessionMaterialization,
    ) -> StoreFuture<'_, StoredSessionMaterialization> {
        Box::pin(async move {
            self.request(|reply| Command::MaterializeSession {
                materialization: Box::new(materialization),
                reply,
            })
            .await
        })
    }

    fn get_session_materialization(
        &self,
        key: &assistant_protocol::IdempotencyKey,
    ) -> StoreFuture<'_, Option<StoredSessionMaterialization>> {
        let key = key.clone();
        Box::pin(async move {
            self.request(|reply| Command::GetSessionMaterialization { key, reply })
                .await
        })
    }

    fn fork_session(&self, fork: SessionFork) -> StoreFuture<'_, StoredSessionFork> {
        Box::pin(async move {
            self.request(|reply| Command::ForkSession {
                fork: Box::new(fork),
                reply,
            })
            .await
        })
    }

    fn inspect_session_deletion(
        &self,
        session_id: &SessionId,
    ) -> StoreFuture<'_, assistant_protocol::DeleteSessionImpact> {
        let session_id = session_id.clone();
        Box::pin(async move {
            self.request(|reply| Command::InspectSessionDeletion { session_id, reply })
                .await
        })
    }

    fn delete_session(&self, deletion: SessionDeletion) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::DeleteSession { deletion, reply })
                .await
        })
    }

    fn clear_session_history(
        &self,
        clear: SessionHistoryClear,
    ) -> StoreFuture<'_, SessionHistoryClearResult> {
        Box::pin(async move {
            self.request(|reply| Command::ClearSessionHistory {
                clear: Box::new(clear),
                reply,
            })
            .await
        })
    }

    fn prepare_session_compaction(
        &self,
        preparation: SessionHistoryCompactionPreparation,
    ) -> StoreFuture<'_, SessionHistoryCompactionPreparationResult> {
        Box::pin(async move {
            self.request(|reply| Command::PrepareSessionCompaction { preparation, reply })
                .await
        })
    }

    fn finish_session_compaction(
        &self,
        finish: SessionHistoryCompactionFinish,
    ) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::FinishSessionCompaction { finish, reply })
                .await
        })
    }

    fn create_child_task(&self, task: NewStoredChildTask) -> StoreFuture<'_, StoredChildTask> {
        Box::pin(async move {
            self.request(|reply| Command::CreateChildTask { task, reply })
                .await
        })
    }

    fn start_child_task(&self, start: ChildTaskStart) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::StartChildTask { start, reply })
                .await
        })
    }

    fn begin_child_tool_exchange(&self, pending: PendingChildToolExchange) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::BeginChildToolExchange { pending, reply })
                .await
        })
    }

    fn mark_child_tool_execution_started(
        &self,
        start: ChildToolExecutionStart,
    ) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::MarkChildToolExecutionStarted { start, reply })
                .await
        })
    }

    fn complete_child_tool_exchange(
        &self,
        completed: CompletedChildToolExchange,
    ) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::CompleteChildToolExchange { completed, reply })
                .await
        })
    }

    fn settle_child_task(&self, settlement: StoredChildTaskSettlement) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::SettleChildTask { settlement, reply })
                .await
        })
    }

    fn request_child_task_cancellation(
        &self,
        session_id: &SessionId,
        child_task_id: &ChildTaskId,
    ) -> StoreFuture<'_, StoredChildTask> {
        let session_id = session_id.clone();
        let child_task_id = child_task_id.clone();
        Box::pin(async move {
            self.request(|reply| Command::RequestChildTaskCancellation {
                session_id,
                child_task_id,
                reply,
            })
            .await
        })
    }

    fn load_child_conversation(
        &self,
        session_id: &SessionId,
        child_task_id: &ChildTaskId,
    ) -> StoreFuture<'_, agent_types::ConversationSnapshot> {
        let session_id = session_id.clone();
        let child_task_id = child_task_id.clone();
        Box::pin(async move {
            self.request(|reply| Command::LoadChildConversation {
                session_id,
                child_task_id,
                reply,
            })
            .await
        })
    }

    fn replace_context(
        &self,
        replacement: ContextReplacement,
    ) -> StoreFuture<'_, ContextReplacementResult> {
        Box::pin(async move {
            self.request(|reply| Command::ReplaceContext { replacement, reply })
                .await
        })
    }

    fn claim_input(
        &self,
        run: StoredRun,
        goal_resume: Option<GoalHeldInputResume>,
    ) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::ClaimInput {
                run,
                goal_resume: goal_resume.map(Box::new),
                reply,
            })
            .await
        })
    }

    fn new_conversation_identity_available(
        &self,
        session: &SessionId,
        identity: assistant_runtime::NewConversationIdentity,
    ) -> StoreFuture<'_, bool> {
        let session_id = session.clone();
        Box::pin(async move {
            self.request(|reply| Command::CheckConversationIdentity {
                session_id,
                identity,
                reply,
            })
            .await
        })
    }

    fn load_run_conversation(
        &self,
        session: &SessionId,
        run: &RunId,
    ) -> StoreFuture<'_, assistant_runtime::StoredConversationRawWindow> {
        let session_id = session.clone();
        let run_id = run.clone();
        Box::pin(async move {
            self.request(|reply| Command::LoadRunConversation {
                session_id,
                run_id,
                reply,
            })
            .await
        })
    }

    fn find_request_acceptance(
        &self,
        session: &SessionId,
        key: &assistant_protocol::IdempotencyKey,
    ) -> StoreFuture<'_, Option<assistant_runtime::StoredRequestAcceptance>> {
        let session_id = session.clone();
        let key = key.clone();
        Box::pin(async move {
            self.request(|reply| Command::FindRequestAcceptance {
                session_id,
                key,
                reply,
            })
            .await
        })
    }

    fn accept_assistant_message(
        &self,
        send: assistant_runtime::PeerSend,
        input: Option<NewStoredInput>,
    ) -> StoreFuture<'_, assistant_runtime::PeerAdmission> {
        Box::pin(async move {
            self.request(|reply| Command::AcceptAssistantMessage {
                send: Box::new(send),
                input: input.map(Box::new),
                reply,
            })
            .await
        })
    }

    fn accept_input(&self, input: NewStoredInput) -> StoreFuture<'_, AcceptedInput> {
        Box::pin(async move {
            self.request(|reply| Command::AcceptInput {
                input: Box::new(input),
                reply,
            })
            .await
        })
    }

    fn accept_input_batch(
        &self,
        inputs: Vec<NewStoredInput>,
    ) -> StoreFuture<'_, Vec<AcceptedInput>> {
        Box::pin(async move {
            self.request(|reply| Command::AcceptInputBatch { inputs, reply })
                .await
        })
    }

    fn accept_session_command(
        &self,
        command: NewStoredSessionCommand,
    ) -> StoreFuture<'_, AcceptedStoredSessionCommand> {
        Box::pin(async move {
            self.request(|reply| Command::AcceptSessionControl {
                command: Box::new(command),
                reply,
            })
            .await
        })
    }

    fn cancel_queued_input(
        &self,
        session_id: &SessionId,
        input_id: &InputId,
    ) -> StoreFuture<'_, ()> {
        let session_id = session_id.clone();
        let input_id = input_id.clone();
        Box::pin(async move {
            self.request(|reply| Command::CancelQueuedInput {
                session_id,
                input_id,
                reply,
            })
            .await
        })
    }

    fn prioritize_queued_input(&self, change: QueuePriorityChange) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::PrioritizeQueuedInput { change, reply })
                .await
        })
    }

    fn create_run_attempt(&self, attempt: NewStoredRunAttempt) -> StoreFuture<'_, StoredRun> {
        Box::pin(async move {
            self.request(|reply| Command::CreateRunAttempt { attempt, reply })
                .await
        })
    }

    fn commit_user_message(&self, commit: UserMessageCommit) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::CommitUserMessage { commit, reply })
                .await
        })
    }

    fn commit_session_command(
        &self,
        commit: SessionCommandCommit,
    ) -> StoreFuture<'_, StoredSessionCommand> {
        Box::pin(async move {
            self.request(|reply| Command::CommitSessionControl {
                commit: Box::new(commit),
                reply,
            })
            .await
        })
    }

    fn commit_run_continuation(
        &self,
        continuation: StoredRunContinuation,
    ) -> StoreFuture<'_, StoredRunContinuationResult> {
        Box::pin(async move {
            self.request(|reply| Command::CommitRunContinuation {
                continuation: Box::new(continuation),
                reply,
            })
            .await
        })
    }

    fn settle_run(
        &self,
        settlement: StoredRunSettlement,
    ) -> StoreFuture<'_, StoredRunSettlementResult> {
        Box::pin(async move {
            self.request(|reply| Command::SettleRun {
                settlement: Box::new(settlement),
                reply,
            })
            .await
        })
    }

    fn reconcile_terminal_run_input(
        &self,
        reconciliation: StoredTerminalRunInputReconciliation,
    ) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::ReconcileTerminalRunInput {
                reconciliation: Box::new(reconciliation),
                reply,
            })
            .await
        })
    }

    fn stop_goal(&self, stop: GoalStop) -> StoreFuture<'_, GoalStopResult> {
        Box::pin(async move {
            self.request(|reply| Command::StopGoal { stop, reply })
                .await
        })
    }

    fn clear_goal(&self, clear: GoalClear) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::ClearGoal { clear, reply })
                .await
        })
    }

    fn resume_goal_with_held_input(
        &self,
        resume: GoalHeldInputResume,
    ) -> StoreFuture<'_, GoalHeldInputResumeResult> {
        Box::pin(async move {
            self.request(|reply| Command::ResumeGoalWithHeldInput { resume, reply })
                .await
        })
    }

    fn begin_tool_exchange(&self, pending: PendingToolExchange) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::BeginToolExchange { pending, reply })
                .await
        })
    }

    fn mark_tool_execution_started(&self, start: ToolExecutionStart) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::MarkToolExecutionStarted { start, reply })
                .await
        })
    }

    fn complete_tool_exchange(&self, completed: CompletedToolExchange) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::CompleteToolExchange { completed, reply })
                .await
        })
    }

    fn load_execution_window(
        &self,
        session_id: &SessionId,
    ) -> StoreFuture<'_, assistant_runtime::ExecutionWindow> {
        let session_id = session_id.clone();
        Box::pin(async move {
            self.request(|reply| Command::LoadExecutionWindow { session_id, reply })
                .await
        })
    }

    fn load_conversation(
        &self,
        session_id: &SessionId,
    ) -> StoreFuture<'_, agent_types::ConversationSnapshot> {
        let session_id = session_id.clone();
        Box::pin(async move {
            self.request(|reply| Command::LoadConversation { session_id, reply })
                .await
        })
    }

    fn get_conversation_usage(
        &self,
        owner: assistant_protocol::ConversationOwner,
    ) -> StoreFuture<'_, assistant_runtime::StoredConversationUsage> {
        Box::pin(async move {
            self.request(|reply| Command::GetConversationUsage { owner, reply })
                .await
        })
    }

    fn get_session_usage(&self, session_id: &SessionId) -> StoreFuture<'_, StoredSessionUsage> {
        let session_id = session_id.clone();
        Box::pin(async move {
            self.request(|reply| Command::GetSessionUsage { session_id, reply })
                .await
        })
    }

    fn load_conversation_window(
        &self,
        request: ConversationWindowRequest,
    ) -> StoreFuture<'_, StoredConversationWindow> {
        Box::pin(async move {
            self.request(|reply| Command::LoadConversationWindow { request, reply })
                .await
        })
    }

    fn read_conversation_navigation(
        &self,
        request: ConversationNavigationRequest,
    ) -> StoreFuture<'_, StoredConversationNavigation> {
        Box::pin(async move {
            self.request(|reply| Command::ReadConversationNavigation { request, reply })
                .await
        })
    }

    fn load_conversation_raw_window(
        &self,
        request: ConversationRawWindowRequest,
    ) -> StoreFuture<'_, StoredConversationRawWindow> {
        Box::pin(async move {
            self.request(|reply| Command::LoadConversationRawWindow { request, reply })
                .await
        })
    }

    fn locate_conversation_message(
        &self,
        request: ConversationMessageLocationRequest,
    ) -> StoreFuture<'_, Option<StoredConversationMessageLocation>> {
        Box::pin(async move {
            self.request(|reply| Command::LocateConversationMessage { request, reply })
                .await
        })
    }

    fn search_conversations(
        &self,
        request: ConversationSearchRequest,
    ) -> StoreFuture<'_, ConversationSearchPage> {
        Box::pin(async move {
            self.request(|reply| Command::SearchConversations { request, reply })
                .await
        })
    }

    fn idle_work_sessions(
        &self,
        query: assistant_runtime::IdleWorkSessionQuery,
    ) -> StoreFuture<'_, Vec<assistant_runtime::IdleWorkSession>> {
        Box::pin(async move {
            self.request(|reply| Command::IdleWorkSessions { query, reply })
                .await
        })
    }

    fn set_session_archive(&self, change: ArchiveChange) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::SetSessionArchive { change, reply })
                .await
        })
    }

    fn set_session_proxy(&self, change: SessionProxyChange) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::SetSessionProxy { change, reply })
                .await
        })
    }

    fn rename_session(&self, change: SessionTitleChange) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::RenameSession { change, reply })
                .await
        })
    }

    fn disable_automatic_title(&self, session_id: &SessionId) -> StoreFuture<'_, ()> {
        let session_id = session_id.clone();
        Box::pin(async move {
            self.request(|reply| Command::DisableAutomaticTitle { session_id, reply })
                .await
        })
    }

    fn commit_session_title_generation(
        &self,
        commit: SessionTitleGenerationCommit,
    ) -> StoreFuture<'_, SessionTitleGenerationCommitResult> {
        Box::pin(async move {
            self.request(|reply| Command::CommitSessionTitleGeneration { commit, reply })
                .await
        })
    }

    fn set_session_pinned(&self, change: SessionPinnedChange) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::SetSessionPinned { change, reply })
                .await
        })
    }

    fn set_message_feedback(&self, change: MessageFeedbackChange) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::SetMessageFeedback { change, reply })
                .await
        })
    }

    fn load_message_feedback(
        &self,
        session_id: &SessionId,
    ) -> StoreFuture<'_, Vec<StoredMessageFeedback>> {
        let session_id = session_id.clone();
        Box::pin(async move {
            self.request(|reply| Command::LoadMessageFeedback { session_id, reply })
                .await
        })
    }

    fn set_session_model(&self, change: ModelChange) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::SetSessionModel { change, reply })
                .await
        })
    }

    fn set_session_reasoning_effort(&self, change: ReasoningEffortChange) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::SetSessionReasoningEffort { change, reply })
                .await
        })
    }

    fn set_session_variant(&self, change: VariantChange) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::SetSessionVariant { change, reply })
                .await
        })
    }

    fn set_session_approval_mode(&self, change: ApprovalModeChange) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            self.request(|reply| Command::SetSessionApprovalMode { change, reply })
                .await
        })
    }

    fn rewrite_from_user(&self, rewrite: ConversationRewrite) -> StoreFuture<'_, RewriteResult> {
        Box::pin(async move {
            self.request(|reply| Command::RewriteFromUser {
                rewrite: Box::new(rewrite),
                reply,
            })
            .await
        })
    }

    fn shutdown(&self) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            let (reply, result) = oneshot::channel();
            if let Err(error) = self.begin_shutdown(Command::Shutdown { reply }).await {
                let _ = self.join_worker().await;
                return Err(error);
            }
            match result.await {
                Ok(outcome) => outcome?,
                Err(_) if self.is_closing.load(std::sync::atomic::Ordering::Acquire) => {}
                Err(_) => return Err(worker_unavailable()),
            }
            self.join_worker().await
        })
    }
}
