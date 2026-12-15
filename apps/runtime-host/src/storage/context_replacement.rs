//! 活动父 Run/子任务的上下文压缩 generation 切换。

use std::fs;

use assistant_protocol::ConversationOwner;
use assistant_runtime::{ContextReplacement, ContextReplacementResult, ContextReplacementTarget};
use rusqlite::{TransactionBehavior, params};

use super::{
    StorageEngine, StorageResult, body_path, child_body_path, child_task_directory, conflict,
    conversation, database_write_error, internal_error,
    session_history::ensure_session_history_idle, sync_directory, to_i64,
};

impl StorageEngine {
    /// 先写入重建的系统提示词，再切换正文；正文失败时还原提示词。
    /// 两步之间退出也安全：会话下次输入会把聊天中过时的内容重新告知。
    pub(super) fn replace_context(
        &mut self,
        mut replacement: ContextReplacement,
    ) -> StorageResult<ContextReplacementResult> {
        let (ContextReplacementTarget::Run { session_id, .. }
        | ContextReplacementTarget::IdleSession { session_id, .. }) = &replacement.target
        else {
            return self.replace_conversation(replacement);
        };
        let Some(prompt) = replacement.system_prompt.take() else {
            return self.replace_conversation(replacement);
        };
        let session_id = session_id.clone();
        let prompt = serde_json::to_string(&prompt)
            .map_err(|source| internal_error("system prompt could not be serialized", source))?;
        let previous: String = self
            .connection
            .query_row(
                "SELECT system_prompt_json FROM sessions WHERE session_id = ?1",
                [session_id.as_str()],
                |row| row.get(0),
            )
            .map_err(|source| internal_error("system prompt could not be loaded", source))?;
        self.write_system_prompt(&session_id, &prompt)?;
        let result = self.replace_conversation(replacement);
        if result.is_err() {
            self.write_system_prompt(&session_id, &previous)?;
        }
        result
    }

    fn write_system_prompt(
        &self,
        session_id: &assistant_protocol::SessionId,
        prompt: &str,
    ) -> StorageResult<()> {
        self.connection
            .execute(
                "UPDATE sessions SET system_prompt_json = ?1 WHERE session_id = ?2",
                params![prompt, session_id.as_str()],
            )
            .map(drop)
            .map_err(|source| database_write_error("system prompt could not be saved", source))
    }

