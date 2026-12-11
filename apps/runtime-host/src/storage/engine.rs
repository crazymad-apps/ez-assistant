//! SQLite connection、Session 投影与 Conversation 加载入口。

use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

use agent_model::SystemPromptSnapshot;
use assistant_protocol::{ConversationOwner, SessionId, SessionTitleOrigin};
use assistant_runtime::{
    ConversationMessageLocationRequest, ConversationNavigationRequest,
    ConversationRawWindowRequest, ConversationWindowRequest, NewStoredSession, RecoveredRuntime,
    StoredConversationMessageLocation, StoredConversationNavigation, StoredConversationRawWindow,
    StoredConversationState, StoredConversationWindow, StoredSession, StoredSessionLifecycle,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use super::{
    BLOBS_DIRECTORY, BUSY_TIMEOUT, DATA_DIRECTORY, DATABASE_FILE, DELETION_STAGING_DIRECTORY,
    SESSIONS_DIRECTORY, STAGING_DIRECTORY, StorageResult, WORKSPACES_DIRECTORY, body_path,
    conflict, conversation, database_write_error, internal_error, invalid_data,
    invalid_data_with_source,
    mode::{
        agent_variant_value, approval_mode_value, parse_agent_variant, parse_approval_mode,
        parse_reasoning_effort, reasoning_effort_value,
    },
    non_negative_u64, positive_u64, schema,
    session_resources::remove_created_session_directories,
    sync_directory,
};
use crate::config_source::prepare_private_directory;

/// 单一阻塞 worker 内部的具体存储引擎。
pub(super) struct StorageEngine {
    pub(super) runtime_home: PathBuf,
    pub(super) resource_paths: std::sync::Arc<crate::user_paths::UserPaths>,
    pub(super) sessions_directory: PathBuf,
    pub(super) workspaces_directory: PathBuf,
    pub(super) blobs_directory: PathBuf,
    pub(super) upload_staging_directory: PathBuf,
    pub(super) deletion_staging_directory: PathBuf,
    pub(super) connection: Connection,
    pub(super) unavailable_sessions: HashSet<String>,
    pub(super) unavailable_child_tasks: HashSet<(String, String)>,
    pub(super) conversation_indexes: conversation::ConversationIndexCache,
    pub(super) recall_index_available: bool,
    // 仅由完成独立备份后的迁移控制器启用，不作为产品配置或持久化兼容开关。
    pub(super) allow_legacy_history: bool,
    // 迁移期间按 v1 完成原有回执，源 SQL 幂等键留待同一次换代交接。
    pub(super) retain_input_identities: bool,
    /// 个人版用户域发布 Ready 后首次正文回收开启；升级专用 Engine 和企业用户域保持关闭。
    pub(super) blob_collection_started: bool,
}

impl StorageEngine {
    pub(super) fn history_version(&self) -> u32 {
        if self.retain_input_identities {
            conversation::PREVIOUS_HISTORY_VERSION
        } else {
            conversation::HISTORY_VERSION
        }
    }

    pub(super) fn read_owner_document(
        &self,
        path: &Path,
        owner: &ConversationOwner,
        generation: u64,
    ) -> StorageResult<conversation::ConversationDocument> {
        let document =
            conversation::read_document_version(path, owner, generation, self.history_version())?;
        if document.history.is_none() && !self.allow_legacy_history {
            return Err(invalid_data("conversation history header is missing"));
        }
        Ok(document)
    }
    /// 写入失败后文件尾部可能已有待提交帧；只读入口不能把它提前发布为可靠历史。
    /// 回执恢复通过专用底层原语执行，不经过产品读取入口。
    pub(super) fn ensure_no_pending_history(&self, owner: &ConversationOwner) -> StorageResult<()> {
        let pending: bool = match owner {
            ConversationOwner::MainSession { session_id } => self.connection.query_row(
                "SELECT EXISTS(SELECT 1 FROM body_appends WHERE session_id=?1)",
                [session_id.as_str()], |row| row.get(0),
            ),
            ConversationOwner::ChildTask { session_id, child_task_id } => self.connection.query_row(
                "SELECT EXISTS(SELECT 1 FROM child_body_appends WHERE session_id=?1 AND child_task_id=?2)",
                params![session_id.as_str(), child_task_id.as_str()], |row| row.get(0),
            ),
        }.map_err(|source| internal_error("conversation commit state could not be checked", source))?;
        if pending {
            return Err(invalid_data(
                "conversation has an unfinished history append",
            ));
        }
        Ok(())
    }
    pub(super) fn load_conversation_history(
        &mut self,
        owner: ConversationOwner,
    ) -> StorageResult<assistant_runtime::StoredConversationHistory> {
        self.ensure_no_pending_history(&owner)?;
        let (generation, path) = match &owner {
            ConversationOwner::MainSession { session_id } => {
                super::filesystem::validate_session_component(session_id)?;
                if self.unavailable_sessions.contains(session_id.as_str()) {
                    return Err(invalid_data("session conversation is unavailable"));
                }
                let generation = self.session_generation(session_id)?;
                (
                    generation,
                    body_path(&self.session_directory(session_id)?, generation),
                )
            }
            ConversationOwner::ChildTask {
                session_id,
                child_task_id,
            } => {
                super::filesystem::validate_session_component(session_id)?;
                super::filesystem::validate_child_task_component(child_task_id)?;
                if self.unavailable_child_tasks.contains(&(
                    session_id.as_str().to_owned(),
                    child_task_id.as_str().to_owned(),
                )) {
                    return Err(invalid_data("child conversation is unavailable"));
                }
                let generation = self.child_history_generation(session_id, child_task_id)?;
                (
                    generation,
                    self.child_body(session_id, child_task_id, generation)?,
                )
            }
        };
        self.conversation_indexes
            .read_history(&path, &owner, generation)
    }
    /// 迁移控制器已完成只读准入及独立备份，临时交出唯一 Connection 以闭合旧恢复事实。
    /// 不运行 Runtime、不开放业务队列；调用者最终取回同一 Connection 继续切换事务。
    pub(super) fn for_history_upgrade(
        runtime_home: &Path,
        connection: Connection,
    ) -> StorageResult<Self> {
        let data = runtime_home.join(DATA_DIRECTORY);
        let directories = [
            data.join(SESSIONS_DIRECTORY),
            data.join(WORKSPACES_DIRECTORY),
            data.join(BLOBS_DIRECTORY),
            data.join(STAGING_DIRECTORY),
            data.join(DELETION_STAGING_DIRECTORY),
        ];
        for directory in &directories {
            prepare_private_directory(directory).map_err(|source| {
                internal_error("history upgrade directory could not be prepared", source)
            })?;
        }
        Ok(Self {
            runtime_home: runtime_home.to_path_buf(),
            resource_paths: std::sync::Arc::new(crate::user_paths::UserPaths::new(
                runtime_home,
                Vec::new(),
            )),
            sessions_directory: directories[0].clone(),
            workspaces_directory: directories[1].clone(),
            blobs_directory: directories[2].clone(),
            upload_staging_directory: directories[3].clone(),
            deletion_staging_directory: directories[4].clone(),
            connection,
            unavailable_sessions: HashSet::new(),
            unavailable_child_tasks: HashSet::new(),
            conversation_indexes: conversation::ConversationIndexCache::with_version(
                conversation::PREVIOUS_HISTORY_VERSION,
            ),
            recall_index_available: false,
            allow_legacy_history: true,
            retain_input_identities: true,
            blob_collection_started: false,
        })
    }

    #[cfg(test)]
    pub(super) fn open(runtime_home: &Path) -> StorageResult<Self> {
        Self::open_with_progress(runtime_home, None)
    }

    pub(super) fn open_with_progress(
        runtime_home: &Path,
        progress: Option<&tokio::sync::watch::Sender<crate::storage::DatabaseStartupProgress>>,
    ) -> StorageResult<Self> {
        if let Some(progress) = progress {
            progress.send_replace(super::DatabaseStartupProgress {
                progress: None,
                stage: assistant_protocol::RuntimeHostStartupStage::DatabaseCheck,
                database_version: None,
                min_compatible_host_version: None,
            });
        }
        let data_directory = runtime_home.join(DATA_DIRECTORY);
        let sessions_directory = data_directory.join(SESSIONS_DIRECTORY);
        let workspaces_directory = data_directory.join(WORKSPACES_DIRECTORY);
        let blobs_directory = data_directory.join(BLOBS_DIRECTORY);
        let upload_staging_directory = data_directory.join(STAGING_DIRECTORY);
        let deletion_staging_directory = data_directory.join(DELETION_STAGING_DIRECTORY);
        // 文件缺失与全新用户域不同：已有配套内容时拒绝新建空库，避免掩盖数据丢失。
        if !data_directory
            .join(DATABASE_FILE)
            .try_exists()
            .map_err(|source| internal_error("database path check failed", source))?
            && data_directory
                .try_exists()
                .map_err(|source| internal_error("data directory check failed", source))?
            && fs::read_dir(&data_directory)
                .map_err(|source| internal_error("data directory read failed", source))?
                .next()
                .is_some()
        {
            return Err(invalid_data(
                "database is missing while managed data remains",
            ));
        }
        // 准入必须先于业务目录创建、权限修改和任何写连接；失败时只保留外层诊断。
        super::migrations::align(runtime_home, |stage| {
            if let Some(progress) = progress {
                progress.send_replace(stage);
            }
        })
        .map_err(|source| internal_error("runtime database version alignment failed", source))?;
        prepare_private_directory(&data_directory).map_err(|source| {
            internal_error("runtime data directory could not be prepared", source)
        })?;
        prepare_private_directory(&sessions_directory).map_err(|source| {
            internal_error("runtime sessions directory could not be prepared", source)
        })?;
        prepare_private_directory(&workspaces_directory).map_err(|source| {
            internal_error("runtime workspaces directory could not be prepared", source)
        })?;
        prepare_private_directory(&blobs_directory).map_err(|source| {
            internal_error("runtime blobs directory could not be prepared", source)
        })?;
        prepare_private_directory(&upload_staging_directory).map_err(|source| {
            internal_error(
                "runtime upload staging directory could not be prepared",
                source,
            )
        })?;
        prepare_private_directory(&deletion_staging_directory).map_err(|source| {
            internal_error(
                "runtime deletion staging directory could not be prepared",
                source,
            )
        })?;

        let database_path = data_directory.join(DATABASE_FILE);
        super::filesystem::prepare_private_file(&database_path)?;
        let mut connection = Connection::open(&database_path)
            .map_err(|source| internal_error("runtime database could not be opened", source))?;
        connection.busy_timeout(BUSY_TIMEOUT).map_err(|source| {
            internal_error("runtime database timeout could not be set", source)
        })?;
        connection
            .pragma_update(None, "journal_mode", "DELETE")
            .map_err(|source| {
                internal_error("runtime database journal mode could not be set", source)
            })?;
        connection
            .pragma_update(None, "synchronous", "FULL")
            .map_err(|source| {
                internal_error("runtime database durability could not be set", source)
            })?;
        connection
            .pragma_update(None, "foreign_keys", true)
            .map_err(|source| {
                internal_error("runtime database foreign keys could not be enabled", source)
            })?;
        let recall_index_available = schema::initialize_recall_fts(&mut connection);

        let mut engine = Self {
            runtime_home: runtime_home.to_path_buf(),
            resource_paths: std::sync::Arc::new(crate::user_paths::UserPaths::new(
                runtime_home,
                Vec::new(),
            )),
            sessions_directory,
            workspaces_directory,
            blobs_directory,
            upload_staging_directory,
            deletion_staging_directory,
            connection,
            unavailable_sessions: HashSet::new(),
            unavailable_child_tasks: HashSet::new(),
            conversation_indexes: conversation::ConversationIndexCache::default(),
            recall_index_available,
            allow_legacy_history: false,
            retain_input_identities: false,
            blob_collection_started: false,
        };
        if let Some(progress) = progress {
            progress.send_modify(|current| {
                current.stage = assistant_protocol::RuntimeHostStartupStage::Recovery
            });
        }
        engine.recover_session_deletions()?;
        engine.repair_workspace_resources()?;
        Ok(engine)
    }

    pub(super) fn load_runtime(&mut self) -> StorageResult<RecoveredRuntime> {
        self.recover_materialization_orphans()?;
        self.repair_session_resources()?;
        self.recover_attachments()?;
        let pending_clear_sessions = self.recover_session_history_operations()?;
        let mut unavailable = self.recover_body_appends()?;
        self.unavailable_child_tasks = self.recover_child_storage()?;
        self.interrupt_nonterminal_child_tasks()?;
        // parent delegate result 必须在 child 工具交换和 child 终态修复之后重建。
        unavailable.extend(self.recover_pending_tool_exchanges()?);
        self.unavailable_sessions = unavailable;
        let mut tool_image_diagnostics = self.recover_tool_images()?;
        // clear 已切换到空 Conversation 后，遗留 tool image 只代表精确物理清理尚未
        // 收敛，不能反过来把新的空 generation 标记为不可用。
        tool_image_diagnostics.retain(|session_id| !pending_clear_sessions.contains(session_id));
        self.unavailable_sessions.extend(tool_image_diagnostics);
        self.pause_running_goals_for_recovery()?;
        self.backfill_session_usage()?;
        let mut state = RecoveredRuntime {
            devices: self.load_devices()?,
            workspaces: self.load_all_workspaces()?,
            attachments: self.load_attachments()?,
            sessions: self.load_sessions()?,
            inputs: self.load_inputs()?,
            session_commands: self.load_session_commands()?,
            mcp_input_selections: self.load_mcp_input_selections()?,
            runs: self.load_unfinished_runs_scoped(None)?,
            run_history: Vec::new(),
            child_tasks: self.load_unfinished_child_tasks_scoped(None)?,
            child_history: Vec::new(),
            work_plans: self.load_all_work_plans()?,
            goals: self.load_all_goals()?,
            skill_activations: self.load_skill_activations()?,
        };
        let available: Vec<_> = state
            .sessions
            .iter()
            .filter(|session| session.conversation_state == StoredConversationState::Available)
            .map(|session| session.session_id.clone())
            .collect();
        for session_id in available {
            self.load_session_history_state(&session_id, &mut state)?;
        }
        Ok(state)
    }

    pub(super) fn create_session(
        &mut self,
        session: NewStoredSession,
    ) -> StorageResult<StoredSession> {
        super::filesystem::validate_session_component(&session.session_id)?;
        if let Some(owner) = &session.work_owner {
            // 接待会话是带联系人的主控；其余归属助理的会话都是工作会话。
            let reception = session.role == assistant_runtime::SessionRole::Controller;
            if (reception && session.contact_id.is_none())
                || (!reception && session.role != assistant_runtime::SessionRole::Standard)
                || session.assistant.is_some()
            {
                return Err(super::conflict("invalid work session owner"));
            }
            if let Some(existing) = self.load_sessions_scoped(Some(&session.session_id))?.pop() {
                if existing.assistant_id.as_ref() == Some(owner)
                    && existing.role == session.role
                    && existing.contact_id == session.contact_id
                {
                    return Ok(existing);
                }
                return Err(super::conflict("work session id already in use"));
            }
        }
        let prompt_json = serde_json::to_string(&session.system_prompt)
            .map_err(|source| internal_error("system prompt could not be encoded", source))?;
        let skill_catalog_json = "{}";
        let paths = self.prepare_new_session_directories(&session)?;
        let body_path = body_path(&paths.session_directory, 1);
        conversation::create_empty(
            &body_path,
            &ConversationOwner::MainSession {
                session_id: session.session_id.clone(),
            },
            1,
        )?;
        if let Err(error) = sync_directory(&paths.session_directory) {
            remove_created_session_directories(&paths);
            return Err(error);
        }
        let persisted = (|| -> StorageResult<()> {
            let transaction = self
                .connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|source| {
                    database_write_error("session transaction could not be started", source)
                })?;
            if let Some(owner) = session
                .work_owner
                .as_ref()
                .filter(|_| session.role == assistant_runtime::SessionRole::Standard)
            {
                let allowed: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM assistants WHERE assistant_id=?1 AND deleting_at_ms IS NULL) AND (SELECT count(*) FROM sessions WHERE assistant_id=?1 AND contact_id IS ?3 AND role='standard' AND lifecycle='active' AND session_id LIKE 'work\\_%' ESCAPE '\\') < ?2",
                    params![owner.as_str(), assistant_runtime::MAX_ASSISTANT_WORK_SESSIONS as i64, session.contact_id.as_ref().map(|id| id.as_str())], |row| row.get(0))
                    .map_err(|e| internal_error("work session limit could not be checked", e))?;
                if !allowed {
                    return Err(super::conflict(
                        "work session owner unavailable or capacity reached",
                    ));
                }
            }
            // 同一事务建立助理和唯一主控；提交失败由下方移除本次新建的会话目录。
            if let Some(assistant) = &session.assistant {
                super::assistant::insert(&transaction, assistant)?;
            }
            transaction
                .execute(
                    "INSERT INTO sessions (
                        session_id, title, model_id, reasoning_effort, system_prompt_json, skill_catalog_json, current_variant,
                        approval_mode, role, lifecycle, body_generation, message_count, created_at_ms,
                        updated_at_ms, archived_at_ms, is_pinned, title_origin,
                        materialization_key, automatic_title_pending, model_provider_instance_id, agent_shell_kind, agent_shell_environment_json, model_source, assistant_id, custom_agent_json, contact_id
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'active', 1, 0, ?10, ?10, NULL, 0, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)",
                    params![
                        session.session_id.as_str(),
                        session.title,
                        session.model_selection.as_ref().map(|selection| selection.model_id.as_str()),
                        session.reasoning_effort.map(reasoning_effort_value),
                        prompt_json,
                        skill_catalog_json,
                        agent_variant_value(session.current_variant),
                        approval_mode_value(session.approval_mode),
                        match session.role {
                            assistant_runtime::SessionRole::Standard => "standard",
                            assistant_runtime::SessionRole::Controller => "controller",
                        },
                        session.created_at_ms,
                        match session.title_origin {
                            SessionTitleOrigin::Generated => "generated",
                            SessionTitleOrigin::User => "user",
                        },
                        session.materialization_key.as_ref().map(|key| key.as_str()),
                        i64::from(session.automatic_title_pending),
                        session.model_selection.as_ref().map(|selection| selection.provider_instance_id.as_str()),
                        session.agent_shell_kind.map(super::mode::shell_kind_value),
super::agent_shell::encode_environment(session.agent_shell_environment.as_ref())?,
                        super::model_management::selection_source(session.model_selection.as_ref()),
                        session.assistant.as_ref().map(|a|a.snapshot.assistant_id.as_str()).or_else(|| session.work_owner.as_ref().map(|id| id.as_str())),
                        session.custom_agent.as_ref().map(serde_json::to_string).transpose().map_err(|e| internal_error("custom agent could not be encoded", e))?,
                        session.contact_id.as_ref().map(|id| id.as_str()),
                    ],
                )
                .map_err(|source| {
                    database_write_error("session could not be created in runtime storage", source)
                })?;
            Self::insert_session_resources(&transaction, &session)?;
            transaction
                .execute(
                    "INSERT INTO session_usage (session_id, backfilled, updated_at_ms)
                     VALUES (?1, 1, ?2)",
                    params![session.session_id.as_str(), session.created_at_ms],
                )
                .map_err(|source| {
                    database_write_error("session usage could not be initialized", source)
                })?;
            transaction.commit().map_err(|source| {
                database_write_error("session transaction could not be committed", source)
            })?;
            Ok(())
        })();
        if let Err(error) = persisted {
            let _ = fs::remove_file(&body_path);
            remove_created_session_directories(&paths);
            return Err(error);
        }
        sync_directory(&self.sessions_directory)?;

        let recall_owner = assistant_protocol::ConversationOwner::MainSession {
            session_id: session.session_id.clone(),
        };
        let _ = self.initialize_recall_owner(&recall_owner, 1, session.created_at_ms);

        Ok(StoredSession {
            assistant_id: session
                .assistant
                .map(|a| a.snapshot.assistant_id)
                .or(session.work_owner),
            contact_id: session.contact_id,
            context_management_mode: None,
            server_history_key: None,
            custom_agent: session.custom_agent,
            agent_shell_kind: session.agent_shell_kind,
            agent_shell_environment: session.agent_shell_environment.clone(),
            session_id: session.session_id,
            title: session.title,
            model_selection: session.model_selection,
            reasoning_effort: session.reasoning_effort,
            system_prompt: session.system_prompt,

            environment: session.environment,
            lifecycle: StoredSessionLifecycle::Active,
            current_variant: session.current_variant,
            approval_mode: session.approval_mode,
            role: session.role,
            materialization_key: session.materialization_key,
            automatic_title_pending: session.automatic_title_pending,
            proxy: None,
            pc_output_hosting: None,
            body_generation: 1,
            message_count: 0,
            created_at_ms: session.created_at_ms,
            updated_at_ms: session.created_at_ms,
            archived_at_ms: None,
            is_pinned: false,
            title_origin: session.title_origin,
            conversation_state: StoredConversationState::Available,
        })
    }

    pub(super) fn load_execution_window(
        &mut self,
        session_id: &SessionId,
    ) -> StorageResult<assistant_runtime::ExecutionWindow> {
        let owner = ConversationOwner::MainSession {
            session_id: session_id.clone(),
        };
        self.ensure_no_pending_history(&owner)?;
        super::filesystem::validate_session_component(session_id)?;
        if self.unavailable_sessions.contains(session_id.as_str()) {
            return Err(invalid_data("session conversation is unavailable"));
        }
        let generation = self.session_generation(session_id)?;
        self.conversation_indexes.read_execution_window(
            &body_path(&self.session_directory(session_id)?, generation),
            &owner,
            generation,
        )
    }

    pub(super) fn load_conversation(
        &mut self,
        session_id: &SessionId,
    ) -> StorageResult<agent_types::ConversationSnapshot> {
        self.ensure_no_pending_history(&ConversationOwner::MainSession {
            session_id: session_id.clone(),
        })?;
        super::filesystem::validate_session_component(session_id)?;
        if self.unavailable_sessions.contains(session_id.as_str()) {
            return Err(invalid_data("session conversation is unavailable"));
        }
        let generation = self.session_generation(session_id)?;
        if !self.allow_legacy_history {
            return self.conversation_indexes.read_owned(
                &body_path(&self.session_directory(session_id)?, generation),
                &ConversationOwner::MainSession {
                    session_id: session_id.clone(),
                },
                generation,
            );
        }
        self.read_owner_document(
            &body_path(&self.session_directory(session_id)?, generation),
            &ConversationOwner::MainSession {
                session_id: session_id.clone(),
            },
            generation,
        )
        .map(|document| document.conversation)
    }

    pub(super) fn load_conversation_window(
        &mut self,
        request: ConversationWindowRequest,
    ) -> StorageResult<StoredConversationWindow> {
        let path = self.conversation_body_for_generation(&request.owner, request.generation)?;
        self.conversation_indexes
            .validate_owner(&path, &request.owner, request.generation)?;
        self.conversation_indexes.read_window(
            &path,
            request.generation,
            request.end,
            request.turn_limit,
        )
    }

    fn conversation_body_for_generation(
        &mut self,
        owner: &ConversationOwner,
        generation: u64,
    ) -> StorageResult<PathBuf> {
        self.ensure_no_pending_history(owner)?;
        let path = match owner {
            ConversationOwner::MainSession { session_id } => {
                super::filesystem::validate_session_component(session_id)?;
                if self.unavailable_sessions.contains(session_id.as_str()) {
                    return Err(invalid_data("session conversation is unavailable"));
                }
                if self.session_generation(session_id)? != generation {
                    return Err(conflict("conversation generation changed"));
                }
                body_path(&self.session_directory(session_id)?, generation)
            }
            ConversationOwner::ChildTask {
                session_id,
                child_task_id,
            } => {
                super::filesystem::validate_session_component(session_id)?;
                super::filesystem::validate_child_task_component(child_task_id)?;
                if self.unavailable_child_tasks.contains(&(
                    session_id.as_str().to_owned(),
                    child_task_id.as_str().to_owned(),
                )) {
                    return Err(invalid_data("child conversation is unavailable"));
                }
                if self.child_history_generation(session_id, child_task_id)? != generation {
                    return Err(conflict("conversation generation changed"));
                }
                self.child_body(session_id, child_task_id, generation)?
            }
        };
        Ok(path)
    }

    pub(super) fn read_conversation_navigation(
        &mut self,
        request: ConversationNavigationRequest,
    ) -> StorageResult<StoredConversationNavigation> {
        let path = self.conversation_body_for_generation(&request.owner, request.generation)?;
        self.conversation_indexes.read_navigation(&path, request)
    }

    pub(super) fn load_conversation_raw_window(
        &mut self,
        request: ConversationRawWindowRequest,
    ) -> StorageResult<StoredConversationRawWindow> {
        let path = self.conversation_body_for_generation(&request.owner, request.generation)?;
        self.conversation_indexes
            .validate_owner(&path, &request.owner, request.generation)?;
        let (conversation, end, total) =
            self.conversation_indexes
                .read_raw_window(&path, request.start, request.limit)?;
        let start = request.start.min(total);
        let history = self
            .conversation_indexes
            .read_history_window(&path, &conversation)?;
        Ok(StoredConversationRawWindow {
            generation: request.generation,
            start,
            end,
            total,
            conversation,
            history,
        })
    }

    pub(super) fn locate_conversation_message(
        &mut self,
        request: ConversationMessageLocationRequest,
    ) -> StorageResult<Option<StoredConversationMessageLocation>> {
        self.ensure_no_pending_history(&request.owner)?;
        let (generation, path) = match &request.owner {
            ConversationOwner::MainSession { session_id } => {
                super::filesystem::validate_session_component(session_id)?;
                if self.unavailable_sessions.contains(session_id.as_str()) {
                    return Err(invalid_data("session conversation is unavailable"));
                }
                let generation = self.session_generation(session_id)?;
                (
                    generation,
                    body_path(&self.session_directory(session_id)?, generation),
                )
            }
            ConversationOwner::ChildTask {
                session_id,
                child_task_id,
            } => {
                super::filesystem::validate_session_component(session_id)?;
                super::filesystem::validate_child_task_component(child_task_id)?;
                if self.unavailable_child_tasks.contains(&(
                    session_id.as_str().to_owned(),
                    child_task_id.as_str().to_owned(),
                )) {
                    return Err(invalid_data("child conversation is unavailable"));
                }
                let generation = self.child_history_generation(session_id, child_task_id)?;
                (
                    generation,
                    self.child_body(session_id, child_task_id, generation)?,
                )
            }
        };
        self.conversation_indexes
            .validate_owner(&path, &request.owner, generation)?;
        self.conversation_indexes
            .locate_message(&path, &request.message_id)?
            .map(|(ordinal, display_ordinal, visible_before)| {
                Ok(StoredConversationMessageLocation {
                    generation,
                    message_ordinal: u64::try_from(ordinal).map_err(|source| {
                        internal_error("conversation ordinal exceeds storage range", source)
                    })?,
                    display_ordinal: display_ordinal.map(u64::try_from).transpose().map_err(
                        |source| {
                            internal_error(
                                "conversation display ordinal exceeds storage range",
                                source,
                            )
                        },
                    )?,
                    visible_before: u64::try_from(visible_before).map_err(|source| {
                        internal_error("conversation display ordinal exceeds storage range", source)
                    })?,
                })
            })
            .transpose()
    }

    pub(super) fn load_sessions(&self) -> StorageResult<Vec<StoredSession>> {
        self.load_sessions_scoped(None)
    }

    pub(super) fn load_sessions_scoped(
        &self,
        session_id: Option<&assistant_protocol::SessionId>,
    ) -> StorageResult<Vec<StoredSession>> {
        let predicate = if session_id.is_some() {
            "sessions.session_id = ?1"
        } else {
            "?1 IS NULL"
        };
        let mut statement = self
            .connection
            .prepare(&format!("SELECT session_id, title, json_array(sessions.model_provider_instance_id, sessions.model_id, sessions.model_source), reasoning_effort, system_prompt_json, '{{}}', current_variant,
                        approval_mode, role, proxy_controller_session_id, proxy_changed_at_ms,
                        sessions.lifecycle, body_generation, message_count, created_at_ms,
                        sessions.updated_at_ms,
                        archived_at_ms, is_pinned, title_origin,
                        sessions.pc_output_device_id, devices.display_name,
                        sessions.materialization_key, sessions.automatic_title_pending, sessions.agent_shell_kind, sessions.agent_shell_environment_json, sessions.custom_agent_json, sessions.server_history_key, sessions.context_management_mode, sessions.assistant_id, sessions.contact_id
                 FROM sessions
                 LEFT JOIN devices ON devices.device_id = sessions.pc_output_device_id
                 WHERE {predicate} ORDER BY created_at_ms, session_id"))
            .map_err(|source| internal_error("runtime sessions could not be queried", source))?;
        let rows = statement
            .query_map(
                [session_id.map(assistant_protocol::SessionId::as_str)],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, String>(6)?,
                        row.get::<_, String>(7)?,
                        row.get::<_, String>(8)?,
                        row.get::<_, Option<String>>(9)?,
                        row.get::<_, Option<i64>>(10)?,
                        row.get::<_, String>(11)?,
                        row.get::<_, i64>(12)?,
                        row.get::<_, i64>(13)?,
                        row.get::<_, i64>(14)?,
                        row.get::<_, i64>(15)?,
                        row.get::<_, Option<i64>>(16)?,
                        row.get::<_, i64>(17)?,
                        row.get::<_, String>(18)?,
                        row.get::<_, Option<String>>(19)?,
                        row.get::<_, Option<String>>(20)?,
                        row.get::<_, Option<String>>(21)?,
                        row.get::<_, i64>(22)?,
                        row.get::<_, Option<String>>(23)?,
                        row.get::<_, Option<String>>(24)?,
                        row.get::<_, Option<String>>(25)?,
                        row.get::<_, Option<String>>(26)?,
                        row.get::<_, Option<String>>(27)?,
                        row.get::<_, Option<String>>(28)?,
                        row.get::<_, Option<String>>(29)?,
                    ))
                },
            )
            .map_err(|source| internal_error("runtime sessions could not be read", source))?;

        let mut sessions = Vec::new();
        for row in rows {
            let (
                session_id,
                title,
                model_selection,
                reasoning_effort,
                prompt_json,
                _retired_skill_catalog,
                current_variant,
                approval_mode,
                role,
                proxy_controller_session_id,
                proxy_changed_at_ms,
                lifecycle,
                body_generation,
                message_count,
                created_at_ms,
                updated_at_ms,
                archived_at_ms,
                is_pinned,
                title_origin,
                pc_output_device_id,
                pc_output_device_name,
                materialization_key,
                automatic_title_pending,
                agent_shell_kind,
                agent_shell_environment,
                custom_agent_json,
                server_history_key,
                context_management_mode,
                assistant_id,
                contact_id,
            ) = row.map_err(|source| {
                internal_error("runtime session row could not be read", source)
            })?;
            let parsed_session_id = SessionId::new(session_id.clone()).map_err(|source| {
                invalid_data_with_source("stored session id is invalid", source)
            })?;
            super::filesystem::validate_session_component(&parsed_session_id).map_err(|_| {
                invalid_data("stored session id cannot be used as a path component")
            })?;
            let parsed_model_selection =
                super::model_management::read_selection_json(&model_selection)?;
            let system_prompt: SystemPromptSnapshot =
                serde_json::from_str(&prompt_json).map_err(|source| {
                    invalid_data_with_source("stored system prompt is invalid", source)
                })?;
            let environment = self.load_session_environment(&parsed_session_id)?;
            let lifecycle = match lifecycle.as_str() {
                "active" => StoredSessionLifecycle::Active,
                "archived" => StoredSessionLifecycle::Archived,
                _ => return Err(invalid_data("stored session lifecycle is invalid")),
            };
            sessions.push(StoredSession {
                assistant_id: assistant_id
                    .map(assistant_protocol::AssistantId::new)
                    .transpose()
                    .map_err(|_| invalid_data("invalid assistant identity"))?,
                contact_id: contact_id
                    .map(assistant_protocol::AssistantContactId::new)
                    .transpose()
                    .map_err(|_| invalid_data("invalid contact identity"))?,
                context_management_mode: context_management_mode
                    .as_deref()
                    .map(super::mode::parse_context_management_mode)
                    .transpose()?,
                server_history_key,
                custom_agent: custom_agent_json
                    .map(|value| serde_json::from_str(&value))
                    .transpose()
                    .map_err(|source| {
                        invalid_data_with_source("stored custom agent is invalid", source)
                    })?,
                agent_shell_kind: super::mode::parse_shell_kind(agent_shell_kind)?,
                agent_shell_environment: agent_shell_environment
                    .map(|value| serde_json::from_str(&value))
                    .transpose()
                    .map_err(|source| {
                        invalid_data_with_source("stored shell environment is invalid", source)
                    })?,
                session_id: parsed_session_id.clone(),
                title,
                model_selection: parsed_model_selection,
                reasoning_effort: parse_reasoning_effort(reasoning_effort)?,
                system_prompt,
                environment,
                lifecycle,
                current_variant: parse_agent_variant(&current_variant)?,
                approval_mode: parse_approval_mode(&approval_mode)?,
                role: match role.as_str() {
                    "standard" => assistant_runtime::SessionRole::Standard,
                    "controller" => assistant_runtime::SessionRole::Controller,
                    _ => return Err(invalid_data("stored session role is invalid")),
                },
                materialization_key: materialization_key
                    .map(assistant_protocol::IdempotencyKey::new)
                    .transpose()
                    .map_err(|source| {
                        invalid_data_with_source(
                            "stored session materialization key is invalid",
                            source,
                        )
                    })?,
                automatic_title_pending: match automatic_title_pending {
                    0 => false,
                    1 => true,
                    _ => {
                        return Err(invalid_data(
                            "stored automatic title pending state is invalid",
                        ));
                    }
                },
                proxy: match (proxy_controller_session_id, proxy_changed_at_ms) {
                    (Some(controller_session_id), Some(changed_at_ms)) => {
                        Some(assistant_runtime::SessionProxyState {
                            controller_session_id: SessionId::new(controller_session_id).map_err(
                                |source| {
                                    invalid_data_with_source(
                                        "stored proxy controller id is invalid",
                                        source,
                                    )
                                },
                            )?,
                            changed_at_ms,
                        })
                    }
                    (None, None) => None,
                    _ => return Err(invalid_data("stored session proxy is incomplete")),
                },
                pc_output_hosting: match (pc_output_device_id, pc_output_device_name) {
                    (Some(device_id), Some(device_name)) => {
                        Some(assistant_runtime::PcOutputHosting {
                            device_id: assistant_protocol::DeviceId::new(device_id).map_err(
                                |source| {
                                    invalid_data_with_source(
                                        "stored hosting device id is invalid",
                                        source,
                                    )
                                },
                            )?,
                            device_name,
                        })
                    }
                    (None, None) => None,
                    _ => return Err(invalid_data("stored session hosting is incomplete")),
                },
                body_generation: positive_u64(
                    body_generation,
                    "stored body generation is invalid",
                )?,
                message_count: non_negative_u64(message_count, "stored message count is invalid")?,
                created_at_ms,
                updated_at_ms,
                archived_at_ms,
                is_pinned: match is_pinned {
                    0 => false,
                    1 => true,
                    _ => return Err(invalid_data("stored session pinned state is invalid")),
                },
                title_origin: match title_origin.as_str() {
                    "generated" => SessionTitleOrigin::Generated,
                    "user" => SessionTitleOrigin::User,
                    _ => return Err(invalid_data("stored session title origin is invalid")),
                },
                conversation_state: if self.unavailable_sessions.contains(&session_id) {
                    StoredConversationState::Unavailable
                } else {
                    StoredConversationState::Available
                },
            });
        }
        let roles = sessions
            .iter()
            .map(|session| (session.session_id.clone(), session.role))
            .collect::<std::collections::BTreeMap<_, _>>();
        for session in &sessions {
            if session.role == assistant_runtime::SessionRole::Controller && session.proxy.is_some()
            {
                return Err(invalid_data("controller session cannot be proxied"));
            }
            if let Some(proxy) = &session.proxy
                && (proxy.controller_session_id == session.session_id
                    || roles.get(&proxy.controller_session_id)
                        != Some(&assistant_runtime::SessionRole::Controller))
            {
                return Err(invalid_data("stored session proxy target is invalid"));
            }
        }
        Ok(sessions)
    }

    pub(super) fn session_generation(&self, session_id: &SessionId) -> StorageResult<u64> {
        let generation = self
            .connection
            .query_row(
                "SELECT body_generation FROM sessions WHERE session_id = ?1",
                [session_id.as_str()],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .map_err(|source| internal_error("session generation could not be queried", source))?
            .ok_or_else(|| conflict("session does not exist in runtime storage"))?;
        positive_u64(generation, "stored body generation is invalid")
    }

    pub(super) fn session_directory(&self, session_id: &SessionId) -> StorageResult<PathBuf> {
        super::filesystem::validate_session_component(session_id)?;
        Ok(self.sessions_directory.join(session_id.as_str()))
    }
}
