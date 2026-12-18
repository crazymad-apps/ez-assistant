//! Runtime 异常收敛测试使用的易失 Store 包装；不接触真实 Runtime Home。

use std::sync::{
    Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use agent_types::ConversationSnapshot;
use assistant_protocol::{ChildTaskId, InputId, SessionId};
use tokio::sync::Notify;

use crate::{
    AcceptedInput, ApprovalModeChange, ArchiveChange, ChildTaskStart, ChildToolExecutionStart,
    CompletedChildToolExchange, CompletedToolExchange, ContextReplacement,
    ContextReplacementResult, ConversationMessageLocationRequest, ConversationRawWindowRequest,
    ConversationRewrite, ConversationSearchPage, ConversationSearchRequest,
    ConversationWindowRequest, MemoryContextSnapshot, MessageFeedbackChange, ModelChange,
    NewAttachmentUpload, NewStoredChildTask, NewStoredInput, NewStoredRunAttempt, NewStoredSession,
    NewStoredSessionMaterialization, NewWorkspaceRegistration, PendingChildToolExchange,
    PendingToolExchange, PersonaMutation, PersonaSnapshot, PinnedMemoryMutation,
    PinnedMemoryMutationResult, QueuePriorityChange, RecoveredRuntime, RewriteResult, RuntimeStore,
    SessionDeletion, SessionFork, SessionHistoryClear, SessionHistoryClearResult,
    SessionHistoryCompactionFinish, SessionHistoryCompactionPreparation,
    SessionHistoryCompactionPreparationResult, SessionPinnedChange, SessionTitleChange,
    SessionTitleGenerationCommit, SessionTitleGenerationCommitResult, SkillNameState,
    SkillNameStateChange, StoreError, StoreErrorKind, StoreFuture, StoredAttachment,
    StoredChildTask, StoredChildTaskSettlement, StoredConversationMessageLocation,
    StoredConversationRawWindow, StoredConversationWindow, StoredMessageFeedback, StoredRun,
    StoredRunContinuation, StoredRunContinuationResult, StoredRunSettlement, StoredSession,
    StoredSessionFork, StoredSessionMaterialization, StoredSessionUsage, StoredWorkPlan,
    StoredWorkspace, UserMessageCommit, VariantChange, WorkPlanClear, WorkPlanMutation,
    WorkPlanMutationResult, WorkspaceRemoval, WorkspaceRestoration, WorkspaceUpdate,
    storage::{ToolExecutionStart, VolatileRuntimeStore},
};

type ContextWriteHook =
    Box<dyn Fn(&crate::ContextReplacementTarget, Option<&ContextReplacementResult>) + Send + Sync>;

type ChildWriteHook = Box<dyn Fn(&'static str) + Send + Sync>;

pub(super) struct FaultInjectingStore {
    inner: VolatileRuntimeStore,
    panic_next_settlement: AtomicBool,
    fail_settlement: bool,
    pub(super) fail_next_begin: AtomicBool,
    pub(super) feedback_failure: AtomicUsize,
    pub(super) fail_next_history_binding: AtomicBool,
    hang_shutdown: bool,
    shutdown_called: AtomicBool,
    unavailable_session: Mutex<Option<SessionId>>,
    pending_title_on_recovery: AtomicBool,
    fail_next_skill_state_load: AtomicBool,
    block_next_model_config_load: AtomicBool,
    model_config_load_entered: Notify,
    release_model_config_load: Notify,
    conversation_loads: AtomicUsize,
    pub(super) main_history_loads: AtomicUsize,
    pub(super) child_history_loads: AtomicUsize,
    session_loads: Mutex<Vec<SessionId>>,
    full_loads: AtomicUsize,
    pub(super) window_read_hook: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    pub(super) summary_read_hook: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    block_next_summary: AtomicBool,
    summary_entered: Notify,
    release_summary: Notify,
    pub(super) child_write_hook: Mutex<Option<ChildWriteHook>>,
    pub(super) context_write_hook: Mutex<Option<ContextWriteHook>>,
    pub(super) compaction_error: Mutex<Option<StoreError>>,
    pub(super) compaction_finishes: AtomicUsize,
}

impl FaultInjectingStore {
    pub(super) fn contains_child_control(&self, id: &ChildTaskId) -> Result<bool, StoreError> {
        self.inner.contains_child_control(id)
    }

    pub(super) fn selection_control_counts(
        &self,
        id: &SessionId,
    ) -> Result<(usize, usize), StoreError> {
        self.inner.selection_control_counts(id)
    }

    pub(super) fn healthy() -> Self {
        Self {
            inner: VolatileRuntimeStore::default(),
            panic_next_settlement: AtomicBool::new(false),
            fail_settlement: false,
            fail_next_begin: AtomicBool::new(false),
            feedback_failure: AtomicUsize::new(0),
            fail_next_history_binding: AtomicBool::new(false),
            hang_shutdown: false,
            shutdown_called: AtomicBool::new(false),
            unavailable_session: Mutex::new(None),
            pending_title_on_recovery: AtomicBool::new(false),
            fail_next_skill_state_load: AtomicBool::new(false),
            block_next_model_config_load: AtomicBool::new(false),
            model_config_load_entered: Notify::new(),
            release_model_config_load: Notify::new(),
            conversation_loads: AtomicUsize::new(0),
            main_history_loads: AtomicUsize::new(0),
            child_history_loads: AtomicUsize::new(0),
            session_loads: Mutex::new(Vec::new()),
            full_loads: AtomicUsize::new(0),
            window_read_hook: Mutex::new(None),
            summary_read_hook: Mutex::new(None),
            block_next_summary: AtomicBool::new(false),
            summary_entered: Notify::new(),
            release_summary: Notify::new(),
            child_write_hook: Mutex::new(None),
            context_write_hook: Mutex::new(None),
            compaction_error: Mutex::new(None),
            compaction_finishes: AtomicUsize::new(0),
        }
    }

    pub(super) fn panic_once_on_settlement() -> Self {
        Self {
            inner: VolatileRuntimeStore::default(),
            panic_next_settlement: AtomicBool::new(true),
            fail_settlement: false,
            fail_next_begin: AtomicBool::new(false),
            feedback_failure: AtomicUsize::new(0),
            fail_next_history_binding: AtomicBool::new(false),
            hang_shutdown: false,
            shutdown_called: AtomicBool::new(false),
            unavailable_session: Mutex::new(None),
            pending_title_on_recovery: AtomicBool::new(false),
            fail_next_skill_state_load: AtomicBool::new(false),
            block_next_model_config_load: AtomicBool::new(false),
            model_config_load_entered: Notify::new(),
            release_model_config_load: Notify::new(),
            conversation_loads: AtomicUsize::new(0),
            main_history_loads: AtomicUsize::new(0),
            child_history_loads: AtomicUsize::new(0),
            session_loads: Mutex::new(Vec::new()),
            full_loads: AtomicUsize::new(0),
            window_read_hook: Mutex::new(None),
            summary_read_hook: Mutex::new(None),
            block_next_summary: AtomicBool::new(false),
            summary_entered: Notify::new(),
            release_summary: Notify::new(),
            child_write_hook: Mutex::new(None),
            context_write_hook: Mutex::new(None),
            compaction_error: Mutex::new(None),
            compaction_finishes: AtomicUsize::new(0),
        }
    }

    pub(super) fn fail_settlement() -> Self {
        Self {
            inner: VolatileRuntimeStore::default(),
            panic_next_settlement: AtomicBool::new(false),
            fail_settlement: true,
            fail_next_begin: AtomicBool::new(false),
            feedback_failure: AtomicUsize::new(0),
            fail_next_history_binding: AtomicBool::new(false),
            hang_shutdown: false,
            shutdown_called: AtomicBool::new(false),
            unavailable_session: Mutex::new(None),
            pending_title_on_recovery: AtomicBool::new(false),
            fail_next_skill_state_load: AtomicBool::new(false),
            block_next_model_config_load: AtomicBool::new(false),
            model_config_load_entered: Notify::new(),
            release_model_config_load: Notify::new(),
            conversation_loads: AtomicUsize::new(0),
            main_history_loads: AtomicUsize::new(0),
            child_history_loads: AtomicUsize::new(0),
            session_loads: Mutex::new(Vec::new()),
            full_loads: AtomicUsize::new(0),
            window_read_hook: Mutex::new(None),
            summary_read_hook: Mutex::new(None),
            block_next_summary: AtomicBool::new(false),
            summary_entered: Notify::new(),
            release_summary: Notify::new(),
            child_write_hook: Mutex::new(None),
            context_write_hook: Mutex::new(None),
            compaction_error: Mutex::new(None),
            compaction_finishes: AtomicUsize::new(0),
        }
    }

    pub(super) fn hang_shutdown() -> Self {
        Self {
            inner: VolatileRuntimeStore::default(),
            panic_next_settlement: AtomicBool::new(false),
            fail_settlement: false,
            fail_next_begin: AtomicBool::new(false),
            feedback_failure: AtomicUsize::new(0),
            fail_next_history_binding: AtomicBool::new(false),
            hang_shutdown: true,
            shutdown_called: AtomicBool::new(false),
            unavailable_session: Mutex::new(None),
            pending_title_on_recovery: AtomicBool::new(false),
            fail_next_skill_state_load: AtomicBool::new(false),
            block_next_model_config_load: AtomicBool::new(false),
            model_config_load_entered: Notify::new(),
            release_model_config_load: Notify::new(),
            conversation_loads: AtomicUsize::new(0),
            main_history_loads: AtomicUsize::new(0),
            child_history_loads: AtomicUsize::new(0),
            session_loads: Mutex::new(Vec::new()),
            full_loads: AtomicUsize::new(0),
            window_read_hook: Mutex::new(None),
            summary_read_hook: Mutex::new(None),
            block_next_summary: AtomicBool::new(false),
            summary_entered: Notify::new(),
            release_summary: Notify::new(),
            child_write_hook: Mutex::new(None),
            context_write_hook: Mutex::new(None),
            compaction_error: Mutex::new(None),
            compaction_finishes: AtomicUsize::new(0),
        }
    }

    pub(super) fn pending_title_on_recovery(&self) {
        self.pending_title_on_recovery
            .store(true, Ordering::Release);
    }

    pub(super) fn fail_next_skill_state_load(&self) {
        self.fail_next_skill_state_load
            .store(true, Ordering::Release);
    }

    pub(super) fn block_next_summary_read(&self) {
        self.block_next_summary.store(true, Ordering::Release);
    }

    pub(super) async fn wait_for_summary_read(&self) {
        self.summary_entered.notified().await;
    }

    pub(super) fn release_summary_read(&self) {
        self.release_summary.notify_one();
    }

    pub(super) fn block_next_model_config_load(&self) {
        self.block_next_model_config_load
            .store(true, Ordering::Release);
    }

    pub(super) async fn wait_for_model_config_load(&self) {
        self.model_config_load_entered.notified().await;
    }

    pub(super) fn release_model_config_load(&self) {
        self.release_model_config_load.notify_one();
    }

    pub(super) fn force_terminal_run_with_queued_input(
        &self,
        run_id: &assistant_protocol::RunId,
        status: assistant_protocol::RunStatus,
        finished_at_ms: i64,
    ) {
        self.inner
            .force_terminal_run_with_queued_input(run_id, status, finished_at_ms)
            .expect("force terminal queued input fixture");
    }

    pub(super) fn loaded_session_ids(&self) -> Vec<SessionId> {
        self.session_loads.lock().expect("loads").clone()
    }
    pub(super) fn full_load_count(&self) -> usize {
        self.full_loads.load(Ordering::Acquire)
    }

    pub(super) fn conversation_load_count(&self) -> usize {
        self.conversation_loads.load(Ordering::Acquire)
    }

    pub(super) fn isolate_on_recovery(&self, session_id: SessionId) {
        *self.unavailable_session.lock().expect("isolation fixture") = Some(session_id);
    }

    pub(super) fn shutdown_called(&self) -> bool {
        self.shutdown_called.load(Ordering::Acquire)
    }
}

impl RuntimeStore for FaultInjectingStore {
    fn next_schedule_maintenance(
        &self,
        after: Option<String>,
    ) -> StoreFuture<'_, Option<(String, crate::ScheduleMaintenance)>> {
        self.inner.next_schedule_maintenance(after)
    }

    fn mark_schedule_deleting(&self, id: assistant_protocol::ScheduleId) -> StoreFuture<'_, bool> {
        self.inner.mark_schedule_deleting(id)
    }
    fn retire_legacy_controller(&self, id: assistant_protocol::SessionId) -> StoreFuture<'_, bool> {
        self.inner.retire_legacy_controller(id)
    }
    fn drop_schedule_report_target(
        &self,
        id: assistant_protocol::ScheduleExecutionId,
    ) -> StoreFuture<'_, ()> {
        self.inner.drop_schedule_report_target(id)
    }
    fn invalidate_schedule_targets(
        &self,
        target: assistant_protocol::ScheduleReportTarget,
    ) -> StoreFuture<'_, u32> {
        self.inner.invalidate_schedule_targets(target)
    }

    fn archive_schedule_result(
        &self,
        id: assistant_protocol::ScheduleExecutionId,
    ) -> StoreFuture<'_, ()> {
        self.inner.archive_schedule_result(id)
    }

    fn commit_schedule_report(
        &self,
        commit: crate::ScheduleReportCommit,
    ) -> StoreFuture<'_, Option<crate::AcceptedInput>> {
        self.inner.commit_schedule_report(commit)
    }

    fn finish_schedule_result(
        &self,
        id: assistant_protocol::ScheduleExecutionId,
    ) -> StoreFuture<'_, ()> {
        self.inner.finish_schedule_result(id)
    }

    fn resolve_schedule_file(
        &self,
        id: assistant_protocol::ScheduleExecutionId,
        file_id: String,
    ) -> StoreFuture<'_, Option<crate::ResolvedScheduleFile>> {
        self.inner.resolve_schedule_file(id, file_id)
    }

    fn next_schedule_due(&self) -> StoreFuture<'_, Option<crate::StoredSchedule>> {
        self.inner.next_schedule_due()
    }

    fn admit_schedule(
        &self,
        command: crate::ScheduleAdmission,
    ) -> StoreFuture<'_, crate::ScheduleAdmitted> {
        self.inner.admit_schedule(command)
    }

    fn settle_schedule_execution(
        &self,
        settlement: crate::ScheduleSettlement,
    ) -> StoreFuture<'_, ()> {
        self.inner.settle_schedule_execution(settlement)
    }

    fn recover_schedule_executions(&self, now: i64, cleanup_verified: bool) -> StoreFuture<'_, ()> {
        self.inner
            .recover_schedule_executions(now, cleanup_verified)
    }

    fn get_schedule_execution(
        &self,
        id: assistant_protocol::ScheduleExecutionId,
    ) -> StoreFuture<'_, Option<assistant_protocol::ScheduleExecution>> {
        self.inner.get_schedule_execution(id)
    }

    fn list_schedule_executions(
        &self,
        id: assistant_protocol::ScheduleId,
        offset: u32,
        limit: u32,
    ) -> StoreFuture<'_, Option<assistant_protocol::ListScheduleExecutionsResult>> {
        self.inner.list_schedule_executions(id, offset, limit)
    }

    fn list_schedules(
        &self,
        offset: u32,
        limit: u32,
        owner: Option<assistant_protocol::ScheduleOwner>,
    ) -> StoreFuture<'_, crate::StoredSchedulePage> {
        self.inner.list_schedules(offset, limit, owner)
    }
    fn get_schedule(
        &self,
        id: assistant_protocol::ScheduleId,
    ) -> StoreFuture<'_, Option<crate::StoredSchedule>> {
        self.inner.get_schedule(id)
    }
    fn insert_schedule(&self, schedule: crate::StoredSchedule) -> StoreFuture<'_, bool> {
        self.inner.insert_schedule(schedule)
    }
    fn replace_schedule(&self, schedule: crate::StoredSchedule) -> StoreFuture<'_, bool> {
        self.inner.replace_schedule(schedule)
    }
    fn delete_schedule(&self, id: assistant_protocol::ScheduleId) -> StoreFuture<'_, bool> {
        self.inner.delete_schedule(id)
    }

    fn publish_message_card(
        &self,
        card: crate::NewMessageCard,
    ) -> StoreFuture<'_, crate::StoredMessageCard> {
        self.inner.publish_message_card(card)
    }
    fn list_message_cards(
        &self,
        request: assistant_protocol::ListMessageCardsRequest,
    ) -> StoreFuture<'_, assistant_protocol::ListMessageCardsResult> {
        self.inner.list_message_cards(request)
    }
    fn get_message_card(
        &self,
        owner: assistant_protocol::ConversationOwner,
        id: String,
    ) -> StoreFuture<'_, Option<crate::StoredMessageCard>> {
        self.inner.get_message_card(owner, id)
    }
    fn save_message_card_snapshot(
        &self,
        write: crate::MessageCardSnapshotWrite,
    ) -> StoreFuture<'_, assistant_protocol::SaveMessageCardSnapshotResult> {
        self.inner.save_message_card_snapshot(write)
    }
    fn queued_input_ids(&self) -> StoreFuture<'_, Vec<assistant_protocol::InputId>> {
        self.inner.queued_input_ids()
    }

    fn load_conversation_history(
        &self,
        owner: assistant_protocol::ConversationOwner,
    ) -> StoreFuture<'_, crate::StoredConversationHistory> {
        if matches!(
            owner,
            assistant_protocol::ConversationOwner::MainSession { .. }
        ) {
            self.main_history_loads.fetch_add(1, Ordering::SeqCst);
        } else {
            self.child_history_loads.fetch_add(1, Ordering::SeqCst);
        }
        self.inner.load_conversation_history(owner)
    }
    fn load_feedback(
        &self,
        session_id: &SessionId,
    ) -> StoreFuture<'_, Vec<assistant_protocol::FeedbackRequestSnapshot>> {
        self.inner.load_feedback(session_id)
    }
    fn mutate_feedback(&self, mutation: crate::FeedbackMutation) -> StoreFuture<'_, ()> {
        let stage = if mutation.expected_status.is_none() {
            1
        } else {
            2
        };
        if self
            .feedback_failure
            .compare_exchange(stage, 0, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            return Box::pin(async {
                Err(StoreError::new(
                    StoreErrorKind::Unavailable,
                    "injected feedback failure",
                ))
            });
        }
        self.inner.mutate_feedback(mutation)
    }

    fn load_default_agent_shell(&self) -> StoreFuture<'_, Option<assistant_protocol::ShellKind>> {
        self.inner.load_default_agent_shell()
    }
    fn save_default_agent_shell(&self, kind: assistant_protocol::ShellKind) -> StoreFuture<'_, ()> {
        self.inner.save_default_agent_shell(kind)
    }
    fn load_providers(&self) -> StoreFuture<'_, Vec<crate::StoredProvider>> {
        self.inner.load_providers()
    }
    fn put_provider(&self, provider: crate::StoredProvider) -> StoreFuture<'_, ()> {
        self.inner.put_provider(provider)
    }
    fn replace_provider_model_catalog(
        &self,
        replacement: crate::ProviderModelCatalogReplacement,
    ) -> StoreFuture<'_, ()> {
        self.inner.replace_provider_model_catalog(replacement)
    }
    fn remove_provider(
        &self,
        id: assistant_protocol::ProviderInstanceId,
    ) -> StoreFuture<'_, assistant_protocol::ProviderUsage> {
        self.inner.remove_provider(id)
    }
    fn provider_usage(
        &self,
        id: assistant_protocol::ProviderInstanceId,
    ) -> StoreFuture<'_, assistant_protocol::ProviderUsage> {
        self.inner.provider_usage(id)
    }
    fn load_model_settings(&self) -> StoreFuture<'_, assistant_protocol::ModelSettings> {
        self.inner.load_model_settings()
    }
    fn save_model_settings(
        &self,
        settings: assistant_protocol::ModelSettings,
        server_history_key: Option<String>,
    ) -> StoreFuture<'_, ()> {
        self.inner.save_model_settings(settings, server_history_key)
    }
    fn invalidate_server_history_bindings(&self, key: String) -> StoreFuture<'_, ()> {
        if self.fail_next_history_binding.swap(false, Ordering::SeqCst) {
            return Box::pin(async {
                Err(StoreError::new(
                    StoreErrorKind::Unavailable,
                    "fixture history binding write failed",
                ))
            });
        }
        self.inner.invalidate_server_history_bindings(key)
    }

    fn get_model_fixed_config(
        &self,
        selection: assistant_protocol::ModelSelection,
    ) -> StoreFuture<'_, Option<assistant_protocol::ModelFixedConfig>> {
        Box::pin(async move {
            if self
                .block_next_model_config_load
                .swap(false, Ordering::AcqRel)
            {
                self.model_config_load_entered.notify_one();
                self.release_model_config_load.notified().await;
            }
            self.inner.get_model_fixed_config(selection).await
        })
    }
    fn list_model_fixed_configs(
        &self,
        id: assistant_protocol::ProviderInstanceId,
        offset: u32,
        limit: u32,
    ) -> StoreFuture<'_, Vec<assistant_protocol::ModelFixedConfig>> {
        self.inner.list_model_fixed_configs(id, offset, limit)
    }
    fn put_model_fixed_config(
        &self,
        config: assistant_protocol::ModelFixedConfig,
        server_history_key: Option<crate::FixedModelHistoryInvalidation>,
    ) -> StoreFuture<'_, ()> {
        self.inner
            .put_model_fixed_config(config, server_history_key)
    }
    fn reset_model_fixed_config(
        &self,
        selection: assistant_protocol::ModelSelection,
        server_history_key: Option<crate::FixedModelHistoryInvalidation>,
    ) -> StoreFuture<'_, ()> {
        self.inner
            .reset_model_fixed_config(selection, server_history_key)
    }

    fn search_conversation_titles(
        &self,
        request: ConversationSearchRequest,
    ) -> StoreFuture<'_, ConversationSearchPage<assistant_protocol::ConversationHistoryHit>> {
        self.inner.search_conversation_titles(request)
    }
    fn load_runtime_globals(&self) -> StoreFuture<'_, RecoveredRuntime> {
        self.inner.load_runtime_globals()
    }
    fn move_sidebar_item(
        &self,
        request: assistant_protocol::MoveSidebarItemRequest,
    ) -> StoreFuture<'_, ()> {
        self.inner.move_sidebar_item(request)
    }

    fn reset_sidebar_order(
        &self,
        request: assistant_protocol::ResetSidebarOrderRequest,
    ) -> StoreFuture<'_, ()> {
        self.inner.reset_sidebar_order(request)
    }

    fn query_workspaces(
        &self,
        request: assistant_protocol::ListWorkspacesRequest,
    ) -> StoreFuture<'_, crate::WorkspacePage> {
        self.inner.query_workspaces(request)
    }

    fn query_sidebar(
        &self,
        request: assistant_protocol::GetApplicationSnapshotRequest,
    ) -> StoreFuture<'_, crate::SidebarSnapshot> {
        self.inner.query_sidebar(request)
    }

    fn query_session_summaries(
        &self,
        query: crate::SessionSummaryQuery,
    ) -> StoreFuture<'_, Vec<assistant_protocol::SessionSummary>> {
        Box::pin(async move {
            let summaries = self.inner.query_session_summaries(query).await?;
            if self.block_next_summary.swap(false, Ordering::AcqRel) {
                self.summary_entered.notify_one();
                self.release_summary.notified().await;
            }
            if let Some(hook) = self.summary_read_hook.lock().unwrap().as_ref() {
                hook();
            }
            Ok(summaries)
        })
    }
    fn prepare_session_execution(
        &self,
        session_id: &SessionId,
    ) -> StoreFuture<'_, crate::LoadedSession> {
        let session_id = session_id.clone();
        Box::pin(async move {
            self.inner.prepare_session_execution(&session_id).await?;
            self.load_session_state(&session_id).await
        })
    }
    fn load_session_environment(
        &self,
        session_id: &SessionId,
    ) -> StoreFuture<'_, crate::SessionExecutionEnvironment> {
        self.inner.load_session_environment(session_id)
    }
    fn load_session_state(&self, session_id: &SessionId) -> StoreFuture<'_, crate::LoadedSession> {
        let session_id = session_id.clone();
        Box::pin(async move {
            self.session_loads
                .lock()
                .expect("loads")
                .push(session_id.clone());
            let mut loaded = self.inner.load_session_state(&session_id).await?;
            for session in &mut loaded.state.sessions {
                if self
                    .unavailable_session
                    .lock()
                    .expect("isolation fixture")
                    .as_ref()
                    == Some(&session.session_id)
                {
                    session.conversation_state = crate::StoredConversationState::Unavailable;
                }
                if self.pending_title_on_recovery.load(Ordering::Acquire) {
                    session.automatic_title_pending = true;
                }
            }
            Ok(loaded)
        })
    }

    fn register_paired_device(
        &self,
        device: crate::NewPairedDevice,
    ) -> StoreFuture<'_, crate::PairedDevice> {
        self.inner.register_paired_device(device)
    }

    fn rename_device(
        &self,
        change: crate::DeviceNameChange,
    ) -> StoreFuture<'_, crate::PairedDevice> {
        self.inner.rename_device(change)
    }

    fn revoke_device(
        &self,
        change: crate::DeviceRevocation,
    ) -> StoreFuture<'_, crate::DeviceRevocationResult> {
        self.inner.revoke_device(change)
    }

    fn assign_device(
        &self,
        change: crate::DeviceAssignment,
    ) -> StoreFuture<'_, crate::PairedDevice> {
        self.inner.assign_device(change)
    }

    fn set_pc_output_hosting(&self, change: crate::PcOutputHostingChange) -> StoreFuture<'_, bool> {
        self.inner.set_pc_output_hosting(change)
    }

    fn load_runtime(&self) -> StoreFuture<'_, RecoveredRuntime> {
        Box::pin(async move {
            self.full_loads.fetch_add(1, Ordering::AcqRel);
            let mut recovered = self.inner.load_runtime().await?;
            if let Some(id) = self
                .unavailable_session
                .lock()
                .expect("isolation fixture")
                .as_ref()
            {
                for session in &mut recovered.sessions {
                    if &session.session_id == id {
                        session.conversation_state = crate::StoredConversationState::Unavailable;
                    }
                }
            }
            if self.pending_title_on_recovery.load(Ordering::Acquire) {
                for session in &mut recovered.sessions {
                    session.automatic_title_pending = true;
                }
            }
            Ok(recovered)
        })
    }

    fn load_memory_context(&self) -> StoreFuture<'_, MemoryContextSnapshot> {
        self.inner.load_memory_context()
    }

    fn list_skill_name_states(&self) -> StoreFuture<'_, Vec<SkillNameState>> {
        if self
            .fail_next_skill_state_load
            .swap(false, Ordering::AcqRel)
        {
            return Box::pin(std::future::ready(Err(StoreError::new(
                StoreErrorKind::Unavailable,
                "injected skill state load failure",
            ))));
        }
        self.inner.list_skill_name_states()
    }

    fn set_skill_enabled(&self, change: SkillNameStateChange) -> StoreFuture<'_, SkillNameState> {
        self.inner.set_skill_enabled(change)
    }

    fn chat_messages(
        &self,
        assistant_id: assistant_protocol::AssistantId,
        read: crate::ChatRead,
    ) -> StoreFuture<'_, Vec<assistant_protocol::AssistantChatMessage>> {
        self.inner.chat_messages(assistant_id, read)
    }

    fn browse_chat(
        &self,
        assistant_id: assistant_protocol::AssistantId,
        browse: crate::ChatBrowse,
    ) -> StoreFuture<'_, crate::ChatBrowseResult> {
        self.inner.browse_chat(assistant_id, browse)
    }
    fn append_chat_message(
        &self,
        message: crate::NewChatMessage,
    ) -> StoreFuture<'_, assistant_protocol::AssistantChatMessage> {
        self.inner.append_chat_message(message)
    }
    fn record_chat_handoff(&self, handoff: crate::ChatHandoff) -> StoreFuture<'_, ()> {
        self.inner.record_chat_handoff(handoff)
    }
    fn save_chat_file(
        &self,
        request: crate::NewChatFile,
    ) -> StoreFuture<'_, assistant_protocol::AssistantChatFile> {
        self.inner.save_chat_file(request)
    }
    fn get_chat_file(
        &self,
        assistant_id: assistant_protocol::AssistantId,
        file_id: assistant_protocol::AssistantFileId,
    ) -> StoreFuture<'_, Option<crate::StoredChatFile>> {
        self.inner.get_chat_file(assistant_id, file_id)
    }
    fn import_session_files(
        &self,
        request: crate::ImportSessionFiles,
    ) -> StoreFuture<'_, Vec<crate::StoredAttachment>> {
        self.inner.import_session_files(request)
    }
    fn link_chat_file(
        &self,
        link: crate::ChatFileLink,
    ) -> StoreFuture<'_, crate::StoredAttachment> {
        self.inner.link_chat_file(link)
    }
    fn assistant_deletion_scope(
        &self,
        id: assistant_protocol::AssistantId,
    ) -> StoreFuture<'_, Option<crate::AssistantDeletionScope>> {
        self.inner.assistant_deletion_scope(id)
    }
    fn mark_assistant_deleting(
        &self,
        id: assistant_protocol::AssistantId,
        now: i64,
    ) -> StoreFuture<'_, ()> {
        self.inner.mark_assistant_deleting(id, now)
    }
    fn finish_assistant_deletion(
        &self,
        id: assistant_protocol::AssistantId,
    ) -> StoreFuture<'_, Vec<AcceptedInput>> {
        self.inner.finish_assistant_deletion(id)
    }
    fn set_assistant_avatar(
        &self,
        id: assistant_protocol::AssistantId,
        upload: crate::StagedBlobUpload,
        now: i64,
    ) -> StoreFuture<'_, ()> {
        self.inner.set_assistant_avatar(id, upload, now)
    }
    fn assistant_avatar(
        &self,
        id: assistant_protocol::AssistantId,
    ) -> StoreFuture<'_, Option<crate::StoredAssistantAvatar>> {
        self.inner.assistant_avatar(id)
    }
    fn expire_chat_files(&self, cutoff: i64) -> StoreFuture<'_, ()> {
        self.inner.expire_chat_files(cutoff)
    }
    fn assistants(
        &self,
        lookup: crate::AssistantLookup,
    ) -> StoreFuture<'_, Vec<crate::StoredAssistant>> {
        self.inner.assistants(lookup)
    }
    fn update_assistant(
        &self,
        snapshot: assistant_protocol::AssistantSnapshot,
    ) -> StoreFuture<'_, ()> {
        self.inner.update_assistant(snapshot)
    }
    fn pending_capability_backfills(
        &self,
    ) -> StoreFuture<'_, Vec<assistant_protocol::AssistantId>> {
        self.inner.pending_capability_backfills()
    }
    fn finish_capability_backfill(
        &self,
        id: assistant_protocol::AssistantId,
        capabilities: Option<assistant_protocol::AssistantCapabilities>,
    ) -> StoreFuture<'_, ()> {
        self.inner.finish_capability_backfill(id, capabilities)
    }

    fn assistant_channels(&self) -> StoreFuture<'_, Vec<crate::StoredAssistantChannel>> {
        self.inner.assistant_channels()
    }

    fn insert_assistant_channel(
        &self,
        channel: crate::NewAssistantChannel,
    ) -> StoreFuture<'_, crate::StoredAssistantChannel> {
        self.inner.insert_assistant_channel(channel)
    }

    fn pending_chat_deliveries(
        &self,
        assistant_id: assistant_protocol::AssistantId,
    ) -> StoreFuture<'_, Vec<crate::StoredChatDelivery>> {
        self.inner.pending_chat_deliveries(assistant_id)
    }

    fn update_chat_delivery(&self, update: crate::ChatDeliveryUpdate) -> StoreFuture<'_, ()> {
        self.inner.update_chat_delivery(update)
    }

    fn recover_chat_deliveries(&self) -> StoreFuture<'_, Vec<assistant_protocol::AssistantId>> {
        self.inner.recover_chat_deliveries()
    }

    fn set_channel_owner(
        &self,
        channel_id: assistant_protocol::AssistantChannelId,
        owner: Option<crate::ChannelOwnerBinding>,
        updated_at_ms: i64,
    ) -> StoreFuture<'_, Option<crate::StoredAssistantChannel>> {
        self.inner
            .set_channel_owner(channel_id, owner, updated_at_ms)
    }

    fn set_channel_reception(
        &self,
        channel_id: assistant_protocol::AssistantChannelId,
        reception: assistant_protocol::AssistantChannelReception,
        updated_at_ms: i64,
    ) -> StoreFuture<'_, Option<crate::StoredAssistantChannel>> {
        self.inner
            .set_channel_reception(channel_id, reception, updated_at_ms)
    }
    fn set_group_reception(
        &self,
        contact_id: assistant_protocol::AssistantContactId,
        reception: assistant_protocol::AssistantChannelReception,
        updated_at_ms: i64,
    ) -> StoreFuture<'_, Option<crate::StoredAssistantContact>> {
        self.inner
            .set_group_reception(contact_id, reception, updated_at_ms)
    }
    fn upsert_assistant_contact(
        &self,
        contact: crate::NewAssistantContact,
    ) -> StoreFuture<'_, crate::StoredAssistantContact> {
        self.inner.upsert_assistant_contact(contact)
    }
    fn assistant_contacts(
        &self,
        assistant_id: assistant_protocol::AssistantId,
    ) -> StoreFuture<'_, Vec<crate::StoredAssistantContact>> {
        self.inner.assistant_contacts(assistant_id)
    }
    fn set_assistant_channel_activation(
        &self,
        activation: crate::ChannelActivation,
    ) -> StoreFuture<'_, Option<crate::StoredAssistantChannel>> {
        self.inner.set_assistant_channel_activation(activation)
    }

    fn list_custom_agents(&self) -> StoreFuture<'_, Vec<crate::StoredCustomAgent>> {
        self.inner.list_custom_agents()
    }

    fn mutate_custom_agent(
        &self,
        mutation: crate::CustomAgentMutation,
    ) -> StoreFuture<'_, Option<crate::StoredCustomAgent>> {
        self.inner.mutate_custom_agent(mutation)
    }

    fn list_plugins(&self) -> StoreFuture<'_, Vec<crate::StoredPlugin>> {
        self.inner.list_plugins()
    }

    fn change_plugin_settings(
        &self,
        change: crate::PluginSettingsChange,
    ) -> StoreFuture<'_, crate::StoredPlugin> {
        self.inner.change_plugin_settings(change)
    }

    fn list_plugin_operations(&self) -> StoreFuture<'_, Vec<crate::StoredPluginOperation>> {
        self.inner.list_plugin_operations()
    }

    fn accept_plugin_operation(
        &self,
        operation: crate::StoredPluginOperation,
    ) -> StoreFuture<'_, crate::StoredPluginOperation> {
        self.inner.accept_plugin_operation(operation)
    }

    fn advance_plugin_operation(
        &self,
        update: crate::PluginOperationUpdate,
    ) -> StoreFuture<'_, crate::StoredPluginOperation> {
        self.inner.advance_plugin_operation(update)
    }

    fn load_work_plan(&self, session_id: &SessionId) -> StoreFuture<'_, Option<StoredWorkPlan>> {
        self.inner.load_work_plan(session_id)
    }

    fn mutate_work_plan(
        &self,
        mutation: WorkPlanMutation,
    ) -> StoreFuture<'_, WorkPlanMutationResult> {
        self.inner.mutate_work_plan(mutation)
    }

    fn clear_work_plan(&self, clear: WorkPlanClear) -> StoreFuture<'_, ()> {
        self.inner.clear_work_plan(clear)
    }

    fn get_persona(&self) -> StoreFuture<'_, PersonaSnapshot> {
        self.inner.get_persona()
    }

    fn set_persona(&self, mutation: PersonaMutation) -> StoreFuture<'_, PersonaSnapshot> {
        self.inner.set_persona(mutation)
    }

    fn list_permission_grants(
        &self,
        include_exhausted: bool,
    ) -> StoreFuture<'_, Vec<crate::StoredPermissionGrant>> {
        self.inner.list_permission_grants(include_exhausted)
    }

    fn create_permission_grant(
        &self,
        grant: crate::StoredPermissionGrant,
    ) -> StoreFuture<'_, crate::StoredPermissionGrant> {
        self.inner.create_permission_grant(grant)
    }

    fn consume_permission_grant(
        &self,
        grant_id: &str,
        consumed_at_ms: i64,
    ) -> StoreFuture<'_, Option<crate::StoredPermissionGrant>> {
        self.inner
            .consume_permission_grant(grant_id, consumed_at_ms)
    }

    fn revoke_permission_grant(&self, grant_id: &str) -> StoreFuture<'_, bool> {
        self.inner.revoke_permission_grant(grant_id)
    }

    fn assistant_groups(
        &self,
        lookup: crate::GroupLookup,
    ) -> StoreFuture<'_, Vec<crate::StoredGroup>> {
        self.inner.assistant_groups(lookup)
    }
    fn assistant_peer_summaries(
        &self,
        assistant_id: assistant_protocol::AssistantId,
    ) -> StoreFuture<'_, Vec<assistant_protocol::AssistantDebugPeer>> {
        self.inner.assistant_peer_summaries(assistant_id)
    }
    fn assistant_peer_exchanges(
        &self,
        query: crate::PeerExchangeQuery,
    ) -> StoreFuture<'_, Vec<assistant_protocol::AssistantPeerExchange>> {
        self.inner.assistant_peer_exchanges(query)
    }

    fn save_assistant_group(
        &self,
        change: crate::GroupChange,
    ) -> StoreFuture<'_, Option<crate::StoredGroup>> {
        self.inner.save_assistant_group(change)
    }

    fn group_messages(
        &self,
        read: crate::GroupRead,
    ) -> StoreFuture<'_, Vec<assistant_protocol::AssistantGroupMessage>> {
        self.inner.group_messages(read)
    }

    fn append_group_message(
        &self,
        message: crate::NewGroupMessage,
    ) -> StoreFuture<'_, assistant_protocol::AssistantGroupMessage> {
        self.inner.append_group_message(message)
    }

    fn save_group_file(
        &self,
        file: crate::NewGroupFile,
    ) -> StoreFuture<'_, assistant_protocol::AssistantChatFile> {
        self.inner.save_group_file(file)
    }

    fn get_group_file(
        &self,
        group_id: assistant_protocol::AssistantGroupId,
        file_id: assistant_protocol::AssistantFileId,
    ) -> StoreFuture<'_, Option<crate::StoredChatFile>> {
        self.inner.get_group_file(group_id, file_id)
    }

    fn link_group_file(
        &self,
        link: crate::GroupFileLink,
    ) -> StoreFuture<'_, crate::StoredAttachment> {
        self.inner.link_group_file(link)
    }

    fn pending_group_handoffs(
        &self,
        assistant_id: assistant_protocol::AssistantId,
    ) -> StoreFuture<'_, Vec<crate::PendingGroupHandoff>> {
        self.inner.pending_group_handoffs(assistant_id)
    }

    fn record_group_handoff(&self, handoff: crate::GroupHandoff) -> StoreFuture<'_, ()> {
        self.inner.record_group_handoff(handoff)
    }

    fn assistant_matters(
        &self,
        query: crate::MatterQuery,
    ) -> StoreFuture<'_, Vec<crate::StoredMatter>> {
        self.inner.assistant_matters(query)
    }

    fn save_matter(&self, change: crate::MatterChange) -> StoreFuture<'_, crate::StoredMatter> {
        self.inner.save_matter(change)
    }

    fn matter_digest_states(&self) -> StoreFuture<'_, Vec<crate::MatterDigestState>> {
        self.inner.matter_digest_states()
    }

    fn commit_matter_digest(
        &self,
        commit: crate::MatterDigestCommit,
    ) -> StoreFuture<'_, Option<crate::AcceptedInput>> {
        self.inner.commit_matter_digest(commit)
    }

    fn subscriptions(
        &self,
        query: crate::SubscriptionQuery,
    ) -> StoreFuture<'_, Vec<crate::SubscriptionState>> {
        self.inner.subscriptions(query)
    }

    fn save_subscription(&self, change: crate::SubscriptionChange) -> StoreFuture<'_, bool> {
        self.inner.save_subscription(change)
    }

    fn accept_subscription_event(
        &self,
        event: crate::NewSubscriptionEvent,
    ) -> StoreFuture<'_, crate::SubscriptionEventAdmission> {
        self.inner.accept_subscription_event(event)
    }

    fn pending_subscription_events(
        &self,
        id: assistant_protocol::SubscriptionId,
        limit: u32,
    ) -> StoreFuture<'_, Vec<crate::PendingSubscriptionEvent>> {
        self.inner.pending_subscription_events(id, limit)
    }

    fn commit_subscription_batch(
        &self,
        batch: crate::SubscriptionBatch,
    ) -> StoreFuture<'_, Option<crate::AcceptedInput>> {
        self.inner.commit_subscription_batch(batch)
    }

    fn load_pinned_collection(
        &self,
        scope: crate::PinnedMemoryScope,
    ) -> StoreFuture<'_, crate::PinnedMemoryCollection> {
        self.inner.load_pinned_collection(scope)
    }

    fn mutate_pinned_memory(
        &self,
        scope: crate::PinnedMemoryScope,
        mutation: PinnedMemoryMutation,
    ) -> StoreFuture<'_, PinnedMemoryMutationResult> {
        self.inner.mutate_pinned_memory(scope, mutation)
    }

    fn clear_pinned_memories(
        &self,
        scope: crate::PinnedMemoryScope,
    ) -> StoreFuture<'_, crate::PinnedMemoryCollection> {
        self.inner.clear_pinned_memories(scope)
    }

    fn submit_memory_request(
        &self,
        request: crate::StoredMemoryRequest,
    ) -> StoreFuture<'_, crate::MemoryRequestSubmission> {
        self.inner.submit_memory_request(request)
    }

    fn list_memory_requests(
        &self,
        assistant_id: assistant_protocol::AssistantId,
    ) -> StoreFuture<'_, Vec<crate::StoredMemoryRequest>> {
        self.inner.list_memory_requests(assistant_id)
    }

    fn resolve_memory_request(
        &self,
        assistant_id: assistant_protocol::AssistantId,
        request_id: String,
        resolution: crate::MemoryRequestResolution,
    ) -> StoreFuture<'_, Option<PinnedMemoryMutationResult>> {
        self.inner
            .resolve_memory_request(assistant_id, request_id, resolution)
    }

    fn register_workspace(
        &self,
        registration: NewWorkspaceRegistration,
    ) -> StoreFuture<'_, StoredWorkspace> {
        self.inner.register_workspace(registration)
    }

    fn update_workspace(&self, update: WorkspaceUpdate) -> StoreFuture<'_, StoredWorkspace> {
        self.inner.update_workspace(update)
    }

    fn remove_workspace(&self, removal: WorkspaceRemoval) -> StoreFuture<'_, StoredWorkspace> {
        self.inner.remove_workspace(removal)
    }

    fn restore_workspace(
        &self,
        restoration: WorkspaceRestoration,
    ) -> StoreFuture<'_, StoredWorkspace> {
        self.inner.restore_workspace(restoration)
    }

    fn upload_attachment(&self, upload: NewAttachmentUpload) -> StoreFuture<'_, StoredAttachment> {
        self.inner.upload_attachment(upload)
    }

    fn create_session(&self, session: NewStoredSession) -> StoreFuture<'_, StoredSession> {
        self.inner.create_session(session)
    }

    fn materialize_session(
        &self,
        materialization: NewStoredSessionMaterialization,
    ) -> StoreFuture<'_, StoredSessionMaterialization> {
        self.inner.materialize_session(materialization)
    }

    fn get_session_materialization(
        &self,
        key: &assistant_protocol::IdempotencyKey,
    ) -> StoreFuture<'_, Option<StoredSessionMaterialization>> {
        self.inner.get_session_materialization(key)
    }

    fn fork_session(&self, fork: SessionFork) -> StoreFuture<'_, StoredSessionFork> {
        self.inner.fork_session(fork)
    }

    fn inspect_session_deletion(
        &self,
        session_id: &SessionId,
    ) -> StoreFuture<'_, assistant_protocol::DeleteSessionImpact> {
        self.inner.inspect_session_deletion(session_id)
    }

    fn delete_session(&self, deletion: SessionDeletion) -> StoreFuture<'_, ()> {
        self.inner.delete_session(deletion)
    }

    fn clear_session_history(
        &self,
        clear: SessionHistoryClear,
    ) -> StoreFuture<'_, SessionHistoryClearResult> {
        self.inner.clear_session_history(clear)
    }

    fn prepare_session_compaction(
        &self,
        preparation: SessionHistoryCompactionPreparation,
    ) -> StoreFuture<'_, SessionHistoryCompactionPreparationResult> {
        self.inner.prepare_session_compaction(preparation)
    }

    fn finish_session_compaction(
        &self,
        finish: SessionHistoryCompactionFinish,
    ) -> StoreFuture<'_, ()> {
        self.compaction_finishes.fetch_add(1, Ordering::SeqCst);
        self.inner.finish_session_compaction(finish)
    }

    fn set_session_proxy(&self, change: crate::SessionProxyChange) -> StoreFuture<'_, ()> {
        self.inner.set_session_proxy(change)
    }

    fn create_child_task(&self, task: NewStoredChildTask) -> StoreFuture<'_, StoredChildTask> {
        Box::pin(async move {
            if let Some(hook) = self.child_write_hook.lock().unwrap().as_ref() {
                hook("create");
            }
            self.inner.create_child_task(task).await
        })
    }

    fn start_child_task(&self, start: ChildTaskStart) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            if let Some(hook) = self.child_write_hook.lock().unwrap().as_ref() {
                hook("start");
            }
            self.inner.start_child_task(start).await
        })
    }

    fn begin_child_tool_exchange(&self, pending: PendingChildToolExchange) -> StoreFuture<'_, ()> {
        self.inner.begin_child_tool_exchange(pending)
    }

    fn mark_child_tool_execution_started(
        &self,
        start: ChildToolExecutionStart,
    ) -> StoreFuture<'_, ()> {
        self.inner.mark_child_tool_execution_started(start)
    }

    fn complete_child_tool_exchange(
        &self,
        completed: CompletedChildToolExchange,
    ) -> StoreFuture<'_, ()> {
        self.inner.complete_child_tool_exchange(completed)
    }

    fn settle_child_task(&self, settlement: StoredChildTaskSettlement) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            if let Some(hook) = self.child_write_hook.lock().unwrap().as_ref() {
                hook("settle");
            }
            self.inner.settle_child_task(settlement).await
        })
    }

    fn request_child_task_cancellation(
        &self,
        session_id: &SessionId,
        child_task_id: &ChildTaskId,
    ) -> StoreFuture<'_, StoredChildTask> {
        self.inner
            .request_child_task_cancellation(session_id, child_task_id)
    }

    fn load_child_conversation(
        &self,
        session_id: &SessionId,
        child_task_id: &ChildTaskId,
    ) -> StoreFuture<'_, ConversationSnapshot> {
        self.inner
            .load_child_conversation(session_id, child_task_id)
    }

    fn replace_context(
        &self,
        replacement: ContextReplacement,
    ) -> StoreFuture<'_, ContextReplacementResult> {
        Box::pin(async move {
            if let Some(error) = self.compaction_error.lock().unwrap().take() {
                return Err(error);
            }
            let target = replacement.target.clone();
            if let Some(hook) = self.context_write_hook.lock().unwrap().as_ref() {
                hook(&target, None);
            }
            if matches!(
                &replacement.target,
                crate::ContextReplacementTarget::ChildTask { .. }
            ) && let Some(hook) = self.child_write_hook.lock().unwrap().as_ref()
            {
                hook("replace");
            }
            let committed = self.inner.replace_context(replacement).await?;
            if let Some(hook) = self.context_write_hook.lock().unwrap().as_ref() {
                hook(&target, Some(&committed));
            }
            Ok(committed)
        })
    }

    fn claim_input(
        &self,
        run: StoredRun,
        goal_resume: Option<crate::GoalHeldInputResume>,
    ) -> StoreFuture<'_, ()> {
        self.inner.claim_input(run, goal_resume)
    }

    fn new_conversation_identity_available(
        &self,
        session: &SessionId,
        identity: crate::NewConversationIdentity,
    ) -> StoreFuture<'_, bool> {
        self.inner
            .new_conversation_identity_available(session, identity)
    }

    fn load_run_conversation(
        &self,
        session: &SessionId,
        run: &assistant_protocol::RunId,
    ) -> StoreFuture<'_, crate::StoredConversationRawWindow> {
        self.inner.load_run_conversation(session, run)
    }

    fn find_request_acceptance(
        &self,
        session: &SessionId,
        key: &assistant_protocol::IdempotencyKey,
    ) -> StoreFuture<'_, Option<crate::StoredRequestAcceptance>> {
        self.inner.find_request_acceptance(session, key)
    }

    fn accept_assistant_message(
        &self,
        send: crate::PeerSend,
        input: Option<NewStoredInput>,
    ) -> StoreFuture<'_, crate::PeerAdmission> {
        self.inner.accept_assistant_message(send, input)
    }

    fn accept_input(&self, input: NewStoredInput) -> StoreFuture<'_, AcceptedInput> {
        if input.feedback_answer.is_some()
            && self
                .feedback_failure
                .compare_exchange(3, 0, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
        {
            return Box::pin(async {
                Err(StoreError::new(
                    StoreErrorKind::Unavailable,
                    "injected feedback acceptance failure",
                ))
            });
        }
        self.inner.accept_input(input)
    }

    fn accept_input_batch(
        &self,
        inputs: Vec<NewStoredInput>,
    ) -> StoreFuture<'_, Vec<AcceptedInput>> {
        self.inner.accept_input_batch(inputs)
    }

    fn accept_session_command(
        &self,
        command: crate::NewStoredSessionCommand,
    ) -> StoreFuture<'_, crate::AcceptedStoredSessionCommand> {
        self.inner.accept_session_command(command)
    }

    fn cancel_queued_input(
        &self,
        session_id: &SessionId,
        input_id: &InputId,
    ) -> StoreFuture<'_, ()> {
        self.inner.cancel_queued_input(session_id, input_id)
    }

    fn prioritize_queued_input(&self, change: QueuePriorityChange) -> StoreFuture<'_, ()> {
        self.inner.prioritize_queued_input(change)
    }

    fn create_run_attempt(&self, attempt: NewStoredRunAttempt) -> StoreFuture<'_, StoredRun> {
        self.inner.create_run_attempt(attempt)
    }

    fn commit_user_message(&self, commit: UserMessageCommit) -> StoreFuture<'_, ()> {
        self.inner.commit_user_message(commit)
    }

    fn commit_session_command(
        &self,
        commit: crate::SessionCommandCommit,
    ) -> StoreFuture<'_, crate::StoredSessionCommand> {
        self.inner.commit_session_command(commit)
    }

    fn begin_tool_exchange(&self, pending: PendingToolExchange) -> StoreFuture<'_, ()> {
        if self.fail_next_begin.swap(false, Ordering::SeqCst) {
            return Box::pin(async {
                Err(StoreError::new(
                    StoreErrorKind::Unavailable,
                    "injected begin failure",
                ))
            });
        }
        self.inner.begin_tool_exchange(pending)
    }

    fn mark_tool_execution_started(&self, start: ToolExecutionStart) -> StoreFuture<'_, ()> {
        self.inner.mark_tool_execution_started(start)
    }

    fn complete_tool_exchange(&self, completed: CompletedToolExchange) -> StoreFuture<'_, ()> {
        self.inner.complete_tool_exchange(completed)
    }

    fn settle_run(
        &self,
        settlement: StoredRunSettlement,
    ) -> StoreFuture<'_, crate::StoredRunSettlementResult> {
        if self.panic_next_settlement.swap(false, Ordering::AcqRel) {
            return Box::pin(async { panic!("private injected settlement panic") });
        }
        if self.fail_settlement {
            return Box::pin(std::future::ready(Err(StoreError::new(
                StoreErrorKind::Unavailable,
                "injected settlement failure",
            ))));
        }
        self.inner.settle_run(settlement)
    }

    fn reconcile_terminal_run_input(
        &self,
        reconciliation: crate::StoredTerminalRunInputReconciliation,
    ) -> StoreFuture<'_, ()> {
        self.inner.reconcile_terminal_run_input(reconciliation)
    }

    fn commit_run_continuation(
        &self,
        continuation: StoredRunContinuation,
    ) -> StoreFuture<'_, StoredRunContinuationResult> {
        self.inner.commit_run_continuation(continuation)
    }

    fn stop_goal(&self, stop: crate::GoalStop) -> StoreFuture<'_, crate::GoalStopResult> {
        self.inner.stop_goal(stop)
    }

    fn clear_goal(&self, clear: crate::GoalClear) -> StoreFuture<'_, ()> {
        self.inner.clear_goal(clear)
    }

    fn resume_goal_with_held_input(
        &self,
        resume: crate::GoalHeldInputResume,
    ) -> StoreFuture<'_, crate::GoalHeldInputResumeResult> {
        self.inner.resume_goal_with_held_input(resume)
    }

    fn load_conversation(&self, session_id: &SessionId) -> StoreFuture<'_, ConversationSnapshot> {
        self.conversation_loads.fetch_add(1, Ordering::AcqRel);
        self.inner.load_conversation(session_id)
    }

    fn get_conversation_usage(
        &self,
        owner: assistant_protocol::ConversationOwner,
    ) -> StoreFuture<'_, crate::StoredConversationUsage> {
        self.inner.get_conversation_usage(owner)
    }

    fn get_session_usage(&self, session_id: &SessionId) -> StoreFuture<'_, StoredSessionUsage> {
        self.inner.get_session_usage(session_id)
    }

    fn load_conversation_window(
        &self,
        request: ConversationWindowRequest,
    ) -> StoreFuture<'_, StoredConversationWindow> {
        Box::pin(async move {
            let window = self.inner.load_conversation_window(request).await?;
            if let Some(hook) = self.window_read_hook.lock().unwrap().as_ref() {
                hook();
            }
            Ok(window)
        })
    }

    fn read_conversation_navigation(
        &self,
        request: crate::ConversationNavigationRequest,
    ) -> StoreFuture<'_, crate::StoredConversationNavigation> {
        self.inner.read_conversation_navigation(request)
    }

    fn load_conversation_raw_window(
        &self,
        request: ConversationRawWindowRequest,
    ) -> StoreFuture<'_, StoredConversationRawWindow> {
        self.inner.load_conversation_raw_window(request)
    }

    fn locate_conversation_message(
        &self,
        request: ConversationMessageLocationRequest,
    ) -> StoreFuture<'_, Option<StoredConversationMessageLocation>> {
        self.inner.locate_conversation_message(request)
    }

    fn search_conversations(
        &self,
        request: ConversationSearchRequest,
    ) -> StoreFuture<'_, ConversationSearchPage> {
        self.inner.search_conversations(request)
    }

    fn set_session_archive(&self, change: ArchiveChange) -> StoreFuture<'_, ()> {
        self.inner.set_session_archive(change)
    }

    fn idle_work_sessions(
        &self,
        query: crate::IdleWorkSessionQuery,
    ) -> StoreFuture<'_, Vec<crate::IdleWorkSession>> {
        self.inner.idle_work_sessions(query)
    }

    fn rename_session(&self, change: SessionTitleChange) -> StoreFuture<'_, ()> {
        self.inner.rename_session(change)
    }

    fn disable_automatic_title(&self, session_id: &SessionId) -> StoreFuture<'_, ()> {
        self.inner.disable_automatic_title(session_id)
    }

    fn commit_session_title_generation(
        &self,
        commit: SessionTitleGenerationCommit,
    ) -> StoreFuture<'_, SessionTitleGenerationCommitResult> {
        self.inner.commit_session_title_generation(commit)
    }

    fn set_session_pinned(&self, change: SessionPinnedChange) -> StoreFuture<'_, ()> {
        self.inner.set_session_pinned(change)
    }

    fn set_message_feedback(&self, change: MessageFeedbackChange) -> StoreFuture<'_, ()> {
        self.inner.set_message_feedback(change)
    }

    fn load_message_feedback(
        &self,
        session_id: &SessionId,
    ) -> StoreFuture<'_, Vec<StoredMessageFeedback>> {
        self.inner.load_message_feedback(session_id)
    }

    fn set_session_model(&self, change: ModelChange) -> StoreFuture<'_, ()> {
        self.inner.set_session_model(change)
    }

    fn set_session_reasoning_effort(
        &self,
        change: crate::ReasoningEffortChange,
    ) -> StoreFuture<'_, ()> {
        self.inner.set_session_reasoning_effort(change)
    }

    fn set_session_variant(&self, change: VariantChange) -> StoreFuture<'_, ()> {
        self.inner.set_session_variant(change)
    }

    fn set_session_approval_mode(&self, change: ApprovalModeChange) -> StoreFuture<'_, ()> {
        self.inner.set_session_approval_mode(change)
    }

    fn rewrite_from_user(&self, rewrite: ConversationRewrite) -> StoreFuture<'_, RewriteResult> {
        self.inner.rewrite_from_user(rewrite)
    }

    fn shutdown(&self) -> StoreFuture<'_, ()> {
        self.shutdown_called.store(true, Ordering::Release);
        if self.hang_shutdown {
            return Box::pin(std::future::pending());
        }
        self.inner.shutdown()
    }
}