    fn replace_conversation(
        &mut self,
        replacement: ContextReplacement,
    ) -> StorageResult<ContextReplacementResult> {
        let native = native_boundary(&replacement.conversation).is_some();
        let mode: Option<String> = match &replacement.target {
            ContextReplacementTarget::Run { session_id, .. } | ContextReplacementTarget::IdleSession { session_id, .. } => self.connection.query_row("SELECT context_management_mode FROM sessions WHERE session_id = ?1", [session_id.as_str()], |row| row.get(0)),
            ContextReplacementTarget::ChildTask { child_task_id, session_id } => self.connection.query_row("SELECT context_management_mode FROM child_tasks WHERE child_task_id = ?1 AND session_id = ?2", params![child_task_id.as_str(), session_id.as_str()], |row| row.get(0)),
        }.map_err(|source| internal_error("compaction owner mode could not be checked", source))?;
        if native != (mode.as_deref() == Some("server_compaction")) {
            return Err(conflict(
                "compaction mechanism does not match frozen owner mode",
            ));
        }
        match replacement.target {
            ContextReplacementTarget::Run { session_id, run_id } => {
                let active = self
                    .connection
                    .query_row(
                        "SELECT COUNT(*) FROM runs
                     WHERE run_id = ?1 AND session_id = ?2 AND status = 'running'
                       AND NOT EXISTS (
                           SELECT 1 FROM pending_tool_exchanges
                           WHERE run_id = ?1 AND session_id = ?2
                       )",
                        params![run_id.as_str(), session_id.as_str()],
                        |row| row.get::<_, i64>(0),
                    )
                    .map_err(|source| {
                        internal_error("active run context could not be checked", source)
                    })?;
                if active != 1 {
                    return Err(conflict("run context is not replaceable"));
                }
                let product_history = self.load_conversation(&session_id)?;
                let merged = assistant_runtime::merge_context_replacement_with_product_history(
                    &product_history,
                    &replacement.conversation,
                )?;
                if let Some(boundary) = native_boundary(&replacement.conversation) {
                    let mode: Option<String> = self
                        .connection
                        .query_row(
                            "SELECT context_management_mode FROM sessions WHERE session_id = ?1",
                            [session_id.as_str()],
                            |row| row.get(0),
                        )
                        .map_err(|e| {
                            internal_error("session compaction mode could not be checked", e)
                        })?;
                    if mode.as_deref() != Some("server_compaction") {
                        return Err(conflict("native compaction mode mismatch"));
                    }
                    let generation = self.session_generation(&session_id)?;
                    let operation_id = format!(
                        "native-compact:{}:{}",
                        run_id.as_str(),
                        boundary.id.as_str()
                    );
                    self.append_messages(super::recovery::AppendRequest {
                        operation_id,
                        session_id,
                        run_id,
                        messages: vec![agent_types::ConversationMessage::Assistant(
                            boundary.clone(),
                        )],
                        message_step: None,
                        created_at_ms: replacement.changed_at_ms,
                    })?;
                    return Ok(ContextReplacementResult {
                        source_generation: generation,
                        result_generation: generation,
                        product_message_count: merged.messages.len() as u64,
                    });
                }
                let plan = self.begin_replacement(session_id, merged, replacement.changed_at_ms)?;
                if let Err(error) = self.commit_replacement(&plan) {
                    if let Ok(directory) = self.session_directory(&plan.session_id) {
                        let _ = fs::remove_file(body_path(&directory, plan.new_generation));
                    }
                    return Err(error);
                }
                Ok(ContextReplacementResult {
                    source_generation: plan.previous_generation,
                    result_generation: plan.new_generation,
                    product_message_count: plan.message_count,
                })
            }
            ContextReplacementTarget::ChildTask {
                session_id,
                child_task_id,
            } => self.replace_child_context(
                session_id,
                child_task_id,
                replacement.conversation,
                replacement.changed_at_ms,
            ),
            ContextReplacementTarget::IdleSession {
                session_id,
                expected_generation,
                operation_id,
                compacted_message_count,
                retained_message_count,
            } => self.replace_idle_session_context(
                session_id,
                expected_generation,
                operation_id,
                compacted_message_count,
                retained_message_count,
                replacement.conversation,
                replacement.changed_at_ms,
            ),
        }
    }

