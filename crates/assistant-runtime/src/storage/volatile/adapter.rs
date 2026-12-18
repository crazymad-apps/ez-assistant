use super::*;

impl RuntimeStore for VolatileRuntimeStore {
    fn next_schedule_maintenance(
        &self,
        after: Option<String>,
    ) -> StoreFuture<'_, Option<(String, crate::ScheduleMaintenance)>> {
        Box::pin(async move { self.next_schedule_maintenance_inner(after) })
    }

    fn mark_schedule_deleting(&self, id: assistant_protocol::ScheduleId) -> StoreFuture<'_, bool> {
        Box::pin(async move { self.mark_schedule_deleting_inner(id) })
    }

    fn retire_legacy_controller(&self, id: assistant_protocol::SessionId) -> StoreFuture<'_, bool> {
        Box::pin(async move { self.retire_legacy_controller_inner(id) })
    }

    fn drop_schedule_report_target(
        &self,
        id: assistant_protocol::ScheduleExecutionId,
    ) -> StoreFuture<'_, ()> {
        Box::pin(async move { self.drop_schedule_report_target_inner(id) })
    }

    fn invalidate_schedule_targets(
        &self,
        target: assistant_protocol::ScheduleReportTarget,
    ) -> StoreFuture<'_, u32> {
        Box::pin(async move { self.invalidate_schedule_targets_inner(target) })
    }

    fn archive_schedule_result(
        &self,
        id: assistant_protocol::ScheduleExecutionId,
    ) -> StoreFuture<'_, ()> {
        Box::pin(async move { self.archive_schedule_result_inner(id) })
    }

    fn commit_schedule_report(
        &self,
        commit: crate::ScheduleReportCommit,
    ) -> StoreFuture<'_, Option<crate::AcceptedInput>> {
        Box::pin(self.commit_schedule_report_inner(commit))
    }

    fn finish_schedule_result(
        &self,
        id: assistant_protocol::ScheduleExecutionId,
    ) -> StoreFuture<'_, ()> {
        Box::pin(async move { self.finish_schedule_result_inner(id) })
    }

    fn resolve_schedule_file(
        &self,
        id: assistant_protocol::ScheduleExecutionId,
        file_id: String,
    ) -> StoreFuture<'_, Option<crate::ResolvedScheduleFile>> {
        Box::pin(async move { self.resolve_schedule_file_inner(id, file_id) })
    }

    fn next_schedule_due(&self) -> StoreFuture<'_, Option<crate::StoredSchedule>> {
        Box::pin(async move { self.next_schedule_due_inner() })
    }

    fn admit_schedule(
        &self,
        command: crate::ScheduleAdmission,
    ) -> StoreFuture<'_, crate::ScheduleAdmitted> {
        Box::pin(async move { self.admit_schedule_inner(command) })
    }

    fn settle_schedule_execution(
        &self,
        settlement: crate::ScheduleSettlement,
    ) -> StoreFuture<'_, ()> {
        Box::pin(async move { self.settle_schedule_execution_inner(settlement) })
    }

    fn recover_schedule_executions(
        &self,
        now: i64,
        _cleanup_verified: bool,
    ) -> StoreFuture<'_, ()> {
        Box::pin(async move { self.recover_schedule_executions_inner(now) })
    }

    fn get_schedule_execution(
        &self,
        id: assistant_protocol::ScheduleExecutionId,
    ) -> StoreFuture<'_, Option<assistant_protocol::ScheduleExecution>> {
        Box::pin(async move { self.get_schedule_execution_inner(id) })
    }

    fn list_schedule_executions(
        &self,
        id: assistant_protocol::ScheduleId,
        offset: u32,
        limit: u32,
    ) -> StoreFuture<'_, Option<assistant_protocol::ListScheduleExecutionsResult>> {
        Box::pin(async move { self.list_schedule_executions_inner(id, offset, limit) })
    }

    fn list_schedules(
        &self,
        offset: u32,
        limit: u32,
        owner: Option<assistant_protocol::ScheduleOwner>,
    ) -> StoreFuture<'_, crate::StoredSchedulePage> {
        Box::pin(async move {
            let state = self.lock()?;
            let matching = state
                .schedules
                .values()
                .filter(|schedule| owner.as_ref().is_none_or(|owner| &schedule.owner == owner))
                .collect::<Vec<_>>();
            let total = matching.len();
            let schedules = matching
                .into_iter()
                .skip(offset as usize)
                .take(limit as usize)
                .cloned()
                .collect();
            Ok(crate::StoredSchedulePage {
                schedules,
                page: assistant_protocol::ContextPage {
                    offset,
                    limit,
                    total: u32::try_from(total).unwrap_or(u32::MAX),
                },
            })
        })
    }

    fn get_schedule(
        &self,
        id: assistant_protocol::ScheduleId,
    ) -> StoreFuture<'_, Option<crate::StoredSchedule>> {
        Box::pin(async move { Ok(self.lock()?.schedules.get(&id).cloned()) })
    }

    fn insert_schedule(&self, schedule: crate::StoredSchedule) -> StoreFuture<'_, bool> {
        Box::pin(async move {
            let mut state = self.lock()?;
            let std::collections::btree_map::Entry::Vacant(entry) =
                state.schedules.entry(schedule.schedule_id.clone())
            else {
                return Ok(false);
            };
            entry.insert(schedule);
            Ok(true)
        })
    }

    fn replace_schedule(&self, schedule: crate::StoredSchedule) -> StoreFuture<'_, bool> {
        Box::pin(async move {
            let mut state = self.lock()?;
            let Some(previous) = state.schedules.get_mut(&schedule.schedule_id) else {
                return Ok(false);
            };
            if previous.deleting {
                return Ok(false);
            }
            *previous = schedule;
            Ok(true)
        })
    }

    fn delete_schedule(&self, id: assistant_protocol::ScheduleId) -> StoreFuture<'_, bool> {
        Box::pin(async move { self.remove_schedule(id) })
    }

    fn publish_message_card(
        &self,
        card: crate::NewMessageCard,
    ) -> StoreFuture<'_, crate::StoredMessageCard> {
        VolatileRuntimeStore::publish_message_card(self, card)
    }
    fn list_message_cards(
        &self,
        request: assistant_protocol::ListMessageCardsRequest,
    ) -> StoreFuture<'_, assistant_protocol::ListMessageCardsResult> {
        VolatileRuntimeStore::list_message_cards(self, request)
    }
    fn get_message_card(
        &self,
        owner: assistant_protocol::ConversationOwner,
        card_id: String,
    ) -> StoreFuture<'_, Option<crate::StoredMessageCard>> {
        VolatileRuntimeStore::get_message_card(self, owner, card_id)
    }
    fn save_message_card_snapshot(
        &self,
        write: crate::MessageCardSnapshotWrite,
    ) -> StoreFuture<'_, assistant_protocol::SaveMessageCardSnapshotResult> {
        VolatileRuntimeStore::save_message_card_snapshot(self, write)
    }
    fn queued_input_ids(&self) -> StoreFuture<'_, Vec<assistant_protocol::InputId>> {
        Box::pin(async move {
            let state = self.lock()?;
            Ok(state
                .inputs
                .values()
                .filter(|input| input.state == StoredInputState::Queued)
                .map(|input| input.input_id.clone())
                .chain(
                    state
                        .session_commands
                        .values()
                        .filter(|command| command.state == StoredSessionCommandState::Queued)
                        .map(|command| command.input_id.clone()),
                )
                .collect())
        })
    }

    fn load_conversation_history(
        &self,
        owner: ConversationOwner,
    ) -> StoreFuture<'_, super::super::StoredConversationHistory> {
        VolatileRuntimeStore::load_conversation_history(self, owner)
    }
    fn load_feedback(
        &self,
        session_id: &SessionId,
    ) -> StoreFuture<'_, Vec<assistant_protocol::FeedbackRequestSnapshot>> {
        VolatileRuntimeStore::load_feedback(self, session_id)
    }
    fn mutate_feedback(&self, mutation: crate::FeedbackMutation) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::mutate_feedback(self, mutation)
    }

    fn load_default_agent_shell(&self) -> StoreFuture<'_, Option<assistant_protocol::ShellKind>> {
        VolatileRuntimeStore::load_default_agent_shell(self)
    }

    fn save_default_agent_shell(&self, kind: assistant_protocol::ShellKind) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::save_default_agent_shell(self, kind)
    }

    fn load_providers(&self) -> StoreFuture<'_, Vec<crate::StoredProvider>> {
        VolatileRuntimeStore::load_providers(self)
    }

    fn put_provider(&self, provider: crate::StoredProvider) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::put_provider(self, provider)
    }

    fn replace_provider_model_catalog(
        &self,
        replacement: crate::ProviderModelCatalogReplacement,
    ) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::replace_provider_model_catalog(self, replacement)
    }

    fn remove_provider(
        &self,
        id: assistant_protocol::ProviderInstanceId,
    ) -> StoreFuture<'_, assistant_protocol::ProviderUsage> {
        VolatileRuntimeStore::remove_provider(self, id)
    }

    fn provider_usage(
        &self,
        id: assistant_protocol::ProviderInstanceId,
    ) -> StoreFuture<'_, assistant_protocol::ProviderUsage> {
        VolatileRuntimeStore::provider_usage(self, id)
    }

    fn load_model_settings(&self) -> StoreFuture<'_, assistant_protocol::ModelSettings> {
        VolatileRuntimeStore::load_model_settings(self)
    }

    fn save_model_settings(
        &self,
        settings: assistant_protocol::ModelSettings,
        server_history_key: Option<String>,
    ) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::save_model_settings(self, settings, server_history_key)
    }

    fn invalidate_server_history_bindings(&self, key: String) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::invalidate_server_history_bindings(self, key)
    }

    fn get_model_fixed_config(
        &self,
        selection: assistant_protocol::ModelSelection,
    ) -> StoreFuture<'_, Option<assistant_protocol::ModelFixedConfig>> {
        VolatileRuntimeStore::get_model_fixed_config(self, selection)
    }

    fn list_model_fixed_configs(
        &self,
        id: assistant_protocol::ProviderInstanceId,
        offset: u32,
        limit: u32,
    ) -> StoreFuture<'_, Vec<assistant_protocol::ModelFixedConfig>> {
        VolatileRuntimeStore::list_model_fixed_configs(self, id, offset, limit)
    }

    fn put_model_fixed_config(
        &self,
        config: assistant_protocol::ModelFixedConfig,
        server_history_key: Option<crate::FixedModelHistoryInvalidation>,
    ) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::put_model_fixed_config(self, config, server_history_key)
    }

    fn reset_model_fixed_config(
        &self,
        selection: assistant_protocol::ModelSelection,
        server_history_key: Option<crate::FixedModelHistoryInvalidation>,
    ) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::reset_model_fixed_config(self, selection, server_history_key)
    }

    fn search_conversation_titles(
        &self,
        request: ConversationSearchRequest,
    ) -> StoreFuture<'_, ConversationSearchPage<assistant_protocol::ConversationHistoryHit>> {
        VolatileRuntimeStore::search_conversation_titles(self, request)
    }

    fn load_runtime_globals(&self) -> StoreFuture<'_, RecoveredRuntime> {
        VolatileRuntimeStore::load_runtime_globals(self)
    }

    fn prepare_session_execution(
        &self,
        session_id: &SessionId,
    ) -> StoreFuture<'_, crate::LoadedSession> {
        VolatileRuntimeStore::prepare_session_execution(self, session_id)
    }

    fn load_session_environment(
        &self,
        session_id: &SessionId,
    ) -> StoreFuture<'_, crate::SessionExecutionEnvironment> {
        VolatileRuntimeStore::load_session_environment(self, session_id)
    }

    fn load_session_state(&self, session_id: &SessionId) -> StoreFuture<'_, crate::LoadedSession> {
        VolatileRuntimeStore::load_session_state(self, session_id)
    }

    fn move_sidebar_item(
        &self,
        request: assistant_protocol::MoveSidebarItemRequest,
    ) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::move_sidebar_item(self, request)
    }

    fn reset_sidebar_order(
        &self,
        request: assistant_protocol::ResetSidebarOrderRequest,
    ) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::reset_sidebar_order(self, request)
    }

    fn query_workspaces(
        &self,
        request: assistant_protocol::ListWorkspacesRequest,
    ) -> StoreFuture<'_, crate::WorkspacePage> {
        VolatileRuntimeStore::query_workspaces(self, request)
    }

    fn query_sidebar(
        &self,
        request: assistant_protocol::GetApplicationSnapshotRequest,
    ) -> StoreFuture<'_, crate::SidebarSnapshot> {
        VolatileRuntimeStore::query_sidebar(self, request)
    }

    fn query_session_summaries(
        &self,
        query: crate::SessionSummaryQuery,
    ) -> StoreFuture<'_, Vec<assistant_protocol::SessionSummary>> {
        VolatileRuntimeStore::query_session_summaries(self, query)
    }

    fn load_runtime(&self) -> StoreFuture<'_, RecoveredRuntime> {
        VolatileRuntimeStore::load_runtime(self)
    }

    fn register_paired_device(&self, device: NewPairedDevice) -> StoreFuture<'_, PairedDevice> {
        VolatileRuntimeStore::register_paired_device(self, device)
    }

    fn rename_device(&self, change: DeviceNameChange) -> StoreFuture<'_, PairedDevice> {
        VolatileRuntimeStore::rename_device(self, change)
    }

    fn revoke_device(&self, change: DeviceRevocation) -> StoreFuture<'_, DeviceRevocationResult> {
        VolatileRuntimeStore::revoke_device(self, change)
    }

    fn set_pc_output_hosting(&self, change: PcOutputHostingChange) -> StoreFuture<'_, bool> {
        VolatileRuntimeStore::set_pc_output_hosting(self, change)
    }

    fn assign_device(&self, change: crate::DeviceAssignment) -> StoreFuture<'_, PairedDevice> {
        VolatileRuntimeStore::assign_device(self, change)
    }

    fn list_skill_name_states(&self) -> StoreFuture<'_, Vec<SkillNameState>> {
        VolatileRuntimeStore::list_skill_name_states(self)
    }

    fn set_skill_enabled(&self, change: SkillNameStateChange) -> StoreFuture<'_, SkillNameState> {
        VolatileRuntimeStore::set_skill_enabled(self, change)
    }

    fn chat_messages(
        &self,
        assistant_id: assistant_protocol::AssistantId,
        read: crate::ChatRead,
    ) -> StoreFuture<'_, Vec<assistant_protocol::AssistantChatMessage>> {
        Box::pin(async move { self.chat_messages_inner(assistant_id, read) })
    }

    fn browse_chat(
        &self,
        assistant_id: assistant_protocol::AssistantId,
        browse: crate::ChatBrowse,
    ) -> StoreFuture<'_, crate::ChatBrowseResult> {
        Box::pin(async move { self.browse_chat_inner(assistant_id, browse) })
    }
    fn append_chat_message(
        &self,
        message: crate::NewChatMessage,
    ) -> StoreFuture<'_, assistant_protocol::AssistantChatMessage> {
        Box::pin(async move { self.append_chat_message_inner(message) })
    }
    fn pending_chat_deliveries(
        &self,
        assistant_id: assistant_protocol::AssistantId,
    ) -> StoreFuture<'_, Vec<crate::StoredChatDelivery>> {
        Box::pin(async move { self.pending_chat_deliveries_inner(&assistant_id) })
    }
    fn update_chat_delivery(&self, update: crate::ChatDeliveryUpdate) -> StoreFuture<'_, ()> {
        Box::pin(async move { self.update_chat_delivery_inner(update) })
    }
    fn recover_chat_deliveries(&self) -> StoreFuture<'_, Vec<assistant_protocol::AssistantId>> {
        Box::pin(async move { self.recover_chat_deliveries_inner() })
    }
    fn record_chat_handoff(&self, handoff: crate::ChatHandoff) -> StoreFuture<'_, ()> {
        Box::pin(async move { self.record_chat_handoff_inner(handoff) })
    }
    fn save_chat_file(
        &self,
        request: crate::NewChatFile,
    ) -> StoreFuture<'_, assistant_protocol::AssistantChatFile> {
        Box::pin(async move { self.save_chat_file_inner(request) })
    }
    fn get_chat_file(
        &self,
        assistant_id: assistant_protocol::AssistantId,
        file_id: assistant_protocol::AssistantFileId,
    ) -> StoreFuture<'_, Option<crate::StoredChatFile>> {
        Box::pin(async move { self.get_chat_file_inner(assistant_id, file_id) })
    }
    fn import_session_files(
        &self,
        request: crate::ImportSessionFiles,
    ) -> StoreFuture<'_, Vec<crate::StoredAttachment>> {
        Box::pin(async move { self.import_session_files_inner(request).await })
    }
    fn link_chat_file(
        &self,
        link: crate::ChatFileLink,
    ) -> StoreFuture<'_, crate::StoredAttachment> {
        Box::pin(async move { self.link_chat_file_inner(link) })
    }
    fn assistant_deletion_scope(
        &self,
        id: assistant_protocol::AssistantId,
    ) -> StoreFuture<'_, Option<crate::AssistantDeletionScope>> {
        Box::pin(async move { self.assistant_deletion_scope_inner(id) })
    }
    fn mark_assistant_deleting(
        &self,
        id: assistant_protocol::AssistantId,
        now: i64,
    ) -> StoreFuture<'_, ()> {
        Box::pin(async move { self.mark_assistant_deleting_inner(id, now) })
    }
    fn finish_assistant_deletion(
        &self,
        id: assistant_protocol::AssistantId,
    ) -> StoreFuture<'_, Vec<AcceptedInput>> {
        Box::pin(async move { self.finish_assistant_deletion_inner(id) })
    }
    fn set_assistant_avatar(
        &self,
        id: assistant_protocol::AssistantId,
        upload: crate::StagedBlobUpload,
        now: i64,
    ) -> StoreFuture<'_, ()> {
        Box::pin(self.set_assistant_avatar_inner(id, upload, now))
    }
    fn assistant_avatar(
        &self,
        id: assistant_protocol::AssistantId,
    ) -> StoreFuture<'_, Option<crate::StoredAssistantAvatar>> {
        Box::pin(async move { self.assistant_avatar_inner(id) })
    }
    fn expire_chat_files(&self, cutoff: i64) -> StoreFuture<'_, ()> {
        Box::pin(async move { self.expire_chat_files_inner(cutoff) })
    }
    fn assistants(
        &self,
        lookup: crate::AssistantLookup,
    ) -> StoreFuture<'_, Vec<crate::StoredAssistant>> {
        VolatileRuntimeStore::assistants(self, lookup)
    }
    fn update_assistant(
        &self,
        snapshot: assistant_protocol::AssistantSnapshot,
    ) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::update_assistant(self, snapshot)
    }
    /// 易失存储没有升级来源，永远没有待补全项。
    fn pending_capability_backfills(
        &self,
    ) -> StoreFuture<'_, Vec<assistant_protocol::AssistantId>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn finish_capability_backfill(
        &self,
        _id: assistant_protocol::AssistantId,
        _capabilities: Option<assistant_protocol::AssistantCapabilities>,
    ) -> StoreFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    fn assistant_channels(&self) -> StoreFuture<'_, Vec<crate::StoredAssistantChannel>> {
        Box::pin(async move { self.assistant_channels_inner() })
    }
    fn insert_assistant_channel(
        &self,
        channel: crate::NewAssistantChannel,
    ) -> StoreFuture<'_, crate::StoredAssistantChannel> {
        Box::pin(async move { self.insert_assistant_channel_inner(channel) })
    }
    fn set_channel_owner(
        &self,
        channel_id: assistant_protocol::AssistantChannelId,
        owner: Option<crate::ChannelOwnerBinding>,
        updated_at_ms: i64,
    ) -> StoreFuture<'_, Option<crate::StoredAssistantChannel>> {
        Box::pin(async move { self.set_channel_owner_inner(&channel_id, owner, updated_at_ms) })
    }
    fn set_channel_reception(
        &self,
        channel_id: assistant_protocol::AssistantChannelId,
        reception: assistant_protocol::AssistantChannelReception,
        updated_at_ms: i64,
    ) -> StoreFuture<'_, Option<crate::StoredAssistantChannel>> {
        Box::pin(
            async move { self.set_channel_reception_inner(&channel_id, reception, updated_at_ms) },
        )
    }
    fn set_group_reception(
        &self,
        contact_id: assistant_protocol::AssistantContactId,
        reception: assistant_protocol::AssistantChannelReception,
        updated_at_ms: i64,
    ) -> StoreFuture<'_, Option<crate::StoredAssistantContact>> {
        Box::pin(
            async move { self.set_group_reception_inner(&contact_id, reception, updated_at_ms) },
        )
    }
    fn upsert_assistant_contact(
        &self,
        contact: crate::NewAssistantContact,
    ) -> StoreFuture<'_, crate::StoredAssistantContact> {
        Box::pin(async move { self.upsert_assistant_contact_inner(contact) })
    }
    fn assistant_contacts(
        &self,
        assistant_id: assistant_protocol::AssistantId,
    ) -> StoreFuture<'_, Vec<crate::StoredAssistantContact>> {
        Box::pin(async move { self.assistant_contacts_inner(&assistant_id) })
    }
    fn set_assistant_channel_activation(
        &self,
        activation: crate::ChannelActivation,
    ) -> StoreFuture<'_, Option<crate::StoredAssistantChannel>> {
        Box::pin(async move { self.set_assistant_channel_activation_inner(activation) })
    }

    fn list_custom_agents(&self) -> StoreFuture<'_, Vec<StoredCustomAgent>> {
        VolatileRuntimeStore::list_custom_agents(self)
    }

    fn mutate_custom_agent(
        &self,
        mutation: CustomAgentMutation,
    ) -> StoreFuture<'_, Option<StoredCustomAgent>> {
        VolatileRuntimeStore::mutate_custom_agent(self, mutation)
    }

    fn list_plugins(&self) -> StoreFuture<'_, Vec<StoredPlugin>> {
        VolatileRuntimeStore::list_plugins(self)
    }
    fn change_plugin_settings(
        &self,
        change: PluginSettingsChange,
    ) -> StoreFuture<'_, StoredPlugin> {
        VolatileRuntimeStore::change_plugin_settings(self, change)
    }

    fn list_plugin_operations(&self) -> StoreFuture<'_, Vec<StoredPluginOperation>> {
        VolatileRuntimeStore::list_plugin_operations(self)
    }

    fn accept_plugin_operation(
        &self,
        operation: StoredPluginOperation,
    ) -> StoreFuture<'_, StoredPluginOperation> {
        VolatileRuntimeStore::accept_plugin_operation(self, operation)
    }

    fn advance_plugin_operation(
        &self,
        update: PluginOperationUpdate,
    ) -> StoreFuture<'_, StoredPluginOperation> {
        VolatileRuntimeStore::advance_plugin_operation(self, update)
    }

    fn load_work_plan(&self, session_id: &SessionId) -> StoreFuture<'_, Option<StoredWorkPlan>> {
        VolatileRuntimeStore::load_work_plan(self, session_id)
    }

    fn mutate_work_plan(
        &self,
        mutation: WorkPlanMutation,
    ) -> StoreFuture<'_, WorkPlanMutationResult> {
        VolatileRuntimeStore::mutate_work_plan(self, mutation)
    }

    fn clear_work_plan(&self, clear: WorkPlanClear) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::clear_work_plan(self, clear)
    }

    fn load_memory_context(&self) -> StoreFuture<'_, MemoryContextSnapshot> {
        VolatileRuntimeStore::load_memory_context(self)
    }

    fn get_persona(&self) -> StoreFuture<'_, PersonaSnapshot> {
        VolatileRuntimeStore::get_persona(self)
    }

    fn set_persona(&self, mutation: PersonaMutation) -> StoreFuture<'_, PersonaSnapshot> {
        VolatileRuntimeStore::set_persona(self, mutation)
    }

    fn list_permission_grants(
        &self,
        include_exhausted: bool,
    ) -> StoreFuture<'_, Vec<crate::StoredPermissionGrant>> {
        VolatileRuntimeStore::list_permission_grants(self, include_exhausted)
    }

    fn create_permission_grant(
        &self,
        grant: crate::StoredPermissionGrant,
    ) -> StoreFuture<'_, crate::StoredPermissionGrant> {
        VolatileRuntimeStore::create_permission_grant(self, grant)
    }

    fn consume_permission_grant(
        &self,
        grant_id: &str,
        consumed_at_ms: i64,
    ) -> StoreFuture<'_, Option<crate::StoredPermissionGrant>> {
        VolatileRuntimeStore::consume_permission_grant(self, grant_id, consumed_at_ms)
    }

    fn revoke_permission_grant(&self, grant_id: &str) -> StoreFuture<'_, bool> {
        VolatileRuntimeStore::revoke_permission_grant(self, grant_id)
    }

    fn assistant_groups(
        &self,
        lookup: crate::GroupLookup,
    ) -> StoreFuture<'_, Vec<crate::StoredGroup>> {
        VolatileRuntimeStore::assistant_groups(self, lookup)
    }

    fn save_assistant_group(
        &self,
        change: crate::GroupChange,
    ) -> StoreFuture<'_, Option<crate::StoredGroup>> {
        VolatileRuntimeStore::save_assistant_group(self, change)
    }

    fn group_messages(
        &self,
        read: crate::GroupRead,
    ) -> StoreFuture<'_, Vec<assistant_protocol::AssistantGroupMessage>> {
        VolatileRuntimeStore::group_messages(self, read)
    }

    fn append_group_message(
        &self,
        message: crate::NewGroupMessage,
    ) -> StoreFuture<'_, assistant_protocol::AssistantGroupMessage> {
        VolatileRuntimeStore::append_group_message(self, message)
    }

    fn save_group_file(
        &self,
        file: crate::NewGroupFile,
    ) -> StoreFuture<'_, assistant_protocol::AssistantChatFile> {
        VolatileRuntimeStore::save_group_file(self, file)
    }

    fn get_group_file(
        &self,
        group_id: assistant_protocol::AssistantGroupId,
        file_id: assistant_protocol::AssistantFileId,
    ) -> StoreFuture<'_, Option<crate::StoredChatFile>> {
        VolatileRuntimeStore::get_group_file(self, group_id, file_id)
    }

    fn link_group_file(
        &self,
        link: crate::GroupFileLink,
    ) -> StoreFuture<'_, crate::StoredAttachment> {
        VolatileRuntimeStore::link_group_file(self, link)
    }

    fn pending_group_handoffs(
        &self,
        assistant_id: assistant_protocol::AssistantId,
    ) -> StoreFuture<'_, Vec<crate::PendingGroupHandoff>> {
        VolatileRuntimeStore::pending_group_handoffs(self, assistant_id)
    }

    fn record_group_handoff(&self, handoff: crate::GroupHandoff) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::record_group_handoff(self, handoff)
    }

    fn assistant_peer_summaries(
        &self,
        assistant_id: assistant_protocol::AssistantId,
    ) -> StoreFuture<'_, Vec<assistant_protocol::AssistantDebugPeer>> {
        Box::pin(async move { self.peer_summaries(&assistant_id) })
    }

    fn assistant_peer_exchanges(
        &self,
        query: crate::PeerExchangeQuery,
    ) -> StoreFuture<'_, Vec<assistant_protocol::AssistantPeerExchange>> {
        Box::pin(async move { self.peer_exchanges(query) })
    }

    fn assistant_matters(
        &self,
        query: crate::MatterQuery,
    ) -> StoreFuture<'_, Vec<crate::StoredMatter>> {
        VolatileRuntimeStore::assistant_matters(self, query)
    }

    fn save_matter(&self, change: crate::MatterChange) -> StoreFuture<'_, crate::StoredMatter> {
        VolatileRuntimeStore::save_matter(self, change)
    }

    fn matter_digest_states(&self) -> StoreFuture<'_, Vec<crate::MatterDigestState>> {
        VolatileRuntimeStore::matter_digest_states(self)
    }

    fn commit_matter_digest(
        &self,
        commit: crate::MatterDigestCommit,
    ) -> StoreFuture<'_, Option<AcceptedInput>> {
        VolatileRuntimeStore::commit_matter_digest(self, commit)
    }

    fn subscriptions(
        &self,
        query: crate::SubscriptionQuery,
    ) -> StoreFuture<'_, Vec<crate::SubscriptionState>> {
        VolatileRuntimeStore::subscriptions(self, query)
    }

    fn save_subscription(&self, change: crate::SubscriptionChange) -> StoreFuture<'_, bool> {
        VolatileRuntimeStore::save_subscription(self, change)
    }

    fn accept_subscription_event(
        &self,
        event: crate::NewSubscriptionEvent,
    ) -> StoreFuture<'_, crate::SubscriptionEventAdmission> {
        VolatileRuntimeStore::accept_subscription_event(self, event)
    }

    fn pending_subscription_events(
        &self,
        id: assistant_protocol::SubscriptionId,
        limit: u32,
    ) -> StoreFuture<'_, Vec<crate::PendingSubscriptionEvent>> {
        VolatileRuntimeStore::pending_subscription_events(self, id, limit)
    }

    fn commit_subscription_batch(
        &self,
        batch: crate::SubscriptionBatch,
    ) -> StoreFuture<'_, Option<crate::AcceptedInput>> {
        VolatileRuntimeStore::commit_subscription_batch(self, batch)
    }

    fn load_pinned_collection(
        &self,
        scope: crate::PinnedMemoryScope,
    ) -> StoreFuture<'_, crate::PinnedMemoryCollection> {
        VolatileRuntimeStore::load_pinned_collection(self, scope)
    }

    fn mutate_pinned_memory(
        &self,
        scope: crate::PinnedMemoryScope,
        mutation: PinnedMemoryMutation,
    ) -> StoreFuture<'_, PinnedMemoryMutationResult> {
        VolatileRuntimeStore::mutate_pinned_memory(self, scope, mutation)
    }

    fn clear_pinned_memories(
        &self,
        scope: crate::PinnedMemoryScope,
    ) -> StoreFuture<'_, crate::PinnedMemoryCollection> {
        VolatileRuntimeStore::clear_pinned_memories(self, scope)
    }

    fn submit_memory_request(
        &self,
        request: crate::StoredMemoryRequest,
    ) -> StoreFuture<'_, crate::MemoryRequestSubmission> {
        VolatileRuntimeStore::submit_memory_request(self, request)
    }

    fn list_memory_requests(
        &self,
        assistant_id: assistant_protocol::AssistantId,
    ) -> StoreFuture<'_, Vec<crate::StoredMemoryRequest>> {
        VolatileRuntimeStore::list_memory_requests(self, assistant_id)
    }

    fn resolve_memory_request(
        &self,
        assistant_id: assistant_protocol::AssistantId,
        request_id: String,
        resolution: crate::MemoryRequestResolution,
    ) -> StoreFuture<'_, Option<PinnedMemoryMutationResult>> {
        VolatileRuntimeStore::resolve_memory_request(self, assistant_id, request_id, resolution)
    }

    fn register_workspace(
        &self,
        registration: NewWorkspaceRegistration,
    ) -> StoreFuture<'_, StoredWorkspace> {
        VolatileRuntimeStore::register_workspace(self, registration)
    }

    fn update_workspace(&self, update: WorkspaceUpdate) -> StoreFuture<'_, StoredWorkspace> {
        VolatileRuntimeStore::update_workspace(self, update)
    }

    fn remove_workspace(&self, removal: WorkspaceRemoval) -> StoreFuture<'_, StoredWorkspace> {
        VolatileRuntimeStore::remove_workspace(self, removal)
    }

    fn restore_workspace(
        &self,
        restoration: WorkspaceRestoration,
    ) -> StoreFuture<'_, StoredWorkspace> {
        VolatileRuntimeStore::restore_workspace(self, restoration)
    }

    fn upload_attachment(&self, upload: NewAttachmentUpload) -> StoreFuture<'_, StoredAttachment> {
        VolatileRuntimeStore::upload_attachment(self, upload)
    }

    fn claim_input(
        &self,
        run: StoredRun,
        goal_resume: Option<GoalHeldInputResume>,
    ) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::claim_input(self, run, goal_resume)
    }

    fn new_conversation_identity_available(
        &self,
        session: &SessionId,
        identity: crate::NewConversationIdentity,
    ) -> StoreFuture<'_, bool> {
        let session = session.clone();
        Box::pin(async move {
            let state = self.lock()?;
            if !state.is_history_available(&session) {
                return Err(StoreError::new(
                    StoreErrorKind::InvalidData,
                    "conversation history is unavailable",
                ));
            }
            Ok(match identity {
                crate::NewConversationIdentity::Input {
                    input_id,
                    message_id,
                } => state
                    .ensure_new_input_identity(&session, &input_id, None, &message_id)
                    .is_ok(),
                crate::NewConversationIdentity::Run(run) => {
                    state.ensure_new_run_identity(&session, &run).is_ok()
                }
            })
        })
    }

    fn load_run_conversation(
        &self,
        session: &SessionId,
        run: &RunId,
    ) -> StoreFuture<'_, crate::StoredConversationRawWindow> {
        let session = session.clone();
        let run = run.clone();
        Box::pin(async move {
            let state = self.lock()?;
            let history = state
                .histories
                .get(&session)
                .ok_or_else(|| conflict("Run history is missing"))?;
            let body = state
                .conversations
                .get(&session)
                .ok_or_else(|| conflict("Run conversation is missing"))?;
            let origins: Vec<_> = history
                .message_origins
                .iter()
                .filter(|origin| !origin.inherited && origin.run_id.as_ref() == Some(&run))
                .cloned()
                .collect();
            let owned: BTreeSet<_> = origins.iter().map(|origin| &origin.message_id).collect();
            let mut positions = body
                .messages
                .iter()
                .enumerate()
                .filter_map(|(index, message)| {
                    owned.contains(message_id(message)).then_some(index)
                });
            let (start, end) = positions.next().map_or((0, 0), |first| {
                (first, positions.next_back().unwrap_or(first) + 1)
            });
            Ok(crate::StoredConversationRawWindow {
                generation: state
                    .sessions
                    .get(&session)
                    .ok_or_else(|| conflict("session is missing"))?
                    .body_generation,
                start,
                end,
                total: body.messages.len(),
                conversation: ConversationSnapshot::new(body.messages[start..end].to_vec()),
                history: Some(crate::StoredHistoryFacts {
                    message_origins: origins,
                    ..Default::default()
                }),
            })
        })
    }

    fn find_request_acceptance(
        &self,
        session: &SessionId,
        key: &IdempotencyKey,
    ) -> StoreFuture<'_, Option<crate::StoredRequestAcceptance>> {
        let session = session.clone();
        let key = key.clone();
        Box::pin(async move {
            let state = self.lock()?;
            let mut result = None;
            if let Some(id) = state.message_request(&session, &key) {
                let input = state.input_projection(&session, id)?;
                result = Some(crate::StoredRequestAcceptance::Message(Box::new(
                    state.existing_input_acceptance(input)?,
                )));
            }
            if let Some(id) = state.command_request(&session, &key) {
                if result.is_some() {
                    return Err(conflict("request key belongs to both message and command"));
                }
                result = Some(crate::StoredRequestAcceptance::Command(Box::new(
                    state.command_projection(&session, id)?,
                )));
            }
            Ok(result)
        })
    }

    fn accept_assistant_message(
        &self,
        send: crate::PeerSend,
        input: Option<NewStoredInput>,
    ) -> StoreFuture<'_, crate::PeerAdmission> {
        Box::pin(async move { self.route_peer_message(send, input) })
    }

    fn accept_input(&self, input: NewStoredInput) -> StoreFuture<'_, AcceptedInput> {
        VolatileRuntimeStore::accept_input(self, input)
    }

    fn accept_input_batch(
        &self,
        inputs: Vec<NewStoredInput>,
    ) -> StoreFuture<'_, Vec<AcceptedInput>> {
        VolatileRuntimeStore::accept_input_batch(self, inputs)
    }

    fn accept_session_command(
        &self,
        command: NewStoredSessionCommand,
    ) -> StoreFuture<'_, AcceptedStoredSessionCommand> {
        VolatileRuntimeStore::accept_session_command(self, command)
    }

    fn cancel_queued_input(
        &self,
        session_id: &SessionId,
        input_id: &InputId,
    ) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::cancel_queued_input(self, session_id, input_id)
    }

    fn prioritize_queued_input(&self, change: QueuePriorityChange) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::prioritize_queued_input(self, change)
    }

    fn create_run_attempt(&self, attempt: NewStoredRunAttempt) -> StoreFuture<'_, StoredRun> {
        VolatileRuntimeStore::create_run_attempt(self, attempt)
    }

    fn create_session(&self, session: NewStoredSession) -> StoreFuture<'_, StoredSession> {
        VolatileRuntimeStore::create_session(self, session)
    }

    fn materialize_session(
        &self,
        materialization: NewStoredSessionMaterialization,
    ) -> StoreFuture<'_, StoredSessionMaterialization> {
        VolatileRuntimeStore::materialize_session(self, materialization)
    }

    fn get_session_materialization(
        &self,
        key: &assistant_protocol::IdempotencyKey,
    ) -> StoreFuture<'_, Option<StoredSessionMaterialization>> {
        VolatileRuntimeStore::get_session_materialization(self, key)
    }

    fn fork_session(&self, fork: SessionFork) -> StoreFuture<'_, StoredSessionFork> {
        VolatileRuntimeStore::fork_session(self, fork)
    }

    fn inspect_session_deletion(
        &self,
        session_id: &SessionId,
    ) -> StoreFuture<'_, assistant_protocol::DeleteSessionImpact> {
        VolatileRuntimeStore::inspect_session_deletion(self, session_id)
    }

    fn delete_session(&self, deletion: SessionDeletion) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::delete_session(self, deletion)
    }

    fn clear_session_history(
        &self,
        clear: SessionHistoryClear,
    ) -> StoreFuture<'_, SessionHistoryClearResult> {
        VolatileRuntimeStore::clear_session_history(self, clear)
    }

    fn prepare_session_compaction(
        &self,
        preparation: SessionHistoryCompactionPreparation,
    ) -> StoreFuture<'_, SessionHistoryCompactionPreparationResult> {
        VolatileRuntimeStore::prepare_session_compaction(self, preparation)
    }

    fn finish_session_compaction(
        &self,
        finish: SessionHistoryCompactionFinish,
    ) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::finish_session_compaction(self, finish)
    }

    fn create_child_task(&self, task: NewStoredChildTask) -> StoreFuture<'_, StoredChildTask> {
        VolatileRuntimeStore::create_child_task(self, task)
    }

    fn start_child_task(&self, start: ChildTaskStart) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::start_child_task(self, start)
    }

    fn begin_child_tool_exchange(&self, pending: PendingChildToolExchange) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::begin_child_tool_exchange(self, pending)
    }

    fn mark_child_tool_execution_started(
        &self,
        start: ChildToolExecutionStart,
    ) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::mark_child_tool_execution_started(self, start)
    }

    fn complete_child_tool_exchange(
        &self,
        completed: CompletedChildToolExchange,
    ) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::complete_child_tool_exchange(self, completed)
    }

    fn settle_child_task(&self, settlement: StoredChildTaskSettlement) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::settle_child_task(self, settlement)
    }

    fn request_child_task_cancellation(
        &self,
        session_id: &SessionId,
        child_task_id: &ChildTaskId,
    ) -> StoreFuture<'_, StoredChildTask> {
        VolatileRuntimeStore::request_child_task_cancellation(self, session_id, child_task_id)
    }

    fn load_child_conversation(
        &self,
        session_id: &SessionId,
        child_task_id: &ChildTaskId,
    ) -> StoreFuture<'_, ConversationSnapshot> {
        VolatileRuntimeStore::load_child_conversation(self, session_id, child_task_id)
    }

    fn replace_context(
        &self,
        replacement: ContextReplacement,
    ) -> StoreFuture<'_, ContextReplacementResult> {
        VolatileRuntimeStore::replace_context(self, replacement)
    }

    fn commit_user_message(&self, commit: UserMessageCommit) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::commit_user_message(self, commit)
    }

    fn commit_session_command(
        &self,
        commit: SessionCommandCommit,
    ) -> StoreFuture<'_, StoredSessionCommand> {
        VolatileRuntimeStore::commit_session_command(self, commit)
    }

    fn begin_tool_exchange(&self, pending: PendingToolExchange) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::begin_tool_exchange(self, pending)
    }

    fn mark_tool_execution_started(&self, start: ToolExecutionStart) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::mark_tool_execution_started(self, start)
    }

    fn complete_tool_exchange(&self, completed: CompletedToolExchange) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::complete_tool_exchange(self, completed)
    }

    fn settle_run(
        &self,
        settlement: StoredRunSettlement,
    ) -> StoreFuture<'_, StoredRunSettlementResult> {
        VolatileRuntimeStore::settle_run(self, settlement)
    }

    fn reconcile_terminal_run_input(
        &self,
        reconciliation: StoredTerminalRunInputReconciliation,
    ) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::reconcile_terminal_run_input(self, reconciliation)
    }

    fn commit_run_continuation(
        &self,
        continuation: StoredRunContinuation,
    ) -> StoreFuture<'_, StoredRunContinuationResult> {
        VolatileRuntimeStore::commit_run_continuation(self, continuation)
    }

    fn stop_goal(&self, stop: GoalStop) -> StoreFuture<'_, GoalStopResult> {
        VolatileRuntimeStore::stop_goal(self, stop)
    }

    fn clear_goal(&self, clear: GoalClear) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::clear_goal(self, clear)
    }

    fn resume_goal_with_held_input(
        &self,
        resume: GoalHeldInputResume,
    ) -> StoreFuture<'_, GoalHeldInputResumeResult> {
        VolatileRuntimeStore::resume_goal_with_held_input(self, resume)
    }

    fn load_conversation(&self, session_id: &SessionId) -> StoreFuture<'_, ConversationSnapshot> {
        VolatileRuntimeStore::load_conversation(self, session_id)
    }

    fn get_session_usage(&self, session_id: &SessionId) -> StoreFuture<'_, StoredSessionUsage> {
        VolatileRuntimeStore::get_session_usage(self, session_id)
    }

    fn load_conversation_window(
        &self,
        request: ConversationWindowRequest,
    ) -> StoreFuture<'_, StoredConversationWindow> {
        VolatileRuntimeStore::load_conversation_window(self, request)
    }

    fn read_conversation_navigation(
        &self,
        request: ConversationNavigationRequest,
    ) -> StoreFuture<'_, StoredConversationNavigation> {
        VolatileRuntimeStore::read_conversation_navigation(self, request)
    }

    fn load_conversation_raw_window(
        &self,
        request: ConversationRawWindowRequest,
    ) -> StoreFuture<'_, StoredConversationRawWindow> {
        VolatileRuntimeStore::load_conversation_raw_window(self, request)
    }

    fn locate_conversation_message(
        &self,
        request: ConversationMessageLocationRequest,
    ) -> StoreFuture<'_, Option<StoredConversationMessageLocation>> {
        VolatileRuntimeStore::locate_conversation_message(self, request)
    }

    fn search_conversations(
        &self,
        request: ConversationSearchRequest,
    ) -> StoreFuture<'_, ConversationSearchPage> {
        VolatileRuntimeStore::search_conversations(self, request)
    }

    fn set_session_archive(&self, change: ArchiveChange) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::set_session_archive(self, change)
    }

    fn idle_work_sessions(
        &self,
        query: crate::IdleWorkSessionQuery,
    ) -> StoreFuture<'_, Vec<crate::IdleWorkSession>> {
        VolatileRuntimeStore::idle_work_sessions(self, query)
    }

    fn set_session_proxy(&self, change: SessionProxyChange) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::set_session_proxy(self, change)
    }

    fn rename_session(&self, change: SessionTitleChange) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::rename_session(self, change)
    }

    fn disable_automatic_title(&self, session_id: &SessionId) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::disable_automatic_title(self, session_id)
    }

    fn commit_session_title_generation(
        &self,
        commit: SessionTitleGenerationCommit,
    ) -> StoreFuture<'_, SessionTitleGenerationCommitResult> {
        VolatileRuntimeStore::commit_session_title_generation(self, commit)
    }

    fn set_session_pinned(&self, change: SessionPinnedChange) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::set_session_pinned(self, change)
    }

    fn set_message_feedback(&self, change: MessageFeedbackChange) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::set_message_feedback(self, change)
    }

    fn load_message_feedback(
        &self,
        session_id: &SessionId,
    ) -> StoreFuture<'_, Vec<StoredMessageFeedback>> {
        VolatileRuntimeStore::load_message_feedback(self, session_id)
    }

    fn set_session_model(&self, change: ModelChange) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::set_session_model(self, change)
    }

    fn set_session_reasoning_effort(&self, change: ReasoningEffortChange) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::set_session_reasoning_effort(self, change)
    }

    fn set_session_variant(&self, change: VariantChange) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::set_session_variant(self, change)
    }

    fn set_session_approval_mode(&self, change: ApprovalModeChange) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::set_session_approval_mode(self, change)
    }

    fn rewrite_from_user(&self, rewrite: ConversationRewrite) -> StoreFuture<'_, RewriteResult> {
        VolatileRuntimeStore::rewrite_from_user(self, rewrite)
    }

    fn shutdown(&self) -> StoreFuture<'_, ()> {
        VolatileRuntimeStore::shutdown(self)
    }
}
