//! 专用阻塞线程上的 StorageEngine 命令分发。

use std::path::PathBuf;

use assistant_runtime::{StoreError, StoreErrorKind};
use tokio::sync::{mpsc, oneshot};

use super::super::StorageEngine;
use super::command::Command;

pub(super) fn run_worker(
    runtime_home: PathBuf,
    mut receiver: mpsc::Receiver<Command>,
    ready: oneshot::Sender<Result<(), StoreError>>,
    progress: Option<tokio::sync::watch::Sender<crate::storage::DatabaseStartupProgress>>,
    paths: std::sync::Arc<crate::user_paths::UserPaths>,
) {
    let mut engine = match StorageEngine::open_with_progress(&runtime_home, progress.as_ref()) {
        Ok(engine) => engine,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    engine.resource_paths = paths;
    if let Err(error) = engine.recover_assistant_deletions() {
        eprintln!("event=assistant_deletion_scan_failed error={error}");
    }
    let _ = ready.send(Ok(()));

    while let Some(command) = receiver.blocking_recv() {
        match command {
            Command::NextScheduleMaintenance { after, reply } => {
                let _ = reply.send(engine.next_schedule_maintenance(after));
            }
            Command::MarkScheduleDeleting { id, reply } => {
                let _ = reply.send(engine.mark_schedule_deleting(id));
            }
            Command::RetireLegacyController { id, reply } => {
                let _ = reply.send(engine.retire_legacy_controller(id));
            }
            Command::DropScheduleReportTarget { id, reply } => {
                let _ = reply.send(engine.drop_schedule_report_target(id));
            }
            Command::InvalidateScheduleTargets { target, reply } => {
                let _ = reply.send(engine.invalidate_schedule_targets(target));
            }
            Command::ArchiveScheduleResult { id, reply } => {
                let _ = reply.send(engine.archive_schedule_result(id));
            }
            Command::CommitScheduleReport { commit, reply } => {
                let _ = reply.send(engine.commit_schedule_report(commit));
            }
            Command::FinishScheduleResult { id, reply } => {
                let _ = reply.send(engine.finish_schedule_result(id));
            }
            Command::ResolveScheduleFile { id, file_id, reply } => {
                let _ = reply.send(engine.resolve_schedule_file(id, file_id));
            }
            Command::NextScheduleDue { reply } => {
                let _ = reply.send(engine.next_schedule_due());
            }
            Command::AdmitSchedule { command, reply } => {
                let _ = reply.send(engine.admit_schedule(command));
            }
            Command::SettleScheduleExecution { settlement, reply } => {
                let _ = reply.send(engine.settle_schedule_execution(settlement));
            }
            Command::RecoverScheduleExecutions {
                now,
                cleanup_verified,
                reply,
            } => {
                let _ = reply.send(engine.recover_schedule_executions(now, cleanup_verified));
            }
            Command::GetScheduleExecution { id, reply } => {
                let _ = reply.send(engine.get_schedule_execution(id));
            }
            Command::ListScheduleExecutions {
                id,
                offset,
                limit,
                reply,
            } => {
                let _ = reply.send(engine.list_schedule_executions(id, offset, limit));
            }
            Command::ListSchedules {
                offset,
                limit,
                owner,
                reply,
            } => {
                let _ = reply.send(engine.list_schedules(offset, limit, owner));
            }
            Command::GetSchedule { id, reply } => {
                let _ = reply.send(engine.get_schedule(id));
            }
            Command::InsertSchedule { schedule, reply } => {
                let _ = reply.send(engine.insert_schedule(schedule));
            }
            Command::ReplaceSchedule { schedule, reply } => {
                let _ = reply.send(engine.replace_schedule(schedule));
            }
            Command::DeleteSchedule { id, reply } => {
                let _ = reply.send(engine.delete_schedule(id));
            }
            Command::PublishMessageCard { card, reply } => {
                let _ = reply.send(engine.publish_message_card(card));
            }
            Command::ListMessageCards { request, reply } => {
                let _ = reply.send(engine.list_message_cards(request));
            }
            Command::GetMessageCard {
                owner,
                card_id,
                reply,
            } => {
                let _ = reply.send(engine.get_message_card(owner, card_id));
            }
            Command::SaveMessageCardSnapshot { write, reply } => {
                let _ = reply.send(engine.save_message_card_snapshot(write));
            }
            Command::LoadFeedback { session_id, reply } => {
                let _ = reply.send(engine.load_feedback(&session_id));
            }
            Command::MutateFeedback { mutation, reply } => {
                let _ = reply.send(engine.mutate_feedback(mutation));
            }
            Command::ListCustomAgents { reply } => {
                let _ = reply.send(engine.list_custom_agents());
            }
            Command::MutateCustomAgent { mutation, reply } => {
                let _ = reply.send(engine.mutate_custom_agent(mutation));
            }
            Command::BindPluginOrganization {
                key,
                legacy_home,
                reply,
            } => {
                let _ = reply.send(engine.bind_plugin_organization(&key, legacy_home));
            }
            Command::ListPlugins { reply } => {
                let _ = reply.send(engine.list_plugins());
            }
            Command::ChangePluginSettings { change, reply } => {
                let _ = reply.send(engine.change_plugin_settings(change));
            }
            Command::ListPluginOperations { reply } => {
                let _ = reply.send(engine.list_plugin_operations());
            }
            Command::AcceptPluginOperation { operation, reply } => {
                let _ = reply.send(engine.accept_plugin_operation(operation));
            }
            Command::AdvancePluginOperation { update, reply } => {
                let _ = reply.send(engine.advance_plugin_operation(update));
            }
            Command::LoadDefaultAgentShell { reply } => {
                let _ = reply.send(engine.load_default_agent_shell());
            }
            Command::SaveDefaultAgentShell { kind, reply } => {
                let _ = reply.send(engine.save_default_agent_shell(kind));
            }
            Command::LoadProviders { reply } => {
                let _ = reply.send(engine.load_providers());
            }
            Command::PutProvider { provider, reply } => {
                let _ = reply.send(engine.put_provider(provider));
            }
            Command::ReplaceProviderModelCatalog { replacement, reply } => {
                let _ = reply.send(engine.replace_provider_model_catalog(replacement));
            }
            Command::RemoveProvider { id, reply } => {
                let _ = reply.send(engine.remove_provider(id));
            }
            Command::ProviderUsage { id, reply } => {
                let _ = reply.send(engine.provider_usage(id));
            }
            Command::LoadModelSettings { reply } => {
                let _ = reply.send(engine.load_model_settings());
            }
            Command::SaveModelSettings {
                settings,
                server_history_key,
                reply,
            } => {
                let _ = reply.send(engine.save_model_settings(settings, server_history_key));
            }
            Command::InvalidateServerHistoryBindings { key, reply } => {
                let _ = reply.send(engine.invalidate_server_history_bindings(key));
            }
            Command::GetModelFixedConfig { selection, reply } => {
                let _ = reply.send(engine.get_model_fixed_config(selection));
            }
            Command::ListModelFixedConfigs {
                id,
                offset,
                limit,
                reply,
            } => {
                let _ = reply.send(engine.list_model_fixed_configs(id, offset, limit));
            }
            Command::PutModelFixedConfig {
                config,
                server_history_key,
                reply,
            } => {
                let _ = reply.send(engine.put_model_fixed_config(config, server_history_key));
            }
            Command::ResetModelFixedConfig {
                selection,
                server_history_key,
                reply,
            } => {
                let _ = reply.send(engine.reset_model_fixed_config(selection, server_history_key));
            }

            #[cfg(test)]
            Command::PanicForTest { reply } => {
                drop(reply);
                panic!("private storage worker panic payload");
            }
            Command::SearchConversationTitles { request, reply } => {
                let _ = reply.send(engine.search_conversation_titles(request));
            }
            Command::LoadRuntimeGlobals { reply } => {
                let _ = reply.send(engine.load_runtime_globals());
            }
            Command::PrepareSessionExecution { session_id, reply } => {
                let _ = reply.send(engine.prepare_session_execution(&session_id));
            }
            Command::LoadSessionEnvironment { session_id, reply } => {
                let _ = reply.send(engine.load_session_environment(&session_id));
            }
            Command::LoadSessionState { session_id, reply } => {
                let _ = reply.send(engine.load_session_state(&session_id));
            }
            Command::MoveSidebarItem { request, reply } => {
                let _ = reply.send(engine.move_sidebar_item(request));
            }
            Command::ResetSidebarOrder { request, reply } => {
                let _ = reply.send(engine.reset_sidebar_order(request));
            }
            Command::QueryWorkspaces { request, reply } => {
                let _ = reply.send(engine.query_workspaces(request));
            }
            Command::QuerySidebar { request, reply } => {
                let _ = reply.send(engine.query_sidebar(request));
            }
            Command::QuerySessionSummaries { query, reply } => {
                let _ = reply.send(engine.query_session_summaries(query));
            }
            Command::QueuedInputIds { reply } => {
                let _ = reply.send(engine.queued_input_ids());
            }
            Command::LoadRuntime { reply } => {
                let _ = reply.send(engine.load_runtime());
            }
            Command::RegisterPairedDevice { device, reply } => {
                let _ = reply.send(engine.register_paired_device(device));
            }
            Command::RenameDevice { change, reply } => {
                let _ = reply.send(engine.rename_device(change));
            }
            Command::RevokeDevice { change, reply } => {
                let _ = reply.send(engine.revoke_device(change));
            }
            Command::AssignDevice { change, reply } => {
                let _ = reply.send(engine.assign_device(change));
            }
            Command::SetPcOutputHosting { change, reply } => {
                let _ = reply.send(engine.set_pc_output_hosting(change));
            }
            Command::LoadMemoryContext { reply } => {
                let _ = reply.send(engine.load_memory_context());
            }
            Command::ListSkillNameStates { reply } => {
                let _ = reply.send(engine.list_skill_name_states());
            }
            Command::SetSkillEnabled { change, reply } => {
                let _ = reply.send(engine.set_skill_enabled(change));
            }
            Command::LoadWorkPlan { session_id, reply } => {
                let _ = reply.send(engine.load_work_plan(&session_id));
            }
            Command::MutateWorkPlan { mutation, reply } => {
                let _ = reply.send(engine.mutate_work_plan(mutation));
            }
            Command::ClearWorkPlan { clear, reply } => {
                let _ = reply.send(engine.clear_work_plan(clear));
            }
            Command::GetPersona { reply } => {
                let _ = reply.send(engine.get_persona());
            }
            Command::SetPersona { mutation, reply } => {
                let _ = reply.send(engine.set_persona(mutation));
            }
            Command::AssistantGroups { lookup, reply } => {
                let _ = reply.send(engine.assistant_groups(lookup));
            }
            Command::SaveAssistantGroup { change, reply } => {
                let _ = reply.send(engine.save_assistant_group(change));
            }
            Command::GroupMessages { read, reply } => {
                let _ = reply.send(engine.group_messages(read));
            }
            Command::AppendGroupMessage { message, reply } => {
                let _ = reply.send(engine.append_group_message(message));
            }
            Command::SaveGroupFile { file, reply } => {
                let _ = reply.send(engine.save_group_file(file));
            }
            Command::GetGroupFile {
                group_id,
                file_id,
                reply,
            } => {
                let _ = reply.send(engine.get_group_file(group_id, file_id));
            }
            Command::LinkGroupFile { link, reply } => {
                let _ = reply.send(engine.link_group_file(link));
            }
            Command::PendingGroupHandoffs {
                assistant_id,
                reply,
            } => {
                let _ = reply.send(engine.pending_group_handoffs(assistant_id));
            }
            Command::RecordGroupHandoff { handoff, reply } => {
                let _ = reply.send(engine.record_group_handoff(handoff));
            }
            Command::AssistantPeerSummaries {
                assistant_id,
                reply,
            } => {
                let _ = reply.send(engine.assistant_peer_summaries(assistant_id));
            }
            Command::AssistantPeerExchanges { query, reply } => {
                let _ = reply.send(engine.assistant_peer_exchanges(query));
            }
            Command::AssistantMatters { query, reply } => {
                let _ = reply.send(engine.assistant_matters(query));
            }
            Command::SaveMatter { change, reply } => {
                let _ = reply.send(engine.save_matter(change));
            }
            Command::IdleWorkSessions { query, reply } => {
                let _ = reply.send(engine.idle_work_sessions(query));
            }
            Command::MatterDigestStates { reply } => {
                let _ = reply.send(engine.matter_digest_states());
            }
            Command::CommitMatterDigest { commit, reply } => {
                let _ = reply.send(engine.commit_matter_digest(commit));
            }
            Command::Subscriptions { query, reply } => {
                let _ = reply.send(engine.subscriptions(query));
            }
            Command::SaveSubscription { change, reply } => {
                let _ = reply.send(engine.save_subscription(change));
            }
            Command::AcceptSubscriptionEvent { event, reply } => {
                let _ = reply.send(engine.accept_subscription_event(event));
            }
            Command::PendingSubscriptionEvents { id, limit, reply } => {
                let _ = reply.send(engine.pending_subscription_events(id, limit));
            }
            Command::CommitSubscriptionBatch { batch, reply } => {
                let _ = reply.send(engine.commit_subscription_batch(batch));
            }
            Command::LoadPinnedCollection { scope, reply } => {
                let _ = reply.send(engine.load_pinned_collection(&scope));
            }
            Command::MutatePinnedMemory {
                scope,
                mutation,
                reply,
            } => {
                let _ = reply.send(engine.mutate_pinned_memory(&scope, mutation));
            }
            Command::ClearPinnedMemories { scope, reply } => {
                let _ = reply.send(engine.clear_pinned_memories(&scope));
            }
            Command::SubmitMemoryRequest { request, reply } => {
                let _ = reply.send(engine.submit_memory_request(request));
            }
            Command::ListMemoryRequests {
                assistant_id,
                reply,
            } => {
                let _ = reply.send(engine.list_memory_requests(&assistant_id));
            }
            Command::ResolveMemoryRequest {
                assistant_id,
                request_id,
                resolution,
                reply,
            } => {
                let _ = reply.send(engine.resolve_memory_request(
                    &assistant_id,
                    &request_id,
                    resolution,
                ));
            }
            Command::RegisterWorkspace {
                registration,
                reply,
            } => {
                let _ = reply.send(engine.register_workspace(registration));
            }
            Command::UpdateWorkspace { update, reply } => {
                let _ = reply.send(engine.update_workspace(update));
            }
            Command::RemoveWorkspace { removal, reply } => {
                let _ = reply.send(engine.remove_workspace(removal));
            }
            Command::RestoreWorkspace { restoration, reply } => {
                let _ = reply.send(engine.restore_workspace(restoration));
            }
            Command::UploadAttachment { upload, reply } => {
                let _ = reply.send(engine.upload_attachment(upload));
            }
            Command::BrowseChat {
                assistant_id,
                browse,
                reply,
            } => {
                let _ = reply.send(engine.browse_chat(assistant_id, browse));
            }
            Command::ChatMessages {
                assistant_id,
                read,
                reply,
            } => {
                let _ = reply.send(engine.chat_messages(assistant_id, read));
            }
            Command::AppendChatMessage { message, reply } => {
                let _ = reply.send(engine.append_chat_message(message));
            }
            Command::RecordChatHandoff { handoff, reply } => {
                let _ = reply.send(engine.record_chat_handoff(handoff));
            }
            Command::PendingChatDeliveries {
                assistant_id,
                reply,
            } => {
                let _ = reply.send(engine.pending_chat_deliveries(assistant_id));
            }
            Command::UpdateChatDelivery { update, reply } => {
                let _ = reply.send(engine.update_chat_delivery(update));
            }
            Command::RecoverChatDeliveries { reply } => {
                let _ = reply.send(engine.recover_chat_deliveries());
            }
            Command::AssistantChannels { reply } => {
                let _ = reply.send(engine.assistant_channels());
            }
            Command::InsertAssistantChannel { channel, reply } => {
                let _ = reply.send(engine.insert_assistant_channel(channel));
            }
            Command::SetChannelOwner {
                channel_id,
                owner,
                updated_at_ms,
                reply,
            } => {
                let _ = reply.send(engine.set_channel_owner(channel_id, owner, updated_at_ms));
            }
            Command::SetChannelReception {
                channel_id,
                reception,
                updated_at_ms,
                reply,
            } => {
                let _ =
                    reply.send(engine.set_channel_reception(channel_id, reception, updated_at_ms));
            }
            Command::SetGroupReception {
                contact_id,
                reception,
                updated_at_ms,
                reply,
            } => {
                let _ =
                    reply.send(engine.set_group_reception(contact_id, reception, updated_at_ms));
            }
            Command::UpsertAssistantContact { contact, reply } => {
                let _ = reply.send(engine.upsert_assistant_contact(contact));
            }
            Command::AssistantContacts {
                assistant_id,
                reply,
            } => {
                let _ = reply.send(engine.assistant_contacts(assistant_id));
            }
            Command::SetAssistantChannelActivation { activation, reply } => {
                let _ = reply.send(engine.set_assistant_channel_activation(activation));
            }
            Command::SaveChatFile { request, reply } => {
                let _ = reply.send(engine.save_chat_file(request));
            }
            Command::GetChatFile {
                assistant_id,
                file_id,
                reply,
            } => {
                let _ = reply.send(engine.get_chat_file(assistant_id, file_id));
            }
            Command::ImportSessionFiles { request, reply } => {
                let _ = reply.send(engine.import_session_files(request));
            }
            Command::LinkChatFile { link, reply } => {
                let _ = reply.send(engine.link_chat_file(link));
            }
            Command::AssistantDeletionScope { id, reply } => {
                let _ = reply.send(engine.assistant_deletion_scope(id));
            }
            Command::MarkAssistantDeleting { id, now, reply } => {
                let _ = reply.send(engine.mark_assistant_deleting(id, now));
            }
            Command::FinishAssistantDeletion { id, reply } => {
                let _ = reply.send(engine.finish_assistant_deletion(id));
            }
            Command::SetAssistantAvatar {
                id,
                upload,
                now,
                reply,
            } => {
                let _ = reply.send(engine.set_assistant_avatar(id, upload, now));
            }
            Command::AssistantAvatar { id, reply } => {
                let _ = reply.send(engine.assistant_avatar(id));
            }
            Command::CollectUnusedBlobs => {
                if let Err(error) = engine.collect_startup_blobs() {
                    eprintln!("event=blob_gc_failed error={error}");
                }
            }
            Command::ExpireChatFiles { cutoff, reply } => {
                let _ = reply.send(engine.expire_chat_files(cutoff));
            }
            Command::Assistants { lookup, reply } => {
                let _ = reply.send(engine.assistants(lookup));
            }
            Command::PendingCapabilityBackfills { reply } => {
                let _ = reply.send(engine.pending_capability_backfills());
            }
            Command::FinishCapabilityBackfill {
                id,
                capabilities,
                reply,
            } => {
                let _ = reply.send(engine.finish_capability_backfill(&id, capabilities.as_ref()));
            }
            Command::UpdateAssistant { snapshot, reply } => {
                let _ = reply.send(engine.update_assistant(snapshot));
            }
            Command::CreateSession { session, reply } => {
                let _ = reply.send(engine.create_session(*session));
            }
            Command::MaterializeSession {
                materialization,
                reply,
            } => {
                let _ = reply.send(engine.materialize_session(*materialization));
            }
            Command::GetSessionMaterialization { key, reply } => {
                let _ = reply.send(engine.get_session_materialization(&key));
            }
            Command::ForkSession { fork, reply } => {
                let _ = reply.send(engine.fork_session(*fork));
            }
            Command::InspectSessionDeletion { session_id, reply } => {
                let _ = reply.send(engine.inspect_session_deletion(&session_id));
            }
            Command::DeleteSession { deletion, reply } => {
                let _ = reply.send(engine.delete_session(deletion));
            }
            Command::ClearSessionHistory { clear, reply } => {
                let _ = reply.send(engine.clear_session_history(*clear));
            }
            Command::PrepareSessionCompaction { preparation, reply } => {
                let _ = reply.send(engine.prepare_session_compaction(preparation));
            }
            Command::FinishSessionCompaction { finish, reply } => {
                let _ = reply.send(engine.finish_session_compaction(finish));
            }
            Command::CreateChildTask { task, reply } => {
                let _ = reply.send(engine.create_child_task(task));
            }
            Command::StartChildTask { start, reply } => {
                let _ = reply.send(engine.start_child_task(start));
            }
            Command::BeginChildToolExchange { pending, reply } => {
                let _ = reply.send(engine.begin_child_tool_exchange(pending));
            }
            Command::MarkChildToolExecutionStarted { start, reply } => {
                let _ = reply.send(engine.mark_child_tool_execution_started(start));
            }
            Command::CompleteChildToolExchange { completed, reply } => {
                let _ = reply.send(engine.complete_child_tool_exchange(completed));
            }
            Command::SettleChildTask { settlement, reply } => {
                let _ = reply.send(engine.settle_child_task(settlement));
            }
            Command::RequestChildTaskCancellation {
                session_id,
                child_task_id,
                reply,
            } => {
                let _ =
                    reply.send(engine.request_child_task_cancellation(&session_id, &child_task_id));
            }
            Command::LoadChildConversation {
                session_id,
                child_task_id,
                reply,
            } => {
                let _ = reply.send(engine.load_child_conversation(&session_id, &child_task_id));
            }
            Command::ReplaceContext { replacement, reply } => {
                let _ = reply.send(engine.replace_context(replacement));
            }
            Command::ClaimInput {
                run,
                goal_resume,
                reply,
            } => {
                let _ = reply.send(engine.claim_input(run, goal_resume.map(|resume| *resume)));
            }
            Command::CheckConversationIdentity {
                session_id,
                identity,
                reply,
            } => {
                let _ =
                    reply.send(engine.new_conversation_identity_available(&session_id, identity));
            }
            Command::LoadRunConversation {
                session_id,
                run_id,
                reply,
            } => {
                let _ = reply.send(engine.load_run_conversation(&session_id, &run_id));
            }
            Command::FindRequestAcceptance {
                session_id,
                key,
                reply,
            } => {
                let _ = reply.send(engine.find_request_acceptance(&session_id, &key));
            }
            Command::AcceptAssistantMessage { send, input, reply } => {
                let _ = reply.send(engine.accept_assistant_message(*send, input.map(|i| *i)));
            }
            Command::AcceptInput { input, reply } => {
                let _ = reply.send(engine.accept_input(*input));
            }
            Command::AcceptInputBatch { inputs, reply } => {
                let _ = reply.send(engine.accept_input_batch(inputs));
            }
            Command::AcceptSessionControl { command, reply } => {
                let _ = reply.send(engine.accept_session_command(*command));
            }
            Command::CancelQueuedInput {
                session_id,
                input_id,
                reply,
            } => {
                let _ = reply.send(engine.cancel_queued_input(&session_id, &input_id));
            }
            Command::PrioritizeQueuedInput { change, reply } => {
                let _ = reply.send(engine.prioritize_queued_input(change));
            }
            Command::CreateRunAttempt { attempt, reply } => {
                let _ = reply.send(engine.create_run_attempt(attempt));
            }
            Command::CommitUserMessage { commit, reply } => {
                let _ = reply.send(engine.commit_user_message(commit));
            }
            Command::CommitSessionControl { commit, reply } => {
                let _ = reply.send(engine.commit_session_command(*commit));
            }
            Command::BeginToolExchange { pending, reply } => {
                let _ = reply.send(engine.begin_tool_exchange(pending));
            }
            Command::MarkToolExecutionStarted { start, reply } => {
                let _ = reply.send(engine.mark_tool_execution_started(start));
            }
            Command::CompleteToolExchange { completed, reply } => {
                let _ = reply.send(engine.complete_tool_exchange(completed));
            }
            Command::CommitRunContinuation {
                continuation,
                reply,
            } => {
                let _ = reply.send(engine.commit_run_continuation(*continuation));
            }
            Command::SettleRun { settlement, reply } => {
                let _ = reply.send(engine.settle_run(*settlement));
            }
            Command::ReconcileTerminalRunInput {
                reconciliation,
                reply,
            } => {
                let _ = reply.send(engine.reconcile_terminal_run_input(*reconciliation));
            }
            Command::StopGoal { stop, reply } => {
                let _ = reply.send(engine.stop_goal(stop));
            }
            Command::ClearGoal { clear, reply } => {
                let _ = reply.send(engine.clear_goal(clear));
            }
            Command::ResumeGoalWithHeldInput { resume, reply } => {
                let _ = reply.send(engine.resume_goal_with_held_input(resume));
            }
            Command::LoadExecutionWindow { session_id, reply } => {
                let _ = reply.send(engine.load_execution_window(&session_id));
            }
            Command::LoadConversation { session_id, reply } => {
                let _ = reply.send(engine.load_conversation(&session_id));
            }
            Command::LoadConversationHistory { owner, reply } => {
                let _ = reply.send(engine.load_conversation_history(owner));
            }
            Command::GetConversationUsage { owner, reply } => {
                let _ = reply.send(engine.get_conversation_usage(&owner));
            }
            Command::GetSessionUsage { session_id, reply } => {
                let _ = reply.send(engine.get_session_usage(&session_id));
            }
            Command::LoadConversationWindow { request, reply } => {
                let _ = reply.send(engine.load_conversation_window(request));
            }
            Command::ReadConversationNavigation { request, reply } => {
                let _ = reply.send(engine.read_conversation_navigation(request));
            }
            Command::LoadConversationRawWindow { request, reply } => {
                let _ = reply.send(engine.load_conversation_raw_window(request));
            }
            Command::LocateConversationMessage { request, reply } => {
                let _ = reply.send(engine.locate_conversation_message(request));
            }
            Command::SearchConversations { request, reply } => {
                let _ = reply.send(engine.search_conversations(request));
            }
            Command::SetSessionArchive { change, reply } => {
                let _ = reply.send(engine.set_session_archive(change));
            }
            Command::SetSessionProxy { change, reply } => {
                let _ = reply.send(engine.set_session_proxy(change));
            }
            Command::RenameSession { change, reply } => {
                let _ = reply.send(engine.rename_session(change));
            }
            Command::DisableAutomaticTitle { session_id, reply } => {
                let _ = reply.send(engine.disable_automatic_title(&session_id));
            }
            Command::CommitSessionTitleGeneration { commit, reply } => {
                let _ = reply.send(engine.commit_session_title_generation(commit));
            }
            Command::SetSessionPinned { change, reply } => {
                let _ = reply.send(engine.set_session_pinned(change));
            }
            Command::SetMessageFeedback { change, reply } => {
                let _ = reply.send(engine.set_message_feedback(change));
            }
            Command::LoadMessageFeedback { session_id, reply } => {
                let _ = reply.send(engine.load_message_feedback(&session_id));
            }
            Command::SetSessionModel { change, reply } => {
                let _ = reply.send(engine.set_session_model(change));
            }
            Command::SetSessionReasoningEffort { change, reply } => {
                let _ = reply.send(engine.set_session_reasoning_effort(change));
            }
            Command::SetSessionVariant { change, reply } => {
                let _ = reply.send(engine.set_session_variant(change));
            }
            Command::SetSessionApprovalMode { change, reply } => {
                let _ = reply.send(engine.set_session_approval_mode(change));
            }
            Command::RewriteFromUser { rewrite, reply } => {
                let _ = reply.send(engine.rewrite_from_user(*rewrite));
            }
            Command::LoadPermissionFile { scope, reply } => {
                let _ = reply.send(engine.load_permission_file(&scope));
            }
            Command::ReplacePermissionFile {
                scope,
                expected_revision,
                content,
                reply,
            } => {
                let _ = reply.send(engine.replace_permission_file(
                    &scope,
                    &expected_revision,
                    &content,
                ));
            }
            Command::LoadMcpAlwaysGrants { reply } => {
                let _ = reply.send(engine.load_mcp_always_grants());
            }
            Command::SaveMcpAlwaysGrants { grants, reply } => {
                let _ = reply.send(engine.save_mcp_always_grants(&grants));
            }
            Command::ListPermissionGrants {
                include_exhausted,
                reply,
            } => {
                let _ = reply.send(engine.list_permission_grants(include_exhausted));
            }
            Command::CreatePermissionGrant { grant, reply } => {
                let _ = reply.send(engine.create_permission_grant(grant));
            }
            Command::ConsumePermissionGrant {
                grant_id,
                now_ms,
                reply,
            } => {
                let _ = reply.send(engine.consume_permission_grant(&grant_id, now_ms));
            }
            Command::RevokePermissionGrant { grant_id, reply } => {
                let _ = reply.send(engine.revoke_permission_grant(&grant_id));
            }
            Command::Shutdown { reply } => {
                let _ = reply.send(Ok(()));
                break;
            }
        }
    }
}

pub(super) fn worker_unavailable() -> StoreError {
    StoreError::new(
        StoreErrorKind::Unavailable,
        "runtime storage worker is unavailable",
    )
}