    fn replace_child_context(
        &mut self,
        session_id: assistant_protocol::SessionId,
        child_task_id: assistant_protocol::ChildTaskId,
        snapshot: agent_types::ConversationSnapshot,
        changed_at_ms: i64,
    ) -> StorageResult<ContextReplacementResult> {
        let product_history = self.load_child_conversation(&session_id, &child_task_id)?;
        let merged = assistant_runtime::merge_context_replacement_with_product_history(
            &product_history,
            &snapshot,
        )?;
        if let Some(boundary) = native_boundary(&snapshot) {
            let active: i64 = self.connection.query_row(
                "SELECT COUNT(*) FROM child_tasks WHERE child_task_id = ?1 AND session_id = ?2
                 AND context_management_mode = 'server_compaction' AND status = 'running'
                 AND NOT EXISTS (SELECT 1 FROM child_pending_tool_exchanges WHERE child_task_id = ?1)",
                params![child_task_id.as_str(), session_id.as_str()], |row| row.get(0),
            ).map_err(|e| internal_error("native child boundary could not be checked", e))?;
            if active != 1 {
                return Err(conflict("native child context is not appendable"));
            }
            let generation = self.child_generation(&session_id, &child_task_id)?;
            self.append_child_messages(super::recovery::ChildAppendRequest {
                operation_id: format!(
                    "native-compact:{}:{}",
                    child_task_id.as_str(),
                    boundary.id.as_str()
                ),
                child_task_id,
                session_id,
                messages: vec![agent_types::ConversationMessage::Assistant(
                    boundary.clone(),
                )],
                message_step: None,
                created_at_ms: changed_at_ms,
                purpose: super::append_effect::AppendPurpose::Messages,
            })?;
            return Ok(ContextReplacementResult {
                source_generation: generation,
                result_generation: generation,
                product_message_count: merged.messages.len() as u64,
            });
        }
        let owner = ConversationOwner::ChildTask {
            session_id: session_id.clone(),
            child_task_id: child_task_id.clone(),
        };
        let mut history = self.history_for_replacement(&owner, &merged)?;
        let previous_generation = self.child_generation(&session_id, &child_task_id)?;
        let task_directory =
            child_task_directory(&self.session_directory(&session_id)?, &child_task_id);
        let mut new_generation = previous_generation
            .checked_add(1)
            .ok_or_else(|| conflict("child conversation generation is exhausted"))?;
        while child_body_path(&task_directory, new_generation).exists() {
            new_generation = new_generation
                .checked_add(1)
                .ok_or_else(|| conflict("child conversation generation is exhausted"))?;
        }
        let new_path = child_body_path(&task_directory, new_generation);
        for child in &mut history.child_tasks {
            child.body_generation = new_generation;
            child.message_count = merged.messages.len() as u64;
        }
        conversation::write_generation(&new_path, &owner, new_generation, &merged, &history)?;
        sync_directory(&task_directory)?;

        let message_count = u64::try_from(merged.messages.len()).map_err(|source| {
            assistant_runtime::StoreError::with_source(
                assistant_runtime::StoreErrorKind::InvalidInput,
                "replacement child conversation is too large",
                source,
            )
        })?;
        let new_usage =
            self.new_replacement_usage_messages(&owner, previous_generation, &snapshot)?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|source| {
                internal_error("child context replacement could not begin", source)
            })?;
        let updated = transaction
            .execute(
                "UPDATE child_tasks
             SET body_generation = ?1, message_count = ?2
             WHERE child_task_id = ?3 AND session_id = ?4 AND body_generation = ?5
               AND status = 'running'
               AND NOT EXISTS (
                   SELECT 1 FROM child_pending_tool_exchanges
                   WHERE child_task_id = ?3
               )",
                params![
                    to_i64(new_generation, "child body generation exceeds SQLite range")?,
                    to_i64(message_count, "child message count exceeds SQLite range")?,
                    child_task_id.as_str(),
                    session_id.as_str(),
                    to_i64(
                        previous_generation,
                        "child body generation exceeds SQLite range"
                    )?,
                ],
            )
            .map_err(|source| {
                database_write_error("child context could not be switched", source)
            })?;
        if updated != 1 {
            let _ = fs::remove_file(&new_path);
            return Err(conflict("child context is not replaceable"));
        }
        super::usage::record_usage_messages(
            &transaction,
            &ConversationOwner::ChildTask {
                session_id: session_id.clone(),
                child_task_id: child_task_id.clone(),
            },
            new_usage,
            changed_at_ms,
        )?;
        super::usage::snapshot::replace_context(&transaction, &owner, &snapshot)?;
        transaction.commit().map_err(|source| {
            database_write_error("child context replacement could not be committed", source)
        })?;

        self.mark_recall_owner_dirty_now(
            &ConversationOwner::ChildTask {
                session_id: session_id.clone(),
                child_task_id: child_task_id.clone(),
            },
            new_generation,
        );

        // 新 generation 已包含完整产品历史；旧 generation 只做 best-effort 清理。
        if fs::remove_file(child_body_path(&task_directory, previous_generation)).is_ok() {
            let _ = sync_directory(&task_directory);
        }
        Ok(ContextReplacementResult {
            source_generation: previous_generation,
            result_generation: new_generation,
            product_message_count: message_count,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn replace_idle_session_context(
        &mut self,
        session_id: assistant_protocol::SessionId,
        expected_generation: u64,
        operation_id: assistant_protocol::IdempotencyKey,
        compacted_message_count: u64,
        retained_message_count: u64,
        snapshot: agent_types::ConversationSnapshot,
        changed_at_ms: i64,
    ) -> StorageResult<ContextReplacementResult> {
        let product_history = self.load_conversation(&session_id)?;
        let merged = assistant_runtime::merge_context_replacement_with_product_history(
            &product_history,
            &snapshot,
        )?;
        let plan = self.begin_replacement(session_id.clone(), merged, changed_at_ms)?;
        if plan.previous_generation != expected_generation {
            let _ = fs::remove_file(body_path(
                &self.session_directory(&session_id)?,
                plan.new_generation,
            ));
            return Err(conflict("compact session generation changed"));
        }
        let result = self.commit_idle_session_replacement(
            &plan,
            &operation_id,
            compacted_message_count,
            retained_message_count,
        );
        if result.is_err()
            && let Ok(directory) = self.session_directory(&session_id)
        {
            let _ = fs::remove_file(body_path(&directory, plan.new_generation));
        }
        result.map(|()| ContextReplacementResult {
            source_generation: plan.previous_generation,
            result_generation: plan.new_generation,
            product_message_count: plan.message_count,
        })
    }

    fn commit_idle_session_replacement(
        &mut self,
        plan: &super::recovery::ReplacementPlan,
        operation_id: &assistant_protocol::IdempotencyKey,
        compacted_message_count: u64,
        retained_message_count: u64,
    ) -> StorageResult<()> {
        let session_directory = self.session_directory(&plan.session_id)?;
        let new_path = body_path(&session_directory, plan.new_generation);
        let replacement = self
            .read_owner_document(
                &new_path,
                &assistant_protocol::ConversationOwner::MainSession {
                    session_id: plan.session_id.clone(),
                },
                plan.new_generation,
            )?
            .conversation;
        let owner = ConversationOwner::MainSession {
            session_id: plan.session_id.clone(),
        };
        let new_usage =
            self.new_replacement_usage_messages(&owner, plan.previous_generation, &replacement)?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|source| internal_error("idle context replacement could not begin", source))?;
        ensure_session_history_idle(&transaction, &plan.session_id)?;
        let updated = transaction
            .execute(
                "UPDATE sessions
                 SET body_generation = ?1, message_count = ?2
                 WHERE session_id = ?3 AND body_generation = ?4 AND lifecycle = 'active'",
                params![
                    to_i64(plan.new_generation, "body generation exceeds SQLite range")?,
                    to_i64(plan.message_count, "message count exceeds SQLite range")?,
                    plan.session_id.as_str(),
                    to_i64(
                        plan.previous_generation,
                        "body generation exceeds SQLite range"
                    )?,
                ],
            )
            .map_err(|source| database_write_error("idle context could not be switched", source))?;
        if updated != 1 {
            return Err(conflict("idle session context is not replaceable"));
        }
        let receipt_updated = transaction
            .execute(
                "UPDATE session_history_operations
                 SET state = 'completed', result_generation = ?2,
                     compacted_message_count = ?3, retained_message_count = ?4,
                     finished_at_ms = ?5
                 WHERE operation_id = ?1 AND session_id = ?6 AND kind = 'compact'
                   AND state = 'preparing' AND source_generation = ?7",
                params![
                    operation_id.as_str(),
                    to_i64(
                        plan.new_generation,
                        "compact result generation exceeds range"
                    )?,
                    to_i64(
                        compacted_message_count,
                        "compacted message count exceeds range"
                    )?,
                    to_i64(
                        retained_message_count,
                        "retained message count exceeds range"
                    )?,
                    plan.changed_at_ms,
                    plan.session_id.as_str(),
                    to_i64(
                        plan.previous_generation,
                        "compact source generation exceeds range"
                    )?,
                ],
            )
            .map_err(|source| database_write_error("compact receipt could not commit", source))?;
        if receipt_updated != 1 {
            return Err(conflict("compact receipt is not preparing"));
        }
        super::usage::record_usage_messages(
            &transaction,
            &ConversationOwner::MainSession {
                session_id: plan.session_id.clone(),
            },
            new_usage,
            plan.changed_at_ms,
        )?;
        super::usage::snapshot::replace_context(&transaction, &owner, &replacement)?;
        transaction.commit().map_err(|source| {
            database_write_error("idle context replacement could not commit", source)
        })?;
        self.mark_recall_owner_dirty_now(
            &ConversationOwner::MainSession {
                session_id: plan.session_id.clone(),
            },
            plan.new_generation,
        );
        if fs::remove_file(body_path(&session_directory, plan.previous_generation)).is_ok() {
            sync_directory(&session_directory)?;
        }
        Ok(())
    }
}

fn native_boundary(
    snapshot: &agent_types::ConversationSnapshot,
) -> Option<&agent_types::AssistantMessage> {
    snapshot.messages.iter().find_map(|message| match message {
        agent_types::ConversationMessage::Assistant(message)
            if message.purpose == agent_types::AssistantMessagePurpose::ContextCompaction =>
        {
            Some(message)
        }
        _ => None,
    })
}
