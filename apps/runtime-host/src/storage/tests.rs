#[path = "tests/queue_claim.rs"]
mod queue_claim;
#[path = "tests/sidebar_order.rs"]
mod sidebar_order;
#[path = "tests/sidebar_query.rs"]
mod sidebar_query;
use assistant_runtime::{StoredWorkspaceLifecycle, WorkspaceRemoval};

#[path = "tests/attachment_import.rs"]
mod attachment_import;
#[path = "tests/cards.rs"]
mod cards;
#[path = "tests/commands.rs"]
mod commands;
#[path = "tests/history_files.rs"]
mod history_files;
#[path = "tests/input_identity.rs"]
mod input_identity;
#[path = "tests/input_selections.rs"]
mod input_selections;
#[path = "tests/questions.rs"]
mod questions;
#[path = "tests/run_controls.rs"]
mod run_controls;
#[path = "tests/usage.rs"]
mod usage;
use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    hint::black_box,
    io::{Seek, SeekFrom, Write},
    path::Path,
    time::Instant,
};

#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

use agent_core::ExchangeReceipt;
use agent_memory::{MemoryPropertyValue, PinnedMemoryCategory, PinnedMemoryEntry, PinnedMemoryId};
use agent_model::SystemPromptSnapshot;
use agent_types::InternalContextPart;
use agent_types::{
    AssistantMessage, AssistantPart, ContextSummaryMessage, ContextUsageAdjustment,
    ConversationMessage, ConversationSnapshot, FileReference, FileReferencesPart, FinishReason,
    MessageId, ModelIdentity, OpaqueProviderState, PartId, ProtocolId, ProviderId, ReasoningPart,
    TextPart, TokenUsage, ToolCall, ToolCallId, ToolImageReference, ToolMessage, ToolName,
    ToolResult, ToolResultContent, ToolResultPart, ToolResultStatus, TranscriptVisibility,
    UserMessage, UserMessageOrigin, UserPart,
};
use assistant_protocol::{
    AttachmentId, ChildTaskId, ChildTaskStatus, CompactSessionOutcome, ConversationOwner, DeviceId,
    GoalId, IdempotencyKey, InputId, McpServerKey, MessageFeedback, ModelSelection,
    ProviderInstanceId, RunId, RunStatus, SessionHistoryCleanupStatus, SessionId,
    SessionTitleOrigin, TodoItemId, WorkspaceId,
};
use assistant_runtime::{
    ApprovalModeChange, ArchiveChange, ChildTaskStart, ChildToolExecutionStart,
    CompletedChildToolExchange, CompletedToolExchange, ContextReplacement,
    ContextReplacementTarget, ConversationMessageLocationRequest, ConversationRewrite,
    ConversationSearchRequest, ConversationSearchScope, ConversationWindowRequest,
    CrossSessionInputBinding, CrossSessionInputEnvelope, DesktopInputSource, DeviceInputSource,
    DeviceLifecycle, DeviceNameChange, DevicePublicKey, DeviceRevocation,
    ForkedAttachmentReference, GoalInputBinding, GoalStop, InputChannelSource, InputModality,
    InputOrigin, MessageFeedbackChange, ModelChange, NewAttachmentUpload, NewPairedDevice,
    NewStoredChildTask, NewStoredInput, NewStoredSession, NewStoredSessionMaterialization,
    NewWorkspaceRegistration, OutputPreference, PcOutputHostingChange, PendingChildToolExchange,
    PendingToolExchange, PermissionDocument, PermissionEffect, PermissionFileOperation,
    PermissionFileRevision, PermissionFileScope, PermissionFileStore, PersonaMutation,
    PinnedMemoryCreatedBy, PinnedMemoryMutation, QueuePriorityChange, RuntimeStore,
    SessionDeletion, SessionExecutionEnvironment, SessionFork, SessionHistoryClear,
    SessionHistoryCompactionPreparation, SessionHistoryCompactionPreparationResult,
    SessionPinnedChange, SessionProxyChange, SessionRole, SessionTitleChange,
    SessionTitleGenerationCommit, SkillCandidate, SkillCatalog, SkillDiscovery,
    SkillDiscoveryStatus, SkillMetadata, SkillName, SkillNameState, SkillNameStateChange,
    SkillSource, StoreErrorKind, StoredAttachmentState, StoredChildTaskSettlement,
    StoredConversationState, StoredGoal, StoredGoalBudget, StoredGoalObjective,
    StoredGoalObjectivePart, StoredGoalPauseReason, StoredGoalSettlementEffect, StoredGoalState,
    StoredMcpSelection, StoredRunSettlement, StoredSession, StoredSessionLifecycle,
    StoredTerminalRunInputReconciliation, StoredTodoItemStatus, StoredWorkPlanItem,
    ToolExecutionStart, UserMessageCommit, VariantChange, WorkPlanClear, WorkPlanMutation,
    WorkspaceUpdate,
};
use assistant_runtime::{SkillActivationOwner, SkillActivationTrigger, StoredSkillActivation};
use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

#[tokio::test]
async fn personal_agent_cas_survives_restart_and_delete_has_verified_backup() {
    use assistant_protocol::{AgentCapabilityReference, CustomAgentConfig};
    use assistant_runtime::{CustomAgentMutation, StoredCustomAgent, custom_agent_revision};

    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(".runtime-test");
    fs::create_dir_all(&base).unwrap();
    let home = tempfile::Builder::new()
        .prefix("c03-m3-agent-store-")
        .tempdir_in(&base)
        .unwrap();
    let store = LocalRuntimeStore::open(home.path(), 4).await.unwrap();
    let first = StoredCustomAgent {
        config: CustomAgentConfig {
            name: "库房 CAD 绘图助手".into(),
            description: "仓储平面图".into(),
            prompt: "先读取规则和原图。".into(),
            skills: vec![AgentCapabilityReference {
                name: "compact-shelving-cad".into(),
                plugin: Some("warehouse-cad-guidance".into()),
            }],
            mcp: vec![AgentCapabilityReference {
                name: "autocad-ai".into(),
                plugin: None,
            }],
        },
        created_at_ms: 1,
        updated_at_ms: 1,
    };
    assert_eq!(
        store
            .mutate_custom_agent(CustomAgentMutation::Save {
                expected_revision: None,
                next: first.clone(),
            })
            .await
            .unwrap(),
        Some(first.clone())
    );
    let revision = custom_agent_revision(&first.config);
    let stale = store
        .mutate_custom_agent(CustomAgentMutation::Save {
            expected_revision: None,
            next: first.clone(),
        })
        .await
        .unwrap_err();
    assert_eq!(stale.kind(), StoreErrorKind::Conflict);
    store.shutdown().await.unwrap();

    let database = home.path().join(DATA_DIRECTORY).join(DATABASE_FILE);
    let backup = home.path().join("before-agent-delete.sqlite3");
    fs::copy(&database, &backup).unwrap();
    let backup_db = Connection::open(&backup).unwrap();
    let backup_count: i64 = backup_db
        .query_row("SELECT COUNT(*) FROM custom_agents", [], |row| row.get(0))
        .unwrap();
    assert_eq!(backup_count, 1);
    drop(backup_db);

    let reopened = LocalRuntimeStore::open(home.path(), 4).await.unwrap();
    assert_eq!(
        reopened.list_custom_agents().await.unwrap(),
        vec![first.clone()]
    );
    let stale_delete = reopened
        .mutate_custom_agent(CustomAgentMutation::Delete {
            name: first.config.name.clone(),
            expected_revision: "stale".into(),
        })
        .await
        .unwrap_err();
    assert_eq!(stale_delete.kind(), StoreErrorKind::Conflict);
    assert!(
        reopened
            .mutate_custom_agent(CustomAgentMutation::Delete {
                name: first.config.name.clone(),
                expected_revision: revision,
            })
            .await
            .unwrap()
            .is_none()
    );
    assert!(reopened.list_custom_agents().await.unwrap().is_empty());
    reopened.shutdown().await.unwrap();
    let final_db = Connection::open(database).unwrap();
    let final_count: i64 = final_db
        .query_row("SELECT COUNT(*) FROM custom_agents", [], |row| row.get(0))
        .unwrap();
    assert_eq!(final_count, 0);
}

fn desktop_channel_source() -> assistant_runtime::InputChannelSource {
    assistant_runtime::InputChannelSource::Desktop(DesktopInputSource {
        modality: assistant_runtime::InputModality::Text,
        requested_output: assistant_runtime::OutputPreference::Text,
    })
}

use super::{
    DATA_DIRECTORY, DATABASE_FILE, LocalRuntimeStore, SESSIONS_DIRECTORY, StorageEngine,
    append_effect::AppendPurpose,
    body_path, child_body_path, child_task_directory, conversation,
    recovery::{AppendRequest, ReplacementPlan},
};

fn accepted_control(
    value: &assistant_runtime::AcceptedInput,
) -> (
    &assistant_runtime::StoredInput,
    &assistant_runtime::StoredRun,
) {
    match value {
        assistant_runtime::AcceptedInput::Control { input, run, .. } => {
            (input, run.as_ref().expect("fixture has been claimed"))
        }
        assistant_runtime::AcceptedInput::Historical { .. } => {
            panic!("expected unfinished execution control")
        }
    }
}

fn session_id(value: &str) -> SessionId {
    SessionId::new(value).expect("session id")
}

fn run_id(value: &str) -> RunId {
    RunId::new(value).expect("run id")
}

fn child_task_id(value: &str) -> ChildTaskId {
    ChildTaskId::new(value).expect("child task id")
}

fn workspace_id(value: &str) -> WorkspaceId {
    WorkspaceId::new(value).expect("workspace id")
}

fn model_selection(model_id: &str) -> ModelSelection {
    ModelSelection {
        source: assistant_protocol::ModelSelectionSource::Local,
        provider_instance_id: ProviderInstanceId::new("fixture-provider").expect("provider"),
        model_id: model_id.to_owned(),
    }
}

pub(super) fn new_session(value: &str, sessions_directory: &Path) -> NewStoredSession {
    let session_directory = sessions_directory.join(value);
    let private_directory = session_directory.join("private");
    NewStoredSession {
        assistant: None,
        work_owner: None,
        contact_id: None,
        custom_agent: None,
        agent_shell_kind: None,
        agent_shell_environment: None,
        session_id: session_id(value),
        materialization_key: None,
        title: format!("Session {value}"),
        title_origin: assistant_protocol::SessionTitleOrigin::Generated,
        automatic_title_pending: false,
        model_selection: Some(model_selection("fixture-model")),
        reasoning_effort: None,
        system_prompt: SystemPromptSnapshot::new(vec!["stable prompt".to_owned()]),

        environment: SessionExecutionEnvironment {
            workspace_id: None,
            working_directory: private_directory.to_string_lossy().into_owned(),
            additional_workspace_directories: Vec::new(),
            workspace_private_directory: None,
            session_attachment_directory: session_directory
                .join("attachments")
                .to_string_lossy()
                .into_owned(),
            session_tool_image_directory: session_directory
                .join("tool-images")
                .to_string_lossy()
                .into_owned(),
            session_private_directory: private_directory.to_string_lossy().into_owned(),
        },
        current_variant: assistant_protocol::AgentVariant::Build,
        approval_mode: assistant_protocol::ApprovalMode::Ask,
        role: assistant_runtime::SessionRole::Standard,
        created_at_ms: 1_000,
    }
}

#[tokio::test]
async fn frozen_agent_snapshot_is_saved_in_session_and_restored() {
    use assistant_protocol::{CustomAgentConfig, CustomAgentSnapshot, CustomAgentSource};
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(".runtime-test");
    fs::create_dir_all(&base).unwrap();
    let home = tempfile::Builder::new()
        .prefix("c03-m3-agent-session-")
        .tempdir_in(&base)
        .unwrap();
    let mut engine = open_engine(&home);
    let mut created = new_session("frozen-agent-session", &engine.sessions_directory);
    let agent = CustomAgentSnapshot {
        source: CustomAgentSource::Personal,
        config: CustomAgentConfig {
            name: "审阅助手".into(),
            description: "审阅".into(),
            prompt: "保留原始规则".into(),
            skills: Vec::new(),
            mcp: Vec::new(),
        },
        revision: "sha256:fixture".into(),
        created_at_ms: Some(1),
        updated_at_ms: Some(1),
    };
    created.custom_agent = Some(agent.clone());
    created.system_prompt = SystemPromptSnapshot::new(vec![agent.config.prompt.clone()]);
    assert_eq!(
        engine.create_session(created).unwrap().custom_agent,
        Some(agent.clone())
    );
    drop(engine);
    let reopened = open_engine(&home);
    let restored = reopened.load_sessions().unwrap();
    assert_eq!(restored.len(), 1);
    assert_eq!(restored[0].custom_agent, Some(agent.clone()));
    assert_eq!(restored[0].system_prompt.parts(), &[agent.config.prompt]);
}

#[test]
fn agent_shell_binding_and_global_default_survive_reopen_independently() {
    use assistant_protocol::ShellKind;
    let root = TempDir::new().expect("isolated runtime home");
    let mut engine = open_engine(&root);
    assert_eq!(engine.load_default_agent_shell().unwrap(), None);
    engine
        .save_default_agent_shell(ShellKind::Powershell7)
        .unwrap();
    let mut request = new_session("shell-persist", &engine.sessions_directory);
    request.agent_shell_kind = Some(ShellKind::Cmd);
    let confirmed = assistant_runtime::FrozenShellEnvironment {
        kind: ShellKind::Cmd,
        operating_system: "windows".into(),
        program: "C:/confirmed/cmd.exe".into(),
        fixed_args: vec!["/d".into(), "/s".into(), "/c".into()],
        command_prefix: "chcp 65001>nul & ".into(),
        dialect: "CMD fixture".into(),
    };
    request.agent_shell_environment = Some(confirmed.clone());
    let created = engine.create_session(request).unwrap();
    assert_eq!(created.agent_shell_kind, Some(ShellKind::Cmd));
    engine.save_default_agent_shell(ShellKind::GitBash).unwrap();
    let mut fork_request = new_session("shell-fork", &engine.sessions_directory);
    fork_request.agent_shell_kind = created.agent_shell_kind;
    fork_request.agent_shell_environment = created.agent_shell_environment.clone();
    let forked = engine
        .fork_session(SessionFork {
            source_session_id: created.session_id.clone(),
            source_generation: 1,
            session: fork_request,
            conversation: ConversationSnapshot::new(Vec::new()),
            attachments: Vec::new(),
            tool_images: Vec::new(),
            skill_activations: Vec::new(),
            mcp_selections: Vec::new(),
            session_commands: Vec::new(),
            work_plan: None,
            goal: None,
        })
        .unwrap();
    assert_eq!(forked.session.agent_shell_kind, Some(ShellKind::Cmd));
    for archived in [true, false] {
        engine
            .set_session_archive(ArchiveChange {
                work_owner: None,
                contact_id: None,
                session_id: created.session_id.clone(),
                archived,
                changed_at_ms: 2_000,
            })
            .unwrap();
    }
    let cleared = engine
        .clear_session_history(SessionHistoryClear {
            operation_id: IdempotencyKey::new("shell-clear").unwrap(),
            session_id: created.session_id.clone(),
            expected_generation: 1,
            system_prompt: created.system_prompt.clone(),
            environment: created.environment.clone(),
            expected_role: SessionRole::Standard,
            changed_at_ms: 3_000,
        })
        .unwrap();
    assert_eq!(cleared.session.agent_shell_kind, Some(ShellKind::Cmd));
    assert_eq!(
        cleared.session.agent_shell_environment.as_ref(),
        Some(&confirmed)
    );
    drop(engine);
    let engine = open_engine(&root);
    assert_eq!(
        engine.load_default_agent_shell().unwrap(),
        Some(ShellKind::GitBash)
    );
    let restored = engine
        .load_sessions()
        .unwrap()
        .into_iter()
        .find(|session| session.session_id == created.session_id)
        .unwrap();
    assert_eq!(restored.agent_shell_kind, Some(ShellKind::Cmd));
    assert_eq!(restored.agent_shell_environment.as_ref(), Some(&confirmed));
    assert!(
        engine
            .load_sessions()
            .unwrap()
            .iter()
            .all(|session| session.agent_shell_environment.as_ref() == Some(&confirmed))
    );
    assert_eq!(
        engine
            .load_sessions()
            .unwrap()
            .into_iter()
            .find(|session| session.session_id == forked.session.session_id)
            .unwrap()
            .agent_shell_kind,
        Some(ShellKind::Cmd)
    );
}

fn assert_default_session_permissions(session: &StoredSession) {
    let document = PermissionDocument::parse(
        &fs::read(
            Path::new(&session.environment.session_private_directory).join("permissions.json"),
        )
        .expect("default session permissions"),
    )
    .expect("valid default session permissions");
    assert_eq!(document.rules.len(), 16);
    assert!(
        document
            .rules
            .iter()
            .filter(|rule| {
                !matches!(
                    &rule.matcher,
                    assistant_runtime::PermissionMatcher::General(_)
                )
            })
            .all(|rule| rule.effect == PermissionEffect::Allow)
    );
    assert_eq!(
        document
            .rules
            .iter()
            .filter(|rule| rule.variants == [assistant_protocol::AgentVariant::Build])
            .count(),
        3
    );
    assert!(document.rules.iter().any(|rule| {
        rule.effect == PermissionEffect::Allow
            && matches!(
                &rule.matcher,
                assistant_runtime::PermissionMatcher::General(matcher)
                    if matcher.tool_name == "list_pinned_memories"
            )
    }));
    assert!(document.rules.iter().any(|rule| {
        rule.effect == PermissionEffect::Allow
            && matches!(
                &rule.matcher,
                assistant_runtime::PermissionMatcher::General(matcher)
                    if matcher.tool_name == "recall_memory"
            )
    }));
    for tool_name in ["pin_memory", "update_pinned_memory", "unpin_memory"] {
        assert!(document.rules.iter().any(|rule| {
            rule.effect == PermissionEffect::Ask
                && matches!(
                    &rule.matcher,
                    assistant_runtime::PermissionMatcher::General(matcher)
                        if matcher.tool_name == tool_name
                )
        }));
    }
    assert_eq!(
        document
            .rules
            .iter()
            .filter(|rule| {
                matches!(
                    &rule.matcher,
                    assistant_runtime::PermissionMatcher::File(matcher)
                        if matcher.path == session.environment.session_private_directory
                            && matcher.path_match == assistant_runtime::PathMatch::Recursive
                )
            })
            .count(),
        7
    );
    assert_eq!(
        document
            .rules
            .iter()
            .filter(|rule| {
                matches!(
                    &rule.matcher,
                    assistant_runtime::PermissionMatcher::File(matcher)
                        if matcher.path == session.environment.session_attachment_directory
                            && matcher.path_match == assistant_runtime::PathMatch::Recursive
                            && matches!(
                                matcher.operation,
                                PermissionFileOperation::Read
                                    | PermissionFileOperation::List
                                    | PermissionFileOperation::Find
                                    | PermissionFileOperation::Search
                            )
                )
            })
            .count(),
        4
    );
}

#[test]
fn title_generation_commit_uses_automatic_cas_and_records_auxiliary_usage() {
    let temporary = TempDir::new().expect("tempdir");
    let mut engine = StorageEngine::open(temporary.path()).expect("open engine");
    let mut session = new_session("s-title-generation", &engine.sessions_directory);
    session.automatic_title_pending = true;
    let stored = engine.create_session(session).expect("create session");
    let result = engine
        .commit_session_title_generation(SessionTitleGenerationCommit {
            session_id: stored.session_id.clone(),
            trigger: assistant_protocol::SessionTitleGenerationTriggerSnapshot::Automatic,
            expected_title: Some(stored.title.clone()),
            title: Some("生成标题".to_owned()),
            request_attempted: true,
            usage: Some(TokenUsage {
                input_tokens: 10,
                output_tokens: 3,
                total_tokens: 13,
                cached_input_tokens: None,
                reasoning_tokens: None,
            }),
            completed_at_ms: 2_000,
        })
        .expect("commit generated title");
    assert!(result.applied);
    assert_eq!(result.title, "生成标题");
    assert!(!result.automatic_title_pending);
    let usage = engine
        .get_session_usage(&stored.session_id)
        .expect("read usage");
    assert_eq!(usage.auxiliary_request_count, 1);
    assert_eq!(usage.auxiliary_total_tokens, 13);

    engine
        .rename_session(SessionTitleChange {
            session_id: stored.session_id.clone(),
            title: "用户标题".to_owned(),
            changed_at_ms: 3_000,
        })
        .expect("rename session");
    let stale = engine
        .commit_session_title_generation(SessionTitleGenerationCommit {
            session_id: stored.session_id,
            trigger: assistant_protocol::SessionTitleGenerationTriggerSnapshot::Automatic,
            expected_title: Some("生成标题".to_owned()),
            title: Some("迟到标题".to_owned()),
            request_attempted: false,
            usage: None,
            completed_at_ms: 4_000,
        })
        .expect("settle stale title");
    assert!(!stale.applied);
    assert_eq!(stale.title, "用户标题");
    assert_eq!(stale.title_origin, SessionTitleOrigin::User);
}

#[test]
fn session_roles_and_proxy_bindings_persist_without_a_controller_unique_constraint() {
    let temporary = TempDir::new().expect("tempdir");
    let mut engine = StorageEngine::open(temporary.path()).expect("open engine");
    let mut later = new_session("s-controller-later", &engine.sessions_directory);
    later.role = SessionRole::Controller;
    later.created_at_ms = 20;
    engine
        .create_session(later)
        .expect("create later controller");
    let mut first = new_session("s-controller-first", &engine.sessions_directory);
    first.role = SessionRole::Controller;
    first.created_at_ms = 10;
    engine
        .create_session(first)
        .expect("create first controller");
    engine
        .create_session(new_session("s-standard", &engine.sessions_directory))
        .expect("create standard session");
    engine
        .set_session_proxy(SessionProxyChange {
            target_session_id: session_id("s-standard"),
            controller_session_id: session_id("s-controller-first"),
            enabled: true,
            changed_at_ms: 30,
        })
        .expect("enable proxy");

    drop(engine);
    let mut reopened = StorageEngine::open(temporary.path()).expect("reopen engine");
    let recovered = reopened.load_runtime().expect("recover role and proxy");
    assert_eq!(
        recovered
            .sessions
            .iter()
            .filter(|session| session.role == SessionRole::Controller)
            .count(),
        2
    );
    let standard = recovered
        .sessions
        .iter()
        .find(|session| session.session_id == session_id("s-standard"))
        .expect("standard session");
    assert_eq!(
        standard.proxy,
        Some(assistant_runtime::SessionProxyState {
            controller_session_id: session_id("s-controller-first"),
            changed_at_ms: 30,
        })
    );

    reopened
        .connection
        .execute(
            "UPDATE sessions
             SET proxy_controller_session_id = 's-controller-first', proxy_changed_at_ms = 40
             WHERE session_id = 's-controller-later'",
            [],
        )
        .expect("inject invalid controller proxy");
    assert_eq!(
        reopened
            .load_runtime()
            .expect_err("controller proxy must fail closed")
            .kind(),
        StoreErrorKind::InvalidData
    );
}

#[test]
fn controller_delivery_binding_persists_and_user_takeover_is_atomic() {
    let temporary = TempDir::new().expect("tempdir");
    let mut engine = StorageEngine::open(temporary.path()).expect("open engine");
    let mut controller = new_session("s-delivery-controller", &engine.sessions_directory);
    controller.role = SessionRole::Controller;
    engine
        .create_session(controller)
        .expect("create controller");
    engine
        .create_session(new_session("s-delivery-target", &engine.sessions_directory))
        .expect("create target");
    let controller_session_id = session_id("s-delivery-controller");
    let target_session_id = session_id("s-delivery-target");
    let controller_input_id = InputId::new("i-delivery-controller").expect("input id");
    let controller_run_id = run_id("r-delivery-controller");
    let controller_message = raw_user_message("m-delivery-controller", "controller request");
    engine
        .accept_and_claim_input(
            NewStoredInput {
                feedback_answer: None,
                agent_shell_target: None,
                input_id: controller_input_id.clone(),
                session_id: controller_session_id.clone(),
                idempotency_key: None,
                agent_variant: assistant_protocol::AgentVariant::Build,
                origin: InputOrigin::User,
                goal_binding: None,
                cross_session: None,
                channel_source: Some(desktop_channel_source()),
                skill_activation: None,
                mcp_selection: None,
                message: controller_message.clone(),
                new_goal: None,
                resumed_goal: None,
                generated_title: None,
                accepted_at_ms: 10,
            },
            controller_run_id.clone(),
            assistant_protocol::ApprovalMode::Ask,
        )
        .expect("accept controller input");
    engine
        .commit_user_message(UserMessageCommit {
            context_management_mode: agent_model::ContextManagementMode::LocalSummary,
            shell: None,
            operation_id: "commit-delivery-controller".to_owned(),
            input_id: controller_input_id,
            run_id: controller_run_id.clone(),
            session_id: controller_session_id.clone(),
            message: Some(controller_message),
            reasoning_effort: None,
            created_at_ms: 11,
        })
        .expect("start controller run");
    engine
        .set_session_proxy(SessionProxyChange {
            target_session_id: target_session_id.clone(),
            controller_session_id: controller_session_id.clone(),
            enabled: true,
            changed_at_ms: 12,
        })
        .expect("enable proxy");

    let mut delivery_message = raw_user_message("m-delivery-target", "delegated task");
    delivery_message.origin = UserMessageOrigin::Runtime;
    delivery_message.parts.push(UserPart::InternalContext(
        InternalContextPart::new(
            PartId::new("p-delivery-source").expect("part id"),
            "b-delivery-source",
            "controller_delivery",
            "delivered by the controller",
        )
        .expect("internal source"),
    ));
    let binding = CrossSessionInputEnvelope {
        chain_id: None,
        binding: CrossSessionInputBinding::ControllerDelivery {
            controller_session_id: controller_session_id.clone(),
            controller_run_id: controller_run_id.clone(),
            controller_tool_call_id: assistant_protocol::ToolCallId::new("tc-delivery")
                .expect("tool call id"),
        },
        reply_route: assistant_runtime::ReplyRoute::SessionDefault,
    };
    let accepted = engine
        .accept_and_claim_input(
            NewStoredInput {
                feedback_answer: None,
                agent_shell_target: None,
                input_id: InputId::new("i-delivery-target").expect("input id"),
                session_id: target_session_id.clone(),
                idempotency_key: Some(IdempotencyKey::new("delivery-key").expect("key")),
                agent_variant: assistant_protocol::AgentVariant::Build,
                origin: InputOrigin::Runtime,
                goal_binding: None,
                cross_session: Some(binding.clone()),
                channel_source: None,
                skill_activation: None,
                mcp_selection: None,
                message: delivery_message,
                new_goal: None,
                resumed_goal: None,
                generated_title: None,
                accepted_at_ms: 13,
            },
            run_id("r-delivery-target"),
            assistant_protocol::ApprovalMode::Ask,
        )
        .expect("accept delivery");
    assert_eq!(accepted_input(&accepted).cross_session, Some(binding));
    assert!(
        engine
            .load_inputs()
            .expect("load delivery")
            .iter()
            .any(|input| input.input_id == accepted_input(&accepted).input_id
                && input.cross_session == accepted_input(&accepted).cross_session)
    );

    engine
        .accept_and_claim_input(
            NewStoredInput {
                feedback_answer: None,
                agent_shell_target: None,
                input_id: InputId::new("i-user-takeover").expect("input id"),
                session_id: target_session_id.clone(),
                idempotency_key: Some(IdempotencyKey::new("takeover-key").expect("key")),
                agent_variant: assistant_protocol::AgentVariant::Build,
                origin: InputOrigin::User,
                goal_binding: None,
                cross_session: None,
                channel_source: Some(desktop_channel_source()),
                skill_activation: None,
                mcp_selection: None,
                message: raw_user_message("m-user-takeover", "user request"),
                new_goal: None,
                resumed_goal: None,
                generated_title: None,
                accepted_at_ms: 14,
            },
            run_id("r-user-takeover"),
            assistant_protocol::ApprovalMode::Ask,
        )
        .expect("accept takeover");
    let recovered = engine.load_runtime().expect("recover after takeover");
    assert!(
        recovered
            .sessions
            .iter()
            .find(|session| session.session_id == target_session_id)
            .expect("target session")
            .proxy
            .is_none()
    );
    assert!(!recovered.inputs.iter().any(|input| {
        input.cross_session.as_ref().is_some_and(|envelope| {
            matches!(
                envelope.binding,
                CrossSessionInputBinding::ControllerDelivery { .. }
            )
        })
    }));
    assert!(
        !recovered
            .runs
            .iter()
            .any(|run| run.run_id.as_str() == "r-delivery-target")
    );
}

#[test]
fn controller_delivery_can_atomically_start_a_goal_with_its_reply_route() {
    let temporary = TempDir::new().expect("tempdir");
    let mut engine = StorageEngine::open(temporary.path()).expect("open engine");
    let mut controller = new_session("s-goal-delivery-controller", &engine.sessions_directory);
    controller.role = SessionRole::Controller;
    engine
        .create_session(controller)
        .expect("create controller");
    engine
        .create_session(new_session(
            "s-goal-delivery-target",
            &engine.sessions_directory,
        ))
        .expect("create target");
    let controller_session_id = session_id("s-goal-delivery-controller");
    let target_session_id = session_id("s-goal-delivery-target");
    let controller_input_id = InputId::new("i-goal-delivery-controller").expect("input id");
    let controller_run_id = run_id("r-goal-delivery-controller");
    let controller_message = raw_user_message("m-goal-delivery-controller", "delegate task");
    engine
        .accept_and_claim_input(
            NewStoredInput {
                feedback_answer: None,
                agent_shell_target: None,
                input_id: controller_input_id.clone(),
                session_id: controller_session_id.clone(),
                idempotency_key: None,
                agent_variant: assistant_protocol::AgentVariant::Build,
                origin: InputOrigin::User,
                goal_binding: None,
                cross_session: None,
                channel_source: Some(desktop_channel_source()),
                skill_activation: None,
                mcp_selection: None,
                message: controller_message.clone(),
                new_goal: None,
                resumed_goal: None,
                generated_title: None,
                accepted_at_ms: 10,
            },
            controller_run_id.clone(),
            assistant_protocol::ApprovalMode::Ask,
        )
        .expect("accept controller input");
    engine
        .commit_user_message(UserMessageCommit {
            context_management_mode: agent_model::ContextManagementMode::LocalSummary,
            shell: None,
            operation_id: "commit-goal-delivery-controller".to_owned(),
            input_id: controller_input_id,
            run_id: controller_run_id.clone(),
            session_id: controller_session_id.clone(),
            message: Some(controller_message),
            reasoning_effort: None,
            created_at_ms: 11,
        })
        .expect("start controller run");
    engine
        .set_session_proxy(SessionProxyChange {
            target_session_id: target_session_id.clone(),
            controller_session_id: controller_session_id.clone(),
            enabled: true,
            changed_at_ms: 12,
        })
        .expect("enable proxy");

    let objective_text = TextPart {
        id: PartId::new("p-goal-delivery-text").expect("part id"),
        text: "complete delegated long task".to_owned(),
    };
    let objective_part = StoredGoalObjectivePart::Text(objective_text.clone());
    let objective_hash = format!(
        "sha256-v1:{:x}",
        Sha256::digest(
            serde_json::to_vec(&vec![objective_part.clone()]).expect("encode objective")
        )
    );
    let message = UserMessage {
        id: MessageId::new("m-goal-delivery-target").expect("message id"),
        origin: UserMessageOrigin::Runtime,
        transcript_visibility: TranscriptVisibility::Visible,
        parts: vec![
            UserPart::Text(objective_text),
            UserPart::InternalContext(
                InternalContextPart::new(
                    PartId::new("p-goal-delivery-source").expect("part id"),
                    "b-goal-delivery-source",
                    "controller_delivery",
                    "delivered by the controller",
                )
                .expect("delivery source"),
            ),
            UserPart::Injected(TextPart {
                id: PartId::new("p-goal-delivery-context").expect("part id"),
                text: "GOAL_START_INJECTION_V1".to_owned(),
            }),
        ],
    };
    let goal_id = GoalId::new("goal-controller-delivery").expect("goal id");
    let reply_route = assistant_runtime::ReplyRoute::SessionDefault;
    let goal = StoredGoal {
        goal_id: goal_id.clone(),
        session_id: target_session_id.clone(),
        objective: StoredGoalObjective {
            source_message_id: message.id.clone(),
            payload: vec![objective_part],
            payload_hash: objective_hash,
        },
        mcp_server_key: None,
        state: StoredGoalState::Running,
        pause_reason: None,
        generation: 1,
        turn: 1,
        budget: StoredGoalBudget {
            max_runs: 20,
            max_total_tokens: 500_000,
            max_consecutive_failures: 3,
            used_runs: 0,
            used_total_tokens: 0,
            usage_complete: true,
        },
        consecutive_failures: 0,
        created_at_ms: 13,
        updated_at_ms: 13,
        completed_at_ms: None,
    };
    let envelope = CrossSessionInputEnvelope {
        chain_id: None,
        binding: CrossSessionInputBinding::ControllerDelivery {
            controller_session_id,
            controller_run_id,
            controller_tool_call_id: assistant_protocol::ToolCallId::new("tc-goal-delivery")
                .expect("tool call id"),
        },
        reply_route: reply_route.clone(),
    };
    let accepted = engine
        .accept_and_claim_input(
            NewStoredInput {
                feedback_answer: None,
                agent_shell_target: None,
                input_id: InputId::new("i-goal-delivery-target").expect("input id"),
                session_id: target_session_id.clone(),
                idempotency_key: Some(
                    IdempotencyKey::new("goal-delivery-key").expect("idempotency key"),
                ),
                agent_variant: assistant_protocol::AgentVariant::Build,
                origin: InputOrigin::Runtime,
                goal_binding: Some(GoalInputBinding {
                    goal_id: goal_id.clone(),
                    generation: 1,
                    turn: 1,
                    reply_route: Some(reply_route.clone()),
                }),
                cross_session: Some(envelope.clone()),
                channel_source: None,
                skill_activation: None,
                mcp_selection: None,
                message,
                new_goal: Some(goal),
                resumed_goal: None,
                generated_title: None,
                accepted_at_ms: 13,
            },
            run_id("r-goal-delivery-target"),
            assistant_protocol::ApprovalMode::Ask,
        )
        .expect("accept delegated Goal");
    assert_eq!(accepted_input(&accepted).cross_session, Some(envelope));
    assert_eq!(
        accepted_input(&accepted)
            .goal_binding
            .as_ref()
            .expect("Goal binding")
            .reply_route,
        Some(reply_route)
    );
    let stored_inputs = engine.load_inputs().expect("load delegated Goal input");
    let recovered_input = stored_inputs
        .iter()
        .find(|input| input.input_id == accepted_input(&accepted).input_id)
        .expect("recovered delegated Goal input");
    assert_eq!(
        recovered_input.goal_binding,
        accepted_input(&accepted).goal_binding
    );
    assert_eq!(
        recovered_input.cross_session,
        accepted_input(&accepted).cross_session
    );
    let recovered = engine.load_runtime().expect("recover delegated Goal");
    assert!(recovered.goals.iter().any(|goal| goal.goal_id == goal_id));
}

#[test]
fn proxy_report_is_accepted_atomically_with_source_run_settlement() {
    let temporary = TempDir::new().expect("tempdir");
    let mut engine = StorageEngine::open(temporary.path()).expect("open engine");
    let controller_session_id = session_id("s-report-controller");
    let source_session_id = session_id("s-report-source");
    let mut controller = new_session(controller_session_id.as_str(), &engine.sessions_directory);
    controller.role = SessionRole::Controller;
    engine
        .create_session(controller)
        .expect("create controller");
    engine
        .create_session(new_session(
            source_session_id.as_str(),
            &engine.sessions_directory,
        ))
        .expect("create source");
    let source_input_id = InputId::new("i-report-source").expect("input id");
    let source_run_id = run_id("r-report-source");
    let source_message = raw_user_message("m-report-source", "managed work");
    engine
        .accept_and_claim_input(
            NewStoredInput {
                feedback_answer: None,
                agent_shell_target: None,
                input_id: source_input_id.clone(),
                session_id: source_session_id.clone(),
                idempotency_key: None,
                agent_variant: assistant_protocol::AgentVariant::Build,
                origin: InputOrigin::User,
                goal_binding: None,
                cross_session: None,
                channel_source: Some(desktop_channel_source()),
                skill_activation: None,
                mcp_selection: None,
                message: source_message.clone(),
                new_goal: None,
                resumed_goal: None,
                generated_title: None,
                accepted_at_ms: 10,
            },
            source_run_id.clone(),
            assistant_protocol::ApprovalMode::Ask,
        )
        .expect("accept source input");
    engine
        .commit_user_message(UserMessageCommit {
            context_management_mode: agent_model::ContextManagementMode::LocalSummary,
            shell: None,
            operation_id: "commit-report-source".to_owned(),
            input_id: source_input_id,
            run_id: source_run_id.clone(),
            session_id: source_session_id.clone(),
            message: Some(source_message),
            reasoning_effort: None,
            created_at_ms: 11,
        })
        .expect("start source run");
    engine
        .set_session_proxy(SessionProxyChange {
            target_session_id: source_session_id.clone(),
            controller_session_id: controller_session_id.clone(),
            enabled: true,
            changed_at_ms: 12,
        })
        .expect("enable proxy");

    let mut report_message = raw_user_message("m-proxy-report", "source completed");
    report_message.origin = UserMessageOrigin::Runtime;
    report_message.parts.push(UserPart::InternalContext(
        InternalContextPart::new(
            PartId::new("p-proxy-report").expect("part id"),
            "b-proxy-report",
            "proxy_report",
            "stable source report",
        )
        .expect("report source"),
    ));
    let report_input = NewStoredInput {
        feedback_answer: None,
        agent_shell_target: None,
        input_id: InputId::new("i-proxy-report").expect("input id"),
        session_id: controller_session_id.clone(),
        idempotency_key: Some(IdempotencyKey::new("proxy-report-key").expect("key")),
        agent_variant: assistant_protocol::AgentVariant::Build,
        origin: InputOrigin::Runtime,
        goal_binding: None,
        cross_session: Some(CrossSessionInputEnvelope {
            chain_id: None,
            binding: CrossSessionInputBinding::ProxyReport {
                source_session_id: source_session_id.clone(),
                source_run_id: source_run_id.clone(),
                source_goal_id: None,
                source_run_status: RunStatus::Completed,
                has_delivery: false,
            },
            reply_route: assistant_runtime::ReplyRoute::SessionDefault,
        }),
        channel_source: None,
        skill_activation: None,
        mcp_selection: None,
        message: report_message,
        new_goal: None,
        resumed_goal: None,
        generated_title: None,
        accepted_at_ms: 13,
    };
    let result = engine
        .settle_run(StoredRunSettlement {
            operation_id: "settle-report-source".to_owned(),
            run_id: source_run_id.clone(),
            session_id: source_session_id.clone(),
            status: RunStatus::Completed,
            cancel_requested: false,
            error: None,
            queued_user_message: None,
            messages: vec![assistant_message("m-report-result", "done")],
            message_step: Some(1),
            goal_effect: None,
            proxy_report: Some(Box::new(report_input.clone())),
            finished_at_ms: 13,
        })
        .expect("settle source and accept report");
    let accepted_report = result.accepted_proxy_report.expect("accepted report");
    assert_eq!(
        accepted_input(&accepted_report).input_id,
        report_input.input_id
    );
    assert!(accepted_report.run_id().is_none());

    drop(engine);
    let mut reopened = StorageEngine::open(temporary.path()).expect("reopen engine");
    let recovered = reopened.load_runtime().expect("recover runtime");
    assert_eq!(
        recovered
            .run_history
            .iter()
            .find(|(_, run)| run.run_id == source_run_id)
            .expect("source run")
            .1
            .status,
        Some(RunStatus::Completed)
    );
    assert!(recovered.runs.iter().all(|run| run.run_id != source_run_id));
    let recovered_report = recovered
        .inputs
        .iter()
        .find(|input| input.input_id == report_input.input_id)
        .expect("report input");
    assert_eq!(
        recovered_report.state,
        assistant_runtime::StoredInputState::Queued
    );
    assert_eq!(recovered_report.cross_session, report_input.cross_session);
}

#[test]
fn assistant_work_proxy_report_with_delivery_succeeds_when_queue_is_non_empty() {
    let temporary = TempDir::new().expect("tempdir");
    let mut engine = StorageEngine::open(temporary.path()).expect("open engine");
    let assistant_id = assistant_protocol::AssistantId::new("a-delivery-queue").expect("assistant");
    let controller_session_id = session_id("s-delivery-controller");
    let source_session_id = session_id("s-delivery-work");
    engine
        .connection
        .execute(
            "INSERT INTO assistants(assistant_id,name,specialist_agents_json,capabilities_json,created_at_ms,updated_at_ms)
             VALUES (?1,'Alex','[]','{}',1,1)",
            [assistant_id.as_str()],
        )
        .expect("insert assistant");
    let mut controller = new_session(controller_session_id.as_str(), &engine.sessions_directory);
    controller.role = SessionRole::Controller;
    engine
        .create_session(controller)
        .expect("create controller");
    engine
        .create_session(new_session(
            source_session_id.as_str(),
            &engine.sessions_directory,
        ))
        .expect("create work session");
    engine
        .connection
        .execute(
            "UPDATE sessions SET assistant_id=?1 WHERE session_id IN (?2, ?3)",
            params![
                assistant_id.as_str(),
                controller_session_id.as_str(),
                source_session_id.as_str()
            ],
        )
        .expect("bind sessions to assistant");

    let source_input_id = InputId::new("i-work-active").expect("input id");
    let source_run_id = run_id("r-work-active");
    let source_message = raw_user_message("m-work-active", "find reference images");
    engine
        .accept_and_claim_input(
            NewStoredInput {
                feedback_answer: None,
                agent_shell_target: None,
                input_id: source_input_id.clone(),
                session_id: source_session_id.clone(),
                idempotency_key: None,
                agent_variant: assistant_protocol::AgentVariant::Build,
                origin: InputOrigin::User,
                goal_binding: None,
                cross_session: None,
                channel_source: Some(desktop_channel_source()),
                skill_activation: None,
                mcp_selection: None,
                message: source_message.clone(),
                new_goal: None,
                resumed_goal: None,
                generated_title: None,
                accepted_at_ms: 10,
            },
            source_run_id.clone(),
            assistant_protocol::ApprovalMode::Auto,
        )
        .expect("accept active work input");
    engine
        .commit_user_message(UserMessageCommit {
            context_management_mode: agent_model::ContextManagementMode::LocalSummary,
            shell: None,
            operation_id: "commit-work-active".to_owned(),
            input_id: source_input_id,
            run_id: source_run_id.clone(),
            session_id: source_session_id.clone(),
            message: Some(source_message),
            reasoning_effort: None,
            created_at_ms: 11,
        })
        .expect("start work run");

    // 模拟用户在工作会话执行期间发来催促，形成排在当前 Run 之后的 queued Input。
    let queued_input_id = InputId::new("i-work-queued-nudge").expect("queued input id");
    engine
        .accept_input(NewStoredInput {
            feedback_answer: None,
            agent_shell_target: None,
            input_id: queued_input_id.clone(),
            session_id: source_session_id.clone(),
            idempotency_key: None,
            agent_variant: assistant_protocol::AgentVariant::Build,
            origin: InputOrigin::User,
            goal_binding: None,
            cross_session: None,
            channel_source: Some(desktop_channel_source()),
            skill_activation: None,
            mcp_selection: None,
            message: raw_user_message("m-work-queued-nudge", "找到了吗，快点"),
            new_goal: None,
            resumed_goal: None,
            generated_title: None,
            accepted_at_ms: 12,
        })
        .expect("queue follow-up nudge");

    let build_report = |has_delivery: bool| {
        let mut report_message = raw_user_message("m-delivery-report", "Work session delivery");
        report_message.origin = UserMessageOrigin::Runtime;
        report_message.parts.push(UserPart::InternalContext(
            InternalContextPart::new(
                PartId::new("p-delivery-report").expect("part id"),
                "b-delivery-report",
                "proxy_report",
                "stable delivery report",
            )
            .expect("report source"),
        ));
        NewStoredInput {
            feedback_answer: None,
            agent_shell_target: None,
            input_id: InputId::new("i-delivery-report").expect("input id"),
            session_id: controller_session_id.clone(),
            idempotency_key: Some(IdempotencyKey::new("delivery-report-key").expect("key")),
            agent_variant: assistant_protocol::AgentVariant::Build,
            origin: InputOrigin::Runtime,
            goal_binding: None,
            cross_session: Some(CrossSessionInputEnvelope {
                chain_id: None,
                binding: CrossSessionInputBinding::ProxyReport {
                    source_session_id: source_session_id.clone(),
                    source_run_id: source_run_id.clone(),
                    source_goal_id: None,
                    source_run_status: RunStatus::Completed,
                    has_delivery,
                },
                reply_route: assistant_runtime::ReplyRoute::SessionDefault,
            }),
            channel_source: None,
            skill_activation: None,
            mcp_selection: None,
            message: report_message,
            new_goal: None,
            resumed_goal: None,
            generated_title: None,
            accepted_at_ms: 13,
        }
    };

    // 无交付且队列非空、无待答问题时仍应被拒绝，保持原有约束。
    let rejected = engine
        .settle_run(StoredRunSettlement {
            operation_id: "settle-work-notice-rejected".to_owned(),
            run_id: source_run_id.clone(),
            session_id: source_session_id.clone(),
            status: RunStatus::Completed,
            cancel_requested: false,
            error: None,
            queued_user_message: None,
            messages: vec![assistant_message("m-work-done", "done")],
            message_step: Some(1),
            goal_effect: None,
            proxy_report: Some(Box::new(build_report(false))),
            finished_at_ms: 13,
        })
        .expect_err(
            "notice proxy report without delivery must still be rejected when queue is non-empty",
        );
    assert_eq!(rejected.kind(), assistant_runtime::StoreErrorKind::Conflict);

    // 携带 report_to_controller 交付正文时，即使队列中存在后续排队输入也必须成功结算并送达主控。
    let report_input = build_report(true);
    let settled = engine
        .settle_run(StoredRunSettlement {
            operation_id: "settle-work-delivery-accepted".to_owned(),
            run_id: source_run_id,
            session_id: source_session_id.clone(),
            status: RunStatus::Completed,
            cancel_requested: false,
            error: None,
            queued_user_message: None,
            messages: vec![assistant_message("m-work-done", "done")],
            message_step: Some(1),
            goal_effect: None,
            proxy_report: Some(Box::new(report_input.clone())),
            finished_at_ms: 13,
        })
        .expect("proxy report carrying delivery must succeed even with queued inputs");
    let accepted_report = settled
        .accepted_proxy_report
        .expect("accepted delivery report");
    assert_eq!(
        accepted_input(&accepted_report).input_id,
        report_input.input_id
    );
    let remaining_queued = engine
        .load_inputs()
        .expect("load inputs")
        .into_iter()
        .any(|input| {
            input.session_id == source_session_id
                && input.input_id == queued_input_id
                && input.state == assistant_runtime::StoredInputState::Queued
        });
    assert!(
        remaining_queued,
        "queued follow-up input should remain intact"
    );
}

#[tokio::test]
async fn skill_name_state_is_durable_and_uses_one_validated_name_key() {
    let temporary = TempDir::new().expect("temporary runtime home");
    let store = LocalRuntimeStore::open(temporary.path(), 4)
        .await
        .expect("open store");
    assert!(
        store
            .list_skill_name_states()
            .await
            .expect("initial states")
            .is_empty()
    );
    let disabled = SkillNameStateChange {
        name: SkillName::parse("review-pr").expect("name"),
        enabled: false,
        updated_at_ms: 10,
    };
    assert_eq!(
        store
            .set_skill_enabled(disabled)
            .await
            .expect("disable skill"),
        SkillNameState {
            name: SkillName::parse("review-pr").expect("name"),
            enabled: false,
            updated_at_ms: 10,
        }
    );
    store.shutdown().await.expect("close store");

    let reopened = LocalRuntimeStore::open(temporary.path(), 4)
        .await
        .expect("reopen store");
    assert_eq!(
        reopened
            .list_skill_name_states()
            .await
            .expect("recovered state"),
        vec![SkillNameState {
            name: SkillName::parse("review-pr").expect("name"),
            enabled: false,
            updated_at_ms: 10,
        }]
    );
    reopened.shutdown().await.expect("close reopened store");
}

#[test]
fn session_persists_only_frozen_prompt_not_skill_catalog() {
    let temporary = TempDir::new().expect("tempdir");
    let mut engine = StorageEngine::open(temporary.path()).expect("open engine");
    let shared_skill = temporary.path().join("workspace/.agents/skills/review");
    fs::create_dir_all(&shared_skill).expect("shared skill directory");
    fs::write(shared_skill.join("SKILL.md"), b"shared definition").expect("shared definition");
    let shared_resource = shared_skill.join("references/guide.md");
    fs::create_dir_all(shared_resource.parent().expect("resource parent"))
        .expect("shared resource directory");
    fs::write(&shared_resource, b"shared resource v1").expect("shared resource");
    let source_id = session_id("s-skill-source");
    let discovery = SkillDiscovery {
        status: SkillDiscoveryStatus::Available,
        candidates: Vec::new(),
        winners: vec![SkillCandidate {
            name: SkillName::parse("review").expect("name"),
            description: "Review changes".to_owned(),
            source: SkillSource::WorkspaceAgents,
            plugin_name: None,
            plugin_sha256: None,
            workspace_root_order: Some(0),
            source_path: shared_skill.to_string_lossy().into_owned(),
            definition_digest: format!("sha256-v1:{}", "1".repeat(64)),
            body: "Review carefully.".to_owned(),
            metadata: SkillMetadata::default(),
            model_invocable: true,
            user_invocable: true,
        }],
        diagnostics: Vec::new(),
    };
    let source_catalog = SkillCatalog::from_discovery(discovery).expect("source catalog");
    let mut source = new_session(source_id.as_str(), &engine.sessions_directory);
    source.system_prompt = source_catalog.augment_system_prompt(source.system_prompt);

    let stored = engine.create_session(source).expect("create skill session");
    let retired: String = engine
        .connection
        .query_row(
            "SELECT skill_catalog_json FROM sessions WHERE session_id = ?1",
            [source_id.as_str()],
            |row| row.get(0),
        )
        .expect("retired catalog column");
    assert_eq!(retired, "{}");
    assert!(
        !engine
            .sessions_directory
            .join(source_id.as_str())
            .join("private/skills")
            .exists()
    );
    fs::write(&shared_resource, b"shared resource v2").expect("update shared resource");

    let target_id = session_id("s-skill-fork");
    let mut target = new_session(target_id.as_str(), &engine.sessions_directory);

    target.system_prompt = stored.system_prompt.clone();
    let forked = engine
        .fork_session(SessionFork {
            source_session_id: source_id,
            source_generation: 1,
            session: target,
            conversation: ConversationSnapshot::new(Vec::new()),
            attachments: Vec::new(),
            tool_images: Vec::new(),
            skill_activations: Vec::new(),
            mcp_selections: Vec::new(),
            session_commands: Vec::new(),
            work_plan: None,
            goal: None,
        })
        .expect("fork skill session");
    assert_eq!(forked.session.system_prompt, stored.system_prompt);
    assert!(
        !engine
            .sessions_directory
            .join(target_id.as_str())
            .join("private/skills")
            .exists()
    );
    assert_eq!(
        fs::read(&shared_resource).expect("read current shared resource"),
        b"shared resource v2"
    );
    drop(engine);
    let mut reopened = StorageEngine::open(temporary.path()).expect("reopen engine");
    let recovered = reopened.load_runtime().expect("recover runtime");
    assert_eq!(recovered.sessions.len(), 2);
    assert!(
        recovered
            .sessions
            .iter()
            .all(|session| session.system_prompt == stored.system_prompt)
    );
    assert!(shared_skill.join("SKILL.md").exists());
}

#[test]
fn user_skill_activation_is_atomic_recoverable_and_forked_as_ledger_fact() {
    let temporary = TempDir::new().expect("tempdir");
    let mut engine = StorageEngine::open(temporary.path()).expect("open engine");
    let source_id = session_id("s-skill-activation-source");
    let catalog = SkillCatalog::from_discovery(SkillDiscovery {
        status: SkillDiscoveryStatus::Available,
        candidates: Vec::new(),
        winners: vec![SkillCandidate {
            name: SkillName::parse("review").expect("name"),
            description: "Review changes".to_owned(),
            source: SkillSource::WorkspaceAgents,
            plugin_name: None,
            plugin_sha256: None,
            workspace_root_order: Some(0),
            source_path: "/fixture/review".to_owned(),
            definition_digest: format!("sha256-v1:{}", "2".repeat(64)),
            body: "Review carefully.".to_owned(),
            metadata: SkillMetadata::default(),
            model_invocable: true,
            user_invocable: true,
        }],
        diagnostics: Vec::new(),
    })
    .expect("catalog");
    let session = new_session(source_id.as_str(), &engine.sessions_directory);

    engine.create_session(session).expect("create source");

    let input_id = InputId::new("input-skill-activation").expect("input id");
    let run_id = run_id("run-skill-activation");
    let mut message = raw_user_message("user-skill-activation", "review this");
    message.parts.push(UserPart::InternalContext(
        InternalContextPart::new(
            PartId::new("part-skill-activation").expect("part id"),
            "boundary-skill-activation".to_owned(),
            "skill_activation".to_owned(),
            "SKILL_ACTIVATION_V1\nReview carefully.".to_owned(),
        )
        .expect("internal context"),
    ));
    let activation = StoredSkillActivation {
        activation_id: "activation-source".to_owned(),
        session_id: source_id.clone(),
        owner: SkillActivationOwner::Session(source_id.clone()),
        run_id: Some(run_id.clone()),
        input_id: Some(input_id.clone()),
        message_id: message.id.clone(),
        name: SkillName::parse("review").expect("name"),
        catalog_revision: catalog.revision.clone(),
        definition_digest: catalog.definitions[0].definition_digest.clone(),
        trigger: SkillActivationTrigger::User,
        created_at_ms: 10,
    };
    engine
        .accept_and_claim_input(
            NewStoredInput {
                feedback_answer: None,
                agent_shell_target: None,
                input_id: input_id.clone(),
                session_id: source_id.clone(),
                idempotency_key: None,
                agent_variant: assistant_protocol::AgentVariant::Build,
                origin: InputOrigin::User,
                goal_binding: None,
                cross_session: None,
                channel_source: Some(desktop_channel_source()),
                skill_activation: Some(activation.clone()),
                mcp_selection: None,
                message: message.clone(),
                new_goal: None,
                resumed_goal: None,
                generated_title: None,
                accepted_at_ms: 10,
            },
            run_id.clone(),
            assistant_protocol::ApprovalMode::Ask,
        )
        .expect("accept skill input");
    engine
        .commit_user_message(UserMessageCommit {
            context_management_mode: agent_model::ContextManagementMode::LocalSummary,
            shell: None,
            operation_id: "commit-skill-activation".to_owned(),
            input_id,
            run_id: run_id.clone(),
            session_id: source_id.clone(),
            message: Some(message),
            reasoning_effort: None,
            created_at_ms: 11,
        })
        .expect("commit user message");
    engine
        .settle_run(StoredRunSettlement {
            message_step: None,
            operation_id: "settle-skill-activation".to_owned(),
            run_id,
            session_id: source_id.clone(),
            status: RunStatus::Completed,
            cancel_requested: false,
            error: None,
            queued_user_message: None,
            messages: vec![assistant_message("assistant-skill-activation", "done")],
            goal_effect: None,
            proxy_report: None,
            finished_at_ms: 12,
        })
        .expect("settle skill run");
    assert_eq!(
        engine
            .load_conversation_history(assistant_protocol::ConversationOwner::MainSession {
                session_id: source_id.clone(),
            })
            .unwrap()
            .facts
            .skill_activations,
        vec![activation.clone()]
    );

    let target_id = session_id("s-skill-activation-fork");
    let target = new_session(target_id.as_str(), &engine.sessions_directory);

    let conversation = engine.load_conversation(&source_id).expect("conversation");
    let fork_activation = StoredSkillActivation {
        activation_id: "activation-fork".to_owned(),
        session_id: target_id.clone(),
        owner: SkillActivationOwner::Session(target_id.clone()),
        run_id: None,
        input_id: None,
        ..activation
    };
    let forked = engine
        .fork_session(SessionFork {
            source_session_id: source_id,
            source_generation: 1,
            session: target,
            conversation,
            attachments: Vec::new(),
            tool_images: Vec::new(),
            skill_activations: vec![fork_activation.clone()],
            mcp_selections: Vec::new(),
            session_commands: Vec::new(),
            work_plan: None,
            goal: None,
        })
        .expect("fork with activation");
    assert_eq!(forked.skill_activations, vec![fork_activation.clone()]);
    drop(engine);
    let mut reopened = StorageEngine::open(temporary.path()).expect("reopen engine");
    let recovered = reopened.load_runtime().expect("recover runtime");
    assert!(recovered.skill_activations.contains(&fork_activation));
    assert_eq!(recovered.skill_activations.len(), 2);
}

#[test]
fn skill_name_state_transaction_rolls_back_on_sqlite_failure() {
    let temporary = TempDir::new().expect("temporary runtime home");
    let mut engine = StorageEngine::open(temporary.path()).expect("open engine");
    engine
        .set_skill_enabled(SkillNameStateChange {
            name: SkillName::parse("review-pr").expect("name"),
            enabled: false,
            updated_at_ms: 10,
        })
        .expect("initial state");
    engine
        .connection
        .execute_batch(
            "CREATE TRIGGER fail_skill_name_update
             BEFORE UPDATE ON skill_name_states
             BEGIN
                 SELECT RAISE(ABORT, 'fixture failure');
             END;",
        )
        .expect("failure trigger");
    let error = engine
        .set_skill_enabled(SkillNameStateChange {
            name: SkillName::parse("review-pr").expect("name"),
            enabled: true,
            updated_at_ms: 20,
        })
        .expect_err("update must fail");
    assert_eq!(error.kind(), StoreErrorKind::Conflict);
    assert_eq!(
        engine
            .list_skill_name_states()
            .expect("state after rollback"),
        vec![SkillNameState {
            name: SkillName::parse("review-pr").expect("name"),
            enabled: false,
            updated_at_ms: 10,
        }]
    );
}

fn user_message(value: &str, text: &str) -> ConversationMessage {
    ConversationMessage::User(UserMessage {
        origin: Default::default(),
        transcript_visibility: Default::default(),
        id: MessageId::new(value).expect("message id"),
        parts: vec![UserPart::Text(TextPart {
            id: PartId::new(format!("part-{value}")).expect("part id"),
            text: text.to_owned(),
        })],
    })
}

fn assistant_message(value: &str, text: &str) -> ConversationMessage {
    ConversationMessage::Assistant(AssistantMessage {
        purpose: agent_types::AssistantMessagePurpose::ModelResponse,
        id: MessageId::new(value).expect("message id"),
        model: ModelIdentity::new(
            ProviderId::new("fixture").expect("provider id"),
            "fixture-model",
        ),
        parts: vec![
            AssistantPart::Reasoning(ReasoningPart {
                source: agent_types::ReasoningSource::Summary,
                id: PartId::new(format!("reasoning-{value}")).expect("part id"),
                text: "private reasoning".to_owned(),
            }),
            AssistantPart::Text(TextPart {
                id: PartId::new(format!("text-{value}")).expect("part id"),
                text: text.to_owned(),
            }),
        ],
        finish_reason: FinishReason::Stop,
        usage: None,
    })
}

fn context_summary(value: &str, text: &str) -> ConversationMessage {
    ConversationMessage::ContextSummary(ContextSummaryMessage {
        retained_user_message_id: None,
        id: MessageId::new(value).expect("message id"),
        text: text.to_owned(),
        model: None,
        usage: None,
        compacted_usage: None,
        usage_adjustment: None,
        programmatic_context: None,
    })
}

fn assistant_message_with_usage(
    value: &str,
    input_tokens: u64,
    cached_input_tokens: Option<u64>,
) -> ConversationMessage {
    let mut message = assistant_message(value, value);
    let ConversationMessage::Assistant(message) = &mut message else {
        unreachable!("assistant fixture")
    };
    message.usage = Some(TokenUsage {
        input_tokens,
        output_tokens: 10,
        total_tokens: input_tokens + 10,
        cached_input_tokens,
        reasoning_tokens: Some(4),
    });
    ConversationMessage::Assistant(message.clone())
}

#[test]
fn committed_model_requests_update_durable_usage_and_fork_starts_from_zero() {
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    let source = session_id("s-usage-source");
    let sessions_directory = engine.sessions_directory.clone();
    seed_session_and_run(&mut engine, source.as_str(), "r-usage");
    engine
        .append_messages(AppendRequest {
            message_step: None,
            operation_id: "usage-one".to_owned(),
            session_id: source.clone(),
            run_id: run_id("r-usage"),
            messages: vec![assistant_message_with_usage("usage-a", 100, Some(60))],
            created_at_ms: 2_000,
        })
        .expect("append first usage");
    engine
        .append_messages(AppendRequest {
            message_step: None,
            operation_id: "usage-two".to_owned(),
            session_id: source.clone(),
            run_id: run_id("r-usage"),
            messages: vec![assistant_message_with_usage("usage-b", 300, Some(240))],
            created_at_ms: 3_000,
        })
        .expect("append second usage");

    let usage = engine.get_session_usage(&source).expect("source usage");
    assert_eq!(usage.request_count, 2);
    assert_eq!(usage.input_tokens, 400);
    assert_eq!(usage.cached_input_tokens, 300);
    assert_eq!(usage.cached_request_count, 2);
    assert_eq!(usage.latest.expect("latest usage").input_tokens, 300);
    assert_eq!(
        engine
            .connection
            .query_row("SELECT COUNT(*) FROM model_request_records", [], |row| {
                row.get::<_, i64>(0)
            })
            .expect("request facts"),
        2
    );

    let forked_id = session_id("s-usage-fork");
    let source_conversation = engine
        .load_conversation(&source)
        .expect("source conversation");
    engine
        .fork_session(SessionFork {
            source_session_id: source,
            source_generation: 1,
            session: new_session(forked_id.as_str(), &sessions_directory),
            conversation: source_conversation,
            attachments: Vec::new(),
            tool_images: Vec::new(),
            skill_activations: Vec::new(),
            mcp_selections: Vec::new(),
            session_commands: Vec::new(),
            work_plan: None,
            goal: None,
        })
        .expect("fork session");
    assert_eq!(
        engine.get_session_usage(&forked_id).expect("fork usage"),
        assistant_runtime::StoredSessionUsage::default()
    );
}

#[test]
fn pending_legacy_usage_is_backfilled_once_from_the_authoritative_conversation() {
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    let session = session_id("s-usage-backfill");
    seed_session_and_run(&mut engine, session.as_str(), "r-usage-backfill");
    engine
        .append_messages(AppendRequest {
            message_step: None,
            operation_id: "usage-backfill-append".to_owned(),
            session_id: session.clone(),
            run_id: run_id("r-usage-backfill"),
            messages: vec![assistant_message_with_usage(
                "usage-backfill-message",
                200,
                Some(150),
            )],
            created_at_ms: 2_000,
        })
        .expect("append usage");
    engine
        .connection
        .execute("DELETE FROM model_request_records", [])
        .expect("simulate pre-ledger database");
    engine
        .connection
        .execute(
            "UPDATE session_usage SET request_count = 0, input_tokens_sum = 0,
                output_tokens_sum = 0, total_tokens_sum = 0, cached_input_tokens_sum = 0,
                cached_request_count = 0, reasoning_tokens_sum = 0,
                reasoning_request_count = 0, latest_input_tokens = NULL,
                latest_output_tokens = NULL, latest_total_tokens = NULL,
                latest_cached_input_tokens = NULL, latest_reasoning_tokens = NULL,
                backfilled = 0",
            [],
        )
        .expect("mark legacy usage pending");
    drop(engine);

    let mut reopened = open_engine(&root);
    reopened.load_runtime().expect("backfill legacy usage");
    let first = reopened
        .get_session_usage(&session)
        .expect("backfilled usage");
    assert_eq!(first.request_count, 1);
    assert_eq!(first.input_tokens, 200);
    assert_eq!(first.cached_input_tokens, 150);
    drop(reopened);

    let mut reopened = open_engine(&root);
    reopened.load_runtime().expect("second recovery");
    assert_eq!(
        reopened.get_session_usage(&session).expect("stable usage"),
        first
    );
}

fn tool_exchange() -> Vec<ConversationMessage> {
    tool_exchange_with_ids("assistant-tool", "call-1", "tool-result")
}

fn tool_exchange_with_ids(
    assistant_id: &str,
    call_id: &str,
    tool_message_id: &str,
) -> Vec<ConversationMessage> {
    let call_id = ToolCallId::new(call_id).expect("tool call id");
    vec![
        ConversationMessage::Assistant(AssistantMessage {
            purpose: agent_types::AssistantMessagePurpose::ModelResponse,
            id: MessageId::new(assistant_id).expect("message id"),
            model: ModelIdentity::new(
                ProviderId::new("fixture").expect("provider id"),
                "fixture-model",
            ),
            parts: vec![
                AssistantPart::ProviderState(
                    OpaqueProviderState::new(
                        ProviderId::new("fixture").expect("provider id"),
                        ProtocolId::new("complete").expect("protocol id"),
                        "continuation",
                        "application/json",
                        1,
                        br#"{"cursor":"opaque"}"#.to_vec(),
                    )
                    .expect("provider state"),
                ),
                AssistantPart::ToolCall(ToolCall {
                    id: call_id.clone(),
                    name: ToolName::new("echo_text").expect("tool name"),
                    arguments: serde_json::json!({"text": "hello"}),
                }),
            ],
            finish_reason: FinishReason::ToolCalls,
            usage: None,
        }),
        ConversationMessage::Tool(ToolMessage {
            id: MessageId::new(tool_message_id).expect("message id"),
            result: ToolResult {
                call_id,
                status: ToolResultStatus::Success,
                content: ToolResultContent::text("hello".to_owned()),
                metadata: None,
            },
        }),
    ]
}

fn tool_image_exchange(reference: ToolImageReference) -> ConversationSnapshot {
    let call_id = ToolCallId::new("call-image").expect("tool call id");
    ConversationSnapshot::new(vec![
        user_message("user-image", "inspect the image"),
        ConversationMessage::Assistant(AssistantMessage {
            purpose: agent_types::AssistantMessagePurpose::ModelResponse,
            id: MessageId::new("assistant-image").expect("message id"),
            model: ModelIdentity::new(
                ProviderId::new("fixture").expect("provider id"),
                "fixture-model",
            ),
            parts: vec![AssistantPart::ToolCall(ToolCall {
                id: call_id.clone(),
                name: ToolName::new("read_image").expect("tool name"),
                arguments: serde_json::json!({"path": "/outside/source.png"}),
            })],
            finish_reason: FinishReason::ToolCalls,
            usage: None,
        }),
        ConversationMessage::Tool(ToolMessage {
            id: MessageId::new("tool-image").expect("message id"),
            result: ToolResult {
                call_id,
                status: ToolResultStatus::Success,
                content: ToolResultContent::parts(vec![ToolResultPart::image(reference)])
                    .expect("image content"),
                metadata: None,
            },
        }),
    ])
}

fn png_bytes(root: &Path, name: &str, color: [u8; 3]) -> Vec<u8> {
    let path = root.join(name);
    image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(8, 8, image::Rgb(color)))
        .save(&path)
        .expect("save png");
    fs::read(path).expect("read png")
}

#[test]
fn fork_copies_tool_images_without_cross_session_links() {
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    let source_id = session_id("s-tool-image-source");
    let forked_id = session_id("s-tool-image-fork");
    let sessions_directory = engine.sessions_directory.clone();
    engine
        .create_session(new_session(source_id.as_str(), &sessions_directory))
        .expect("create source session");
    let source_directory = engine
        .session_directory(&source_id)
        .expect("source session")
        .join("tool-images");
    let reference = crate::image::store_tool_image_bytes(
        &source_directory,
        &png_bytes(root.path(), "fork-source.png", [1, 2, 3]),
    )
    .expect("store source image");
    let conversation = tool_image_exchange(reference.clone());

    engine
        .fork_session(SessionFork {
            source_session_id: source_id.clone(),
            source_generation: 1,
            session: new_session(forked_id.as_str(), &sessions_directory),
            conversation,
            attachments: Vec::new(),
            tool_images: vec![reference.clone()],
            skill_activations: Vec::new(),
            mcp_selections: Vec::new(),
            session_commands: Vec::new(),
            work_plan: None,
            goal: None,
        })
        .expect("fork session with image");

    let source = source_directory.join(reference.relative_path());
    let forked = engine
        .session_directory(&forked_id)
        .expect("forked session")
        .join("tool-images")
        .join(reference.relative_path());
    assert_eq!(
        fs::read(&source).expect("source bytes"),
        fs::read(&forked).expect("fork bytes")
    );
    #[cfg(unix)]
    assert_ne!(
        fs::metadata(&source).expect("source metadata").ino(),
        fs::metadata(&forked).expect("fork metadata").ino()
    );

    let impact = engine
        .inspect_session_deletion(&source_id)
        .expect("source deletion impact");
    engine
        .delete_session(SessionDeletion {
            session_id: source_id,
            operation_id: "delete-tool-image-source".to_owned(),
            expected_impact: impact,
        })
        .expect("delete source session");
    assert!(!source.exists());
    assert_eq!(
        fs::read(&forked).expect("fork image after source deletion"),
        png_bytes(root.path(), "fork-expected.png", [1, 2, 3])
    );
}

#[test]
fn failed_tool_image_fork_rolls_back_target_session_directory() {
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    let source_id = session_id("s-tool-image-broken-source");
    let forked_id = session_id("s-tool-image-broken-fork");
    let sessions_directory = engine.sessions_directory.clone();
    engine
        .create_session(new_session(source_id.as_str(), &sessions_directory))
        .expect("create source session");
    let source_directory = engine
        .session_directory(&source_id)
        .expect("source session")
        .join("tool-images");
    let reference = crate::image::store_tool_image_bytes(
        &source_directory,
        &png_bytes(root.path(), "broken-fork-source.png", [4, 5, 6]),
    )
    .expect("store source image");
    let source = source_directory.join(reference.relative_path());
    #[cfg(unix)]
    fs::set_permissions(&source, fs::Permissions::from_mode(0o600)).expect("make source writable");
    #[cfg(windows)]
    {
        let mut permissions = fs::metadata(&source)
            .expect("source metadata")
            .permissions();
        // 仅清除 Windows 测试文件的只读属性，不改变 Unix 权限。
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        fs::set_permissions(&source, permissions).expect("make source writable");
    }
    fs::write(&source, b"corrupt").expect("corrupt source image");

    let result = engine.fork_session(SessionFork {
        source_session_id: source_id,
        source_generation: 1,
        session: new_session(forked_id.as_str(), &sessions_directory),
        conversation: tool_image_exchange(reference.clone()),
        attachments: Vec::new(),
        tool_images: vec![reference],
        skill_activations: Vec::new(),
        mcp_selections: Vec::new(),
        session_commands: Vec::new(),
        work_plan: None,
        goal: None,
    });

    assert!(result.is_err());
    assert!(!engine.sessions_directory.join(forked_id.as_str()).exists());
    assert!(engine.inspect_session_deletion(&forked_id).is_err());
}

#[test]
fn startup_tool_image_scan_removes_parts_and_orphans_but_preserves_references() {
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    let session_id = session_id("s-tool-image-recovery");
    let sessions_directory = engine.sessions_directory.clone();
    engine
        .create_session(new_session(session_id.as_str(), &sessions_directory))
        .expect("create session");
    let session_directory = engine.session_directory(&session_id).expect("session");
    let image_directory = session_directory.join("tool-images");
    let retained = crate::image::store_tool_image_bytes(
        &image_directory,
        &png_bytes(root.path(), "retained.png", [10, 20, 30]),
    )
    .expect("retained image");
    let orphan = crate::image::store_tool_image_bytes(
        &image_directory,
        &png_bytes(root.path(), "orphan.png", [40, 50, 60]),
    )
    .expect("orphan image");
    fs::write(image_directory.join(".crash.part"), b"partial").expect("part file");
    let conversation = tool_image_exchange(retained.clone());
    let payload =
        conversation::encode_history_append("fixture", &conversation.messages, Default::default())
            .expect("conversation");
    OpenOptions::new()
        .append(true)
        .open(body_path(&session_directory, 1))
        .unwrap()
        .write_all(&payload)
        .expect("write conversation");

    assert!(
        engine
            .recover_tool_images()
            .expect("recover images")
            .is_empty()
    );
    assert!(image_directory.join(retained.relative_path()).is_file());
    assert!(!image_directory.join(orphan.relative_path()).exists());
    assert!(!image_directory.join(".crash.part").exists());
}

#[test]
fn startup_tool_image_scan_is_conservative_when_conversation_is_unreadable() {
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    let session_id = session_id("s-tool-image-conservative");
    let sessions_directory = engine.sessions_directory.clone();
    engine
        .create_session(new_session(session_id.as_str(), &sessions_directory))
        .expect("create session");
    let session_directory = engine.session_directory(&session_id).expect("session");
    let image_directory = session_directory.join("tool-images");
    let stable = crate::image::store_tool_image_bytes(
        &image_directory,
        &png_bytes(root.path(), "stable.png", [70, 80, 90]),
    )
    .expect("stable image");
    fs::write(body_path(&session_directory, 1), b"not-jsonl").expect("break conversation");

    let diagnostics = engine.recover_tool_images().expect("recover images");
    assert!(diagnostics.contains(session_id.as_str()));
    assert!(image_directory.join(stable.relative_path()).is_file());
}

#[test]
fn copied_runtime_home_rebases_session_resources_and_preserves_tool_images() {
    let source_root = TempDir::new().expect("source Runtime Home");
    let mut source = open_engine(&source_root);
    let session_id = session_id("s-tool-image-migrated");
    let sessions_directory = source.sessions_directory.clone();
    let stored = source
        .create_session(new_session(session_id.as_str(), &sessions_directory))
        .expect("create source session");
    let source_image_directory = Path::new(&stored.environment.session_tool_image_directory);
    let reference = crate::image::store_tool_image_bytes(
        source_image_directory,
        &png_bytes(source_root.path(), "migrated.png", [12, 34, 56]),
    )
    .expect("store source tool image");
    let conversation = tool_image_exchange(reference.clone());
    OpenOptions::new()
        .append(true)
        .open(body_path(
            &source
                .session_directory(&session_id)
                .expect("source session directory"),
            1,
        ))
        .unwrap()
        .write_all(
            &conversation::encode_history_append(
                "fixture",
                &conversation.messages,
                Default::default(),
            )
            .expect("encode conversation"),
        )
        .expect("write source conversation");
    source
        .connection
        .execute(
            "UPDATE sessions SET message_count = ?1 WHERE session_id = ?2",
            params![
                i64::try_from(conversation.messages.len()).expect("message count"),
                session_id.as_str()
            ],
        )
        .expect("update source message count");
    drop(source);

    let target_root = TempDir::new().expect("target Runtime Home");
    let target_data = target_root.path().join(DATA_DIRECTORY);
    fs::create_dir_all(&target_data).expect("create target data directory");
    fs::copy(
        source_root.path().join(DATA_DIRECTORY).join(DATABASE_FILE),
        target_data.join(DATABASE_FILE),
    )
    .expect("copy Runtime database");
    copy_directory(
        &source_root
            .path()
            .join(DATA_DIRECTORY)
            .join(SESSIONS_DIRECTORY),
        &target_data.join(SESSIONS_DIRECTORY),
    );
    fs::remove_dir_all(source_root.path()).expect("remove old Runtime Home");

    let mut migrated = open_engine(&target_root);
    let recovered = migrated.load_runtime().expect("load migrated Runtime");
    let session = recovered
        .sessions
        .iter()
        .find(|session| session.session_id == session_id)
        .expect("migrated session");
    let target_session = target_data
        .join(SESSIONS_DIRECTORY)
        .join(session_id.as_str());
    assert_eq!(
        session.environment.session_private_directory,
        target_session.join("private").to_string_lossy()
    );
    assert_eq!(
        session.environment.session_attachment_directory,
        target_session.join("attachments").to_string_lossy()
    );
    assert_eq!(
        session.environment.session_tool_image_directory,
        target_session.join("tool-images").to_string_lossy()
    );
    assert_eq!(
        migrated
            .load_conversation(&session_id)
            .expect("migrated conversation"),
        conversation
    );
    assert_eq!(
        fs::read(
            target_session
                .join("tool-images")
                .join(reference.relative_path())
        )
        .expect("migrated tool image"),
        png_bytes(target_root.path(), "expected-migrated.png", [12, 34, 56])
    );
    let permission = PermissionDocument::parse(
        &fs::read(target_session.join("private/permissions.json"))
            .expect("migrated permission document"),
    )
    .expect("valid migrated permission document");
    assert!(permission.rules.iter().all(|rule| {
        !matches!(
            &rule.matcher,
            assistant_runtime::PermissionMatcher::File(matcher)
                if matcher.path.contains(source_root.path().to_string_lossy().as_ref())
        )
    }));
    assert_default_session_permissions(session);
    drop(migrated);

    let mut reopened = open_engine(&target_root);
    assert_eq!(
        reopened
            .load_runtime()
            .expect("repeat migrated Runtime recovery")
            .sessions
            .len(),
        1
    );
}

#[test]
fn copied_runtime_home_rebases_workspace_private_resources_only() {
    let source_root = TempDir::new().expect("source Runtime Home");
    let user_workspace = TempDir::new().expect("external user workspace");
    let mut source = open_engine(&source_root);
    let workspace_id = workspace_id("w-runtime-migrated");
    let workspace = source
        .register_workspace(NewWorkspaceRegistration {
            workspace_id: workspace_id.clone(),
            label: "runtime-migrated".to_owned(),
            requested_primary_directory: Some(user_workspace.path().to_string_lossy().into_owned()),
            requested_additional_directories: Vec::new(),
            changed_at_ms: 1_000,
            created_by: None,
        })
        .expect("register source workspace");
    let expected_user_workspace = workspace.effective_working_directory().to_owned();
    let session_id = session_id("s-workspace-migrated");
    let mut session = new_session(session_id.as_str(), &source.sessions_directory);
    session.environment.workspace_id = Some(workspace_id.clone());
    session.environment.working_directory = workspace.effective_working_directory().to_owned();
    session.environment.workspace_private_directory = Some(workspace.agent_directory);
    source
        .create_session(session)
        .expect("create workspace-bound session");
    source
        .update_workspace(WorkspaceUpdate {
            workspace_id: workspace_id.clone(),
            label: "runtime-migrated-now-private".to_owned(),
            requested_primary_directory: None,
            requested_additional_directories: Vec::new(),
            changed_at_ms: 1_050,
        })
        .expect("external session keeps its frozen cwd after workspace changes to private");

    let private_workspace_id =
        WorkspaceId::new("w-runtime-private-migrated").expect("private workspace id");
    let private_workspace = source
        .register_workspace(NewWorkspaceRegistration {
            workspace_id: private_workspace_id.clone(),
            label: "runtime-private-migrated".to_owned(),
            requested_primary_directory: None,
            requested_additional_directories: Vec::new(),
            changed_at_ms: 1_100,
            created_by: None,
        })
        .expect("register source private workspace");
    let old_private_agent_directory = private_workspace.agent_directory.clone();
    let private_session_id =
        SessionId::new("s-workspace-private-migrated").expect("private session id");
    let mut private_session = new_session(private_session_id.as_str(), &source.sessions_directory);
    private_session.environment.workspace_id = Some(private_workspace_id.clone());
    private_session.environment.working_directory = private_workspace.agent_directory.clone();
    private_session.environment.workspace_private_directory =
        Some(private_workspace.agent_directory);
    source
        .create_session(private_session)
        .expect("create private workspace-bound session");
    fs::write(
        Path::new(&old_private_agent_directory).join("private-workspace-marker.txt"),
        "private data survives Runtime Home move",
    )
    .expect("write private workspace marker");
    source
        .update_workspace(WorkspaceUpdate {
            workspace_id: private_workspace_id.clone(),
            label: "runtime-private-now-external".to_owned(),
            requested_primary_directory: Some(expected_user_workspace.clone()),
            requested_additional_directories: Vec::new(),
            changed_at_ms: 1_150,
        })
        .expect("private session keeps its frozen cwd after workspace changes to external");
    drop(source);

    let target_root = TempDir::new().expect("target Runtime Home");
    copy_runtime_database_and_sessions(source_root.path(), target_root.path());
    fs::remove_dir_all(source_root.path()).expect("remove old Runtime Home");

    let mut migrated = open_engine(&target_root);
    let recovered = migrated.load_runtime().expect("load migrated Runtime");
    let migrated_workspace = recovered
        .workspaces
        .iter()
        .find(|workspace| workspace.workspace_id == workspace_id)
        .expect("migrated workspace");
    let expected_agent = target_root
        .path()
        .join("data")
        .join("workspaces")
        .join(workspace_id.as_str())
        .join("agent");
    assert_eq!(
        migrated_workspace.agent_directory,
        expected_agent.to_string_lossy()
    );
    assert_eq!(migrated_workspace.user_directory, None);
    assert!(
        !expected_agent.join("permissions.json").exists(),
        "moving Runtime Home does not materialize implicit Workspace defaults"
    );

    let migrated_session = recovered
        .sessions
        .iter()
        .find(|session| session.session_id == session_id)
        .expect("migrated workspace session");
    assert_eq!(
        migrated_session.environment.working_directory,
        expected_user_workspace
    );
    assert_eq!(
        migrated_session
            .environment
            .workspace_private_directory
            .as_deref(),
        expected_agent.to_str()
    );
    assert!(
        migrated_session
            .environment
            .session_private_directory
            .starts_with(target_root.path().to_string_lossy().as_ref())
    );

    let migrated_private_workspace = recovered
        .workspaces
        .iter()
        .find(|workspace| workspace.workspace_id == private_workspace_id)
        .expect("migrated private workspace");
    let expected_private_agent = target_root
        .path()
        .join("data")
        .join("workspaces")
        .join(private_workspace_id.as_str())
        .join("agent");
    assert_eq!(
        migrated_private_workspace.user_directory.as_deref(),
        Some(expected_user_workspace.as_str())
    );
    assert_eq!(
        migrated_private_workspace.agent_directory,
        expected_private_agent.to_string_lossy()
    );
    let migrated_private_session = recovered
        .sessions
        .iter()
        .find(|session| session.session_id == private_session_id)
        .expect("migrated private workspace session");
    assert_ne!(
        migrated_private_session.environment.working_directory,
        old_private_agent_directory
    );
    assert_eq!(
        migrated_private_session.environment.working_directory,
        expected_private_agent.to_string_lossy()
    );
    assert_eq!(
        migrated_private_session
            .environment
            .workspace_private_directory
            .as_deref(),
        expected_private_agent.to_str()
    );
    assert_eq!(
        fs::read_to_string(expected_private_agent.join("private-workspace-marker.txt"))
            .expect("migrated private workspace marker"),
        "private data survives Runtime Home move"
    );
}

fn copy_runtime_database_and_sessions(source: &Path, target: &Path) {
    let target_data = target.join(DATA_DIRECTORY);
    fs::create_dir_all(&target_data).expect("create target data directory");
    fs::copy(
        source.join(DATA_DIRECTORY).join(DATABASE_FILE),
        target_data.join(DATABASE_FILE),
    )
    .expect("copy Runtime database");
    copy_directory(
        &source.join(DATA_DIRECTORY).join(SESSIONS_DIRECTORY),
        &target_data.join(SESSIONS_DIRECTORY),
    );
    let source_workspaces = source.join(DATA_DIRECTORY).join("workspaces");
    if source_workspaces.is_dir() {
        copy_directory(&source_workspaces, &target_data.join("workspaces"));
    }
}

fn copy_directory(source: &Path, target: &Path) {
    fs::create_dir_all(target).expect("create copied directory");
    for entry in fs::read_dir(source).expect("read copied directory") {
        let entry = entry.expect("read copied entry");
        let destination = target.join(entry.file_name());
        if entry.file_type().expect("copied entry type").is_dir() {
            copy_directory(&entry.path(), &destination);
        } else {
            fs::copy(entry.path(), destination).expect("copy file");
        }
    }
}

#[test]
fn session_navigation_metadata_and_feedback_survive_reopen() {
    let root = TempDir::new().expect("temp root");
    let mut engine = open_engine(&root);
    let session = session_id("s-navigation-persistence");
    let sessions_directory = engine.sessions_directory.clone();
    engine
        .create_session(new_session(session.as_str(), &sessions_directory))
        .expect("create session");
    engine
        .accept_and_claim_input(
            NewStoredInput {
                feedback_answer: None,
                agent_shell_target: None,
                input_id: InputId::new("input-navigation-persistence").expect("input id"),
                session_id: session.clone(),
                idempotency_key: None,
                agent_variant: assistant_protocol::AgentVariant::Build,
                origin: assistant_runtime::InputOrigin::User,
                goal_binding: None,
                cross_session: None,
                channel_source: Some(desktop_channel_source()),
                skill_activation: None,
                mcp_selection: None,
                new_goal: None,
                resumed_goal: None,
                message: raw_user_message("user-navigation-persistence", "first input"),
                generated_title: Some("Generated first input".to_owned()),
                accepted_at_ms: 1_500,
            },
            run_id("run-navigation-persistence"),
            assistant_protocol::ApprovalMode::Ask,
        )
        .expect("accept first input");
    let generated_title: String = engine
        .connection
        .query_row(
            "SELECT title FROM sessions WHERE session_id = ?1",
            [session.as_str()],
            |row| row.get(0),
        )
        .expect("generated title");
    assert_eq!(generated_title, "Generated first input");
    engine
        .rename_session(SessionTitleChange {
            session_id: session.clone(),
            title: "User title".to_owned(),
            changed_at_ms: 2_000,
        })
        .expect("rename");
    engine
        .set_session_pinned(SessionPinnedChange {
            session_id: session.clone(),
            is_pinned: true,
            changed_at_ms: 2_001,
        })
        .expect("pin");
    engine
        .append_messages(AppendRequest {
            operation_id: "navigation-feedback-target".into(),
            session_id: session.clone(),
            run_id: run_id("run-navigation-persistence"),
            messages: vec![assistant_message("assistant-feedback", "answer")],
            message_step: Some(1),
            created_at_ms: 2_001,
        })
        .unwrap();
    let message_id = assistant_protocol::MessageId::new("assistant-feedback").expect("message id");
    engine
        .set_message_feedback(MessageFeedbackChange {
            session_id: session.clone(),
            message_id: message_id.clone(),
            feedback: Some(MessageFeedback::Negative),
            changed_at_ms: 2_002,
        })
        .expect("feedback");
    drop(engine);

    let mut reopened = open_engine(&root);
    let recovered = reopened.load_runtime().expect("recover runtime");
    let stored = recovered
        .sessions
        .iter()
        .find(|stored| stored.session_id == session)
        .expect("stored session");
    assert_eq!(stored.title, "User title");
    assert_eq!(stored.title_origin, SessionTitleOrigin::User);
    assert!(stored.is_pinned);
    assert_eq!(stored.updated_at_ms, 1_000);
    assert_eq!(
        reopened
            .load_message_feedback(&session)
            .expect("load feedback")[0]
            .feedback,
        MessageFeedback::Negative
    );
    reopened
        .set_message_feedback(MessageFeedbackChange {
            session_id: session.clone(),
            message_id,
            feedback: None,
            changed_at_ms: 2_003,
        })
        .expect("clear feedback");
    assert!(
        reopened
            .load_message_feedback(&session)
            .expect("cleared feedback")
            .is_empty()
    );
}

#[test]
fn session_activity_time_advances_only_when_a_run_settles() {
    let root = TempDir::new().expect("temp root");
    let mut engine = open_engine(&root);
    let session = session_id("s-activity-time");
    let sessions_directory = engine.sessions_directory.clone();
    engine
        .create_session(new_session(session.as_str(), &sessions_directory))
        .expect("create session");
    commit_completed_turn(&mut engine, &session, "activity-time", 2_000);
    engine
        .rename_session(SessionTitleChange {
            session_id: session.clone(),
            title: "Renamed after run".to_owned(),
            changed_at_ms: 3_000,
        })
        .expect("rename");
    engine
        .set_session_pinned(SessionPinnedChange {
            session_id: session.clone(),
            is_pinned: true,
            changed_at_ms: 3_001,
        })
        .expect("pin");

    let recovered = engine.load_runtime().expect("load runtime");
    let stored = recovered
        .sessions
        .iter()
        .find(|stored| stored.session_id == session)
        .expect("stored session");
    assert_eq!(stored.updated_at_ms, 2_002);
}

fn pending_tool_exchange(session: &str, run: &str, receipt: &str) -> PendingToolExchange {
    let ConversationMessage::Assistant(assistant) = tool_exchange().remove(0) else {
        unreachable!("fixture starts with assistant")
    };
    PendingToolExchange {
        step: 1,
        receipt: ExchangeReceipt::new(receipt).expect("receipt"),
        session_id: session_id(session),
        run_id: run_id(run),
        assistant,
        created_at_ms: 2_000,
    }
}

fn pending_delegate_exchange(session: &str, run: &str, receipt: &str) -> PendingToolExchange {
    PendingToolExchange {
        step: 1,
        receipt: ExchangeReceipt::new(receipt).expect("receipt"),
        session_id: session_id(session),
        run_id: run_id(run),
        assistant: AssistantMessage {
            purpose: agent_types::AssistantMessagePurpose::ModelResponse,
            id: MessageId::new(format!("assistant-{receipt}")).expect("message id"),
            model: ModelIdentity::new(
                ProviderId::new("fixture").expect("provider id"),
                "fixture-model",
            ),
            parts: vec![AssistantPart::ToolCall(ToolCall {
                id: ToolCallId::new("call-1").expect("call id"),
                name: ToolName::new("delegate_task").expect("tool name"),
                arguments: serde_json::json!({"title": "recover child", "task": "inspect"}),
            })],
            finish_reason: FinishReason::ToolCalls,
            usage: None,
        },
        created_at_ms: 2_000,
    }
}

fn tool_results() -> Vec<ToolMessage> {
    tool_exchange()
        .into_iter()
        .filter_map(|message| match message {
            ConversationMessage::Tool(message) => Some(message),
            _ => None,
        })
        .collect()
}

fn start_tool(engine: &mut StorageEngine, session: &str, run: &str, receipt: &str) {
    engine
        .mark_tool_execution_started(ToolExecutionStart {
            receipt: ExchangeReceipt::new(receipt).expect("receipt"),
            session_id: session_id(session),
            run_id: run_id(run),
            call_id: assistant_protocol::ToolCallId::new("call-1").expect("call id"),
            started_at_ms: 2_200,
        })
        .expect("record tool started");
}

fn downgrade_fixture_header(path: &Path) {
    let bytes = fs::read(path).unwrap();
    let boundary = bytes.iter().position(|byte| *byte == b'\n').unwrap();
    let mut header: serde_json::Value = serde_json::from_slice(&bytes[..boundary]).unwrap();
    assert_eq!(header["version"], conversation::HISTORY_VERSION);
    header["version"] = conversation::PREVIOUS_HISTORY_VERSION.into();
    let mut downgraded = serde_json::to_vec(&header).unwrap();
    downgraded.extend_from_slice(&bytes[boundary..]);
    fs::write(path, downgraded).unwrap();
}

fn open_engine(root: &TempDir) -> StorageEngine {
    StorageEngine::open(root.path()).expect("open storage engine")
}

#[test]
fn mcp_command_idempotency_does_not_decode_unrelated_session_rows() {
    use assistant_protocol::SessionCommand;
    use assistant_runtime::NewStoredSessionCommand;

    let root = TempDir::new().expect("isolated command store");
    let mut engine = open_engine(&root);
    for name in ["unrelated", "target"] {
        engine
            .create_session(new_session(name, &engine.sessions_directory))
            .expect("session");
    }
    let request = |name: &str| NewStoredSessionCommand {
        input_id: InputId::new(format!("{name}-input")).expect("input"),
        session_id: session_id(name),
        idempotency_key: Some(IdempotencyKey::new("same-key").expect("key")),
        user_message_id: MessageId::new(format!("{name}-message")).expect("message"),
        agent_variant: assistant_protocol::AgentVariant::Build,
        command: SessionCommand::McpRefresh { server: None },
        accepted_at_ms: 2000,
    };
    engine
        .accept_session_command(request("unrelated"))
        .expect("unrelated input");
    // 只污染隔离夹具：证明在线操作不解析其他 Session，启动全量恢复仍严格报错。
    engine
        .connection
        .execute(
            "UPDATE inputs SET command_json = 'invalid' WHERE input_id = 'unrelated-input'",
            [],
        )
        .expect("fixture corruption");
    assert!(engine.load_session_commands().is_err());
    assert!(
        !engine
            .accept_session_command(request("target"))
            .expect("target accepted")
            .is_duplicate
    );
    assert!(
        engine
            .accept_session_command(request("target"))
            .expect("target duplicate")
            .is_duplicate
    );
    let count: i64 = engine
        .connection
        .query_row("SELECT COUNT(*) FROM inputs", [], |row| row.get(0))
        .expect("count");
    assert_eq!(count, 2);
}

#[test]
fn mcp_command_is_durable_without_run_and_commit_is_idempotent() {
    use assistant_protocol::{McpRefreshControlResultSnapshot, McpRefreshOutcome, SessionCommand};
    use assistant_runtime::{
        NewStoredSessionCommand, SessionCommandCommit, StoredSessionCommandState,
    };

    let root = TempDir::new().expect("isolated command store");
    let mut engine = open_engine(&root);
    let session = session_id("command-session");
    engine
        .create_session(new_session(session.as_str(), &engine.sessions_directory))
        .expect("session");
    let request = NewStoredSessionCommand {
        input_id: InputId::new("command-input").expect("input"),
        session_id: session.clone(),
        idempotency_key: Some(IdempotencyKey::new("command-key").expect("key")),
        user_message_id: MessageId::new("command-message").expect("message"),
        agent_variant: assistant_protocol::AgentVariant::Build,
        command: SessionCommand::McpRefresh { server: None },
        accepted_at_ms: 2000,
    };
    let accepted = engine
        .accept_session_command(request.clone())
        .expect("accept");
    assert!(!accepted.is_duplicate);
    assert!(
        engine
            .accept_session_command(request.clone())
            .expect("duplicate")
            .is_duplicate
    );
    let recovered = engine.load_runtime().expect("snapshot");
    assert!(recovered.runs.is_empty());
    assert_eq!(recovered.session_commands.len(), 1);
    assert!(
        engine
            .load_conversation(&session)
            .expect("conversation")
            .messages
            .is_empty()
    );
    drop(engine);

    let mut engine = open_engine(&root);
    assert_eq!(
        engine.load_session_commands().expect("recover")[0].state,
        StoredSessionCommandState::Queued
    );
    let ConversationMessage::User(mut message) =
        user_message("command-message", "{RUNTIME_CONTROL_RESULT_V1} refreshed")
    else {
        panic!("user message")
    };
    message.origin = UserMessageOrigin::Runtime;
    let commit = SessionCommandCommit {
        operation_id: "command-commit".to_owned(),
        input_id: request.input_id,
        session_id: session.clone(),
        result: assistant_runtime::StoredSessionCommandResult::Mcp(
            McpRefreshControlResultSnapshot {
                outcome: McpRefreshOutcome::Success,
                servers: Vec::new(),
            },
        ),

        message,
        committed_at_ms: 3000,
    };
    engine
        .commit_session_command(commit.clone())
        .expect("commit");
    engine
        .commit_session_command(commit.clone())
        .expect("idempotent commit");
    let mut conflicting = commit;
    conflicting.message.parts.clear();
    assert_eq!(
        engine
            .commit_session_command(conflicting)
            .expect_err("reject changed result body")
            .kind(),
        StoreErrorKind::Conflict
    );
    drop(engine);

    let mut engine = open_engine(&root);
    let recovered = engine.load_runtime().expect("committed recovery");
    assert_eq!(
        recovered.session_commands[0].state,
        StoredSessionCommandState::Committed
    );
    assert!(recovered.runs.is_empty());
    assert_eq!(recovered.sessions[0].body_generation, 2);
    assert_eq!(recovered.sessions[0].message_count, 1);
    assert_eq!(
        engine
            .load_conversation(&session)
            .expect("one message")
            .messages
            .len(),
        1
    );
    for (table, expected) in [("inputs", 0), ("runs", 0), ("body_appends", 0)] {
        let count: i64 = engine
            .connection
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .expect("exact count");
        assert_eq!(count, expected, "{table}");
    }
}

#[test]
fn assistant_memory_scope_has_its_own_revision_and_rejects_other_scopes() {
    use assistant_runtime::PinnedMemoryScope;
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    engine
        .connection
        .execute_batch(
            "INSERT INTO assistants(assistant_id,name,specialist_agents_json,capabilities_json,created_at_ms,updated_at_ms)
                VALUES('a','甲','[]','{}',1,1);",
        )
        .expect("assistant");
    let assistant = PinnedMemoryScope::Assistant(
        assistant_protocol::AssistantId::new("a").expect("assistant id"),
    );
    let entry = |id: &str| PinnedMemoryEntry {
        id: PinnedMemoryId::new(id).expect("memory id"),
        category: PinnedMemoryCategory::new("fact").expect("category"),
        content: id.to_owned(),
        attributes: BTreeMap::new(),
    };
    let create = |id: &str| PinnedMemoryMutation::Create {
        entry: entry(id),
        created_by: PinnedMemoryCreatedBy::User,
        expected_collection_revision: 0,
        changed_at_ms: 1,
    };
    engine
        .mutate_pinned_memory(&PinnedMemoryScope::Global, create("global"))
        .expect("global memory");
    let private = engine
        .mutate_pinned_memory(&assistant, create("private"))
        .expect("private memory starts from its own revision");
    assert_eq!(private.collection_revision, 1);

    let global = engine
        .load_pinned_collection(&PinnedMemoryScope::Global)
        .expect("global collection");
    assert_eq!(global.revision, 1);
    assert_eq!(global.memories[0].entry.content, "global");
    let mine = engine.load_pinned_collection(&assistant).expect("private");
    assert_eq!(mine.memories.len(), 1);
    assert_eq!(mine.memories[0].entry.content, "private");
    assert!(
        engine
            .load_memory_context()
            .expect("context")
            .pinned_memories
            .len()
            == 1
    );

    for (scope, id) in [
        (&PinnedMemoryScope::Global, "private"),
        (&assistant, "global"),
    ] {
        assert_eq!(
            engine
                .mutate_pinned_memory(
                    scope,
                    PinnedMemoryMutation::Delete {
                        id: PinnedMemoryId::new(id).expect("memory id"),
                        expected_revision: 1,
                        changed_at_ms: 2,
                    },
                )
                .expect_err("other scope")
                .kind(),
            StoreErrorKind::Conflict
        );
    }
    let missing = PinnedMemoryScope::Assistant(
        assistant_protocol::AssistantId::new("missing").expect("assistant id"),
    );
    assert_eq!(
        engine
            .load_pinned_collection(&missing)
            .expect_err("missing assistant")
            .kind(),
        StoreErrorKind::InvalidInput
    );
}

/// v0.37.2 F01：分身记忆与助理记忆共用一张表，助理范围必须排除联系人条目。
fn contact_memory_engine(prefix: &str) -> (tempfile::TempDir, StorageEngine) {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.runtime-test");
    fs::create_dir_all(&base).unwrap();
    let home = tempfile::Builder::new()
        .prefix(prefix)
        .tempdir_in(base)
        .unwrap();
    let engine = StorageEngine::open(home.path()).expect("open storage engine");
    engine
        .connection
        .execute_batch(
            "INSERT INTO assistants(assistant_id,name,specialist_agents_json,capabilities_json,created_at_ms,updated_at_ms)
                VALUES('a','甲','[]','{}',1,1), ('b','乙','[]','{}',1,1);
             INSERT INTO assistant_channels(channel_id,assistant_id,platform,app_id,app_secret,created_at_ms,updated_at_ms)
                VALUES('ch','a','feishu','cli','secret',1,1), ('chb','b','feishu','clib','secret',1,1);
             INSERT INTO assistant_contacts(contact_id,channel_id,assistant_id,account,display_name,created_at_ms,updated_at_ms)
                VALUES('c1','ch','a','on_1','张三',1,1), ('c2','ch','a','on_2','李四',1,1),
                      ('cb','chb','b','on_3','王五',1,1);",
        )
        .expect("assistants and contacts");
    (home, engine)
}

fn memory_entry(id: &str) -> PinnedMemoryEntry {
    PinnedMemoryEntry {
        id: PinnedMemoryId::new(id).expect("memory id"),
        category: PinnedMemoryCategory::new("fact").expect("category"),
        content: id.to_owned(),
        attributes: BTreeMap::new(),
    }
}

fn create_memory(id: &str, revision: u64) -> PinnedMemoryMutation {
    PinnedMemoryMutation::Create {
        entry: memory_entry(id),
        created_by: PinnedMemoryCreatedBy::User,
        expected_collection_revision: revision,
        changed_at_ms: 1,
    }
}

#[test]
fn contact_memory_scope_stays_out_of_assistant_and_other_contacts() {
    use assistant_runtime::PinnedMemoryScope;
    let (_home, mut engine) = contact_memory_engine("v0372-contact-scope-");
    let assistant_id = assistant_protocol::AssistantId::new("a").unwrap();
    let assistant = PinnedMemoryScope::Assistant(assistant_id.clone());
    let contact = |id: &str| PinnedMemoryScope::Contact {
        assistant_id: assistant_id.clone(),
        contact_id: assistant_protocol::AssistantContactId::new(id).unwrap(),
    };
    engine
        .mutate_pinned_memory(&assistant, create_memory("owner_fact", 0))
        .unwrap();
    let first = engine
        .mutate_pinned_memory(&contact("c1"), create_memory("c1_fact", 0))
        .expect("contact memory starts from its own revision");
    assert_eq!(first.collection_revision, 1);
    engine
        .mutate_pinned_memory(&contact("c2"), create_memory("c2_fact", 0))
        .unwrap();

    let ids = |engine: &StorageEngine, scope: &PinnedMemoryScope| {
        engine
            .load_pinned_collection(scope)
            .unwrap()
            .memories
            .into_iter()
            .map(|memory| memory.entry.content)
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&engine, &assistant), ["owner_fact"]);
    assert_eq!(ids(&engine, &contact("c1")), ["c1_fact"]);
    assert_eq!(ids(&engine, &contact("c2")), ["c2_fact"]);
    assert!(ids(&engine, &PinnedMemoryScope::Global).is_empty());
    assert_eq!(
        engine.load_pinned_collection(&assistant).unwrap().revision,
        1
    );

    // 修改与删除不能跨范围：助理范围看不到联系人条目，联系人之间互不可见。
    for (scope, id) in [
        (&assistant, "c1_fact"),
        (&contact("c2"), "c1_fact"),
        (&contact("c1"), "owner_fact"),
    ] {
        assert_eq!(
            engine
                .mutate_pinned_memory(
                    scope,
                    PinnedMemoryMutation::Delete {
                        id: PinnedMemoryId::new(id).unwrap(),
                        expected_revision: 1,
                        changed_at_ms: 2,
                    },
                )
                .expect_err("other scope")
                .kind(),
            StoreErrorKind::Conflict
        );
    }
    // 联系人不属于该助理时按不存在拒绝。
    let foreign = PinnedMemoryScope::Contact {
        assistant_id: assistant_id.clone(),
        contact_id: assistant_protocol::AssistantContactId::new("cb").unwrap(),
    };
    assert_eq!(
        engine
            .load_pinned_collection(&foreign)
            .expect_err("foreign contact")
            .kind(),
        StoreErrorKind::InvalidInput
    );

    let cleared = engine.clear_pinned_memories(&contact("c1")).unwrap();
    assert_eq!(cleared.revision, 2);
    assert!(ids(&engine, &contact("c1")).is_empty());
    assert_eq!(ids(&engine, &contact("c2")), ["c2_fact"]);
    assert_eq!(ids(&engine, &assistant), ["owner_fact"]);
}

#[test]
fn memory_requests_dedupe_cap_and_apply_with_cas() {
    use assistant_runtime::{
        MAX_PENDING_MEMORY_REQUESTS_PER_CONTACT, MemoryProposal, MemoryRequestAction,
        MemoryRequestResolution, MemoryRequestSubmission, MemoryRequestTarget, PinnedMemoryScope,
        StoredMemoryRequest,
    };
    let (_home, mut engine) = contact_memory_engine("v0372-memory-requests-");
    let assistant_id = assistant_protocol::AssistantId::new("a").unwrap();
    let assistant = PinnedMemoryScope::Assistant(assistant_id.clone());
    engine
        .mutate_pinned_memory(&assistant, create_memory("owner_fact", 0))
        .unwrap();
    let request = |id: &str, contact: &str, action, target, proposal| StoredMemoryRequest {
        request_id: id.to_owned(),
        assistant_id: assistant_id.clone(),
        contact_id: assistant_protocol::AssistantContactId::new(contact).unwrap(),
        source_session_id: assistant_protocol::SessionId::new("s").unwrap(),
        action,
        target,
        proposal,
        reason: "useful".to_owned(),
        created_at_ms: 1,
    };
    let proposal = |content: &str| {
        Some(MemoryProposal {
            category: "fact".to_owned(),
            content: content.to_owned(),
        })
    };
    let update = request(
        "r1",
        "c1",
        MemoryRequestAction::Update,
        Some(MemoryRequestTarget {
            memory_id: PinnedMemoryId::new("owner_fact").unwrap(),
            original_category: "fact".to_owned(),
            original_content: "owner_fact".to_owned(),
            original_revision: 1,
        }),
        proposal("revised"),
    );
    assert!(matches!(
        engine.submit_memory_request(update.clone()).unwrap(),
        MemoryRequestSubmission::Created(_)
    ));
    // 同一变更再次提交返回已有申请。
    let duplicate = StoredMemoryRequest {
        request_id: "r1-again".to_owned(),
        ..update.clone()
    };
    assert!(matches!(
        engine.submit_memory_request(duplicate).unwrap(),
        MemoryRequestSubmission::Existing(existing) if existing.request_id == "r1"
    ));
    for index in 1..MAX_PENDING_MEMORY_REQUESTS_PER_CONTACT {
        let created = engine
            .submit_memory_request(request(
                &format!("fill{index}"),
                "c1",
                MemoryRequestAction::Create,
                None,
                proposal(&format!("new {index}")),
            ))
            .unwrap();
        assert!(matches!(created, MemoryRequestSubmission::Created(_)));
    }
    assert_eq!(
        engine
            .submit_memory_request(request(
                "over",
                "c1",
                MemoryRequestAction::Create,
                None,
                proposal("over"),
            ))
            .unwrap(),
        MemoryRequestSubmission::LimitReached
    );
    // 上限按联系人计算。
    assert!(matches!(
        engine
            .submit_memory_request(request(
                "c2-1",
                "c2",
                MemoryRequestAction::Create,
                None,
                proposal("from c2"),
            ))
            .unwrap(),
        MemoryRequestSubmission::Created(_)
    ));
    assert_eq!(
        engine
            .submit_memory_request(request(
                "foreign",
                "cb",
                MemoryRequestAction::Create,
                None,
                proposal("x")
            ))
            .expect_err("contact of another assistant")
            .kind(),
        StoreErrorKind::InvalidInput
    );
    let listed = engine.list_memory_requests(&assistant_id).unwrap();
    assert_eq!(listed.len(), MAX_PENDING_MEMORY_REQUESTS_PER_CONTACT + 1);
    assert_eq!(
        listed.iter().find(|item| item.request_id == "r1"),
        Some(&update)
    );

    // 目标已变：按原修订批准失败，申请保留。
    let replace = |revision| {
        MemoryRequestResolution::Apply(PinnedMemoryMutation::Replace {
            entry: PinnedMemoryEntry {
                content: "revised".to_owned(),
                ..memory_entry("owner_fact")
            },
            expected_revision: revision,
            changed_at_ms: 3,
        })
    };
    engine
        .mutate_pinned_memory(
            &assistant,
            PinnedMemoryMutation::Replace {
                entry: memory_entry("owner_fact"),
                expected_revision: 1,
                changed_at_ms: 2,
            },
        )
        .unwrap();
    assert_eq!(
        engine
            .resolve_memory_request(&assistant_id, "r1", replace(1))
            .expect_err("stale target")
            .kind(),
        StoreErrorKind::Conflict
    );
    assert!(
        engine
            .list_memory_requests(&assistant_id)
            .unwrap()
            .iter()
            .any(|item| item.request_id == "r1")
    );
    let applied = engine
        .resolve_memory_request(&assistant_id, "r1", replace(2))
        .unwrap()
        .expect("applied");
    assert_eq!(applied.memory.unwrap().entry.content, "revised");
    assert!(
        !engine
            .list_memory_requests(&assistant_id)
            .unwrap()
            .iter()
            .any(|item| item.request_id == "r1")
    );
    assert!(
        engine
            .resolve_memory_request(&assistant_id, "fill1", MemoryRequestResolution::Reject)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        engine
            .resolve_memory_request(&assistant_id, "fill1", MemoryRequestResolution::Reject)
            .expect_err("already handled")
            .kind(),
        StoreErrorKind::InvalidInput
    );
    // 申请只能由所属助理处理。
    let other = assistant_protocol::AssistantId::new("b").unwrap();
    assert_eq!(
        engine
            .resolve_memory_request(&other, "fill2", MemoryRequestResolution::Reject)
            .expect_err("other assistant")
            .kind(),
        StoreErrorKind::InvalidInput
    );
}

#[test]
fn deleting_an_assistant_removes_contact_memories_and_requests() {
    use assistant_runtime::{
        MemoryProposal, MemoryRequestAction, PinnedMemoryScope, StoredMemoryRequest,
    };
    let (_home, mut engine) = contact_memory_engine("v0372-delete-assistant-");
    let assistant_id = assistant_protocol::AssistantId::new("a").unwrap();
    let contact_id = assistant_protocol::AssistantContactId::new("c1").unwrap();
    engine
        .mutate_pinned_memory(
            &PinnedMemoryScope::Contact {
                assistant_id: assistant_id.clone(),
                contact_id: contact_id.clone(),
            },
            create_memory("c1_fact", 0),
        )
        .unwrap();
    engine
        .mutate_pinned_memory(
            &PinnedMemoryScope::Contact {
                assistant_id: assistant_protocol::AssistantId::new("b").unwrap(),
                contact_id: assistant_protocol::AssistantContactId::new("cb").unwrap(),
            },
            create_memory("cb_fact", 0),
        )
        .unwrap();
    engine
        .submit_memory_request(StoredMemoryRequest {
            request_id: "r".to_owned(),
            assistant_id: assistant_id.clone(),
            contact_id,
            source_session_id: assistant_protocol::SessionId::new("s").unwrap(),
            action: MemoryRequestAction::Create,
            target: None,
            proposal: Some(MemoryProposal {
                category: "fact".to_owned(),
                content: "x".to_owned(),
            }),
            reason: "useful".to_owned(),
            created_at_ms: 1,
        })
        .unwrap();
    engine
        .mark_assistant_deleting(assistant_id.clone(), 5)
        .unwrap();
    engine.finish_assistant_deletion(assistant_id).unwrap();
    let count = |sql: &str| -> i64 {
        engine
            .connection
            .query_row(sql, [], |row| row.get(0))
            .unwrap()
    };
    assert_eq!(count("SELECT COUNT(*) FROM assistant_memory_requests"), 0);
    assert_eq!(
        count("SELECT COUNT(*) FROM pinned_memories WHERE assistant_id='a'"),
        0
    );
    assert_eq!(
        count("SELECT COUNT(*) FROM pinned_memories WHERE contact_id='cb'"),
        1
    );
}

#[test]
fn persona_and_pinned_memory_use_cas_and_survive_reopen() {
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    assert_eq!(
        engine
            .load_memory_context()
            .expect("initial memory")
            .persona
            .revision,
        0
    );

    let persona = engine
        .set_persona(PersonaMutation {
            expected_revision: 0,
            enabled: true,
            content: "Prefer concise answers.".to_owned(),
            updated_at_ms: 10,
        })
        .expect("set persona");
    assert_eq!(persona.revision, 1);
    assert_eq!(
        engine
            .set_persona(PersonaMutation {
                expected_revision: 0,
                enabled: false,
                content: String::new(),
                updated_at_ms: 11,
            })
            .expect_err("stale persona mutation")
            .kind(),
        StoreErrorKind::Conflict
    );

    let mut attributes = BTreeMap::new();
    attributes.insert(
        "scope".to_owned(),
        MemoryPropertyValue::String("desktop".to_owned()),
    );
    let original = PinnedMemoryEntry {
        id: PinnedMemoryId::new("memory-one").expect("memory id"),
        category: PinnedMemoryCategory::new("preference").expect("category"),
        content: "Use Chinese by default.".to_owned(),
        attributes,
    };
    let created = engine
        .mutate_pinned_memory(
            &assistant_runtime::PinnedMemoryScope::Global,
            PinnedMemoryMutation::Create {
                entry: original.clone(),
                created_by: PinnedMemoryCreatedBy::AgentTool {
                    session_id: session_id("s-memory-author"),
                },
                expected_collection_revision: 0,
                changed_at_ms: 20,
            },
        )
        .expect("create pinned memory");
    assert_eq!(created.collection_revision, 1);
    assert_eq!(created.memory.as_ref().expect("created memory").revision, 1);
    assert_eq!(
        engine
            .mutate_pinned_memory(
                &assistant_runtime::PinnedMemoryScope::Global,
                PinnedMemoryMutation::Create {
                    entry: PinnedMemoryEntry {
                        id: PinnedMemoryId::new("memory-two").expect("memory id"),
                        ..original.clone()
                    },
                    created_by: PinnedMemoryCreatedBy::User,
                    expected_collection_revision: 0,
                    changed_at_ms: 21,
                }
            )
            .expect_err("stale collection revision")
            .kind(),
        StoreErrorKind::Conflict
    );

    let replacement = PinnedMemoryEntry {
        content: "Use concise Chinese by default.".to_owned(),
        ..original
    };
    let replaced = engine
        .mutate_pinned_memory(
            &assistant_runtime::PinnedMemoryScope::Global,
            PinnedMemoryMutation::Replace {
                entry: replacement.clone(),
                expected_revision: 1,
                changed_at_ms: 30,
            },
        )
        .expect("replace pinned memory");
    assert_eq!(replaced.collection_revision, 2);
    assert_eq!(
        replaced.memory.as_ref().expect("replaced memory").revision,
        2
    );
    assert_eq!(
        engine
            .mutate_pinned_memory(
                &assistant_runtime::PinnedMemoryScope::Global,
                PinnedMemoryMutation::Replace {
                    entry: replacement.clone(),
                    expected_revision: 1,
                    changed_at_ms: 31,
                }
            )
            .expect_err("stale memory revision")
            .kind(),
        StoreErrorKind::Conflict
    );

    drop(engine);
    let mut reopened = open_engine(&root);
    let snapshot = reopened.load_memory_context().expect("reopened memory");
    assert!(snapshot.persona.enabled);
    assert_eq!(snapshot.persona.content, "Prefer concise answers.");
    assert_eq!(snapshot.persona.revision, 1);
    assert_eq!(snapshot.pinned_collection_revision, 2);
    assert_eq!(snapshot.pinned_memories.len(), 1);
    assert_eq!(snapshot.pinned_memories[0].entry, replacement);
    assert_eq!(
        snapshot.pinned_memories[0].created_by,
        PinnedMemoryCreatedBy::AgentTool {
            session_id: session_id("s-memory-author")
        }
    );

    let deleted = reopened
        .mutate_pinned_memory(
            &assistant_runtime::PinnedMemoryScope::Global,
            PinnedMemoryMutation::Delete {
                id: PinnedMemoryId::new("memory-one").expect("memory id"),
                expected_revision: 2,
                changed_at_ms: 40,
            },
        )
        .expect("delete pinned memory");
    assert_eq!(deleted.collection_revision, 3);
    assert!(deleted.memory.is_none());
    drop(reopened);
    assert!(
        open_engine(&root)
            .load_memory_context()
            .expect("memory after delete")
            .pinned_memories
            .is_empty()
    );
}

#[test]
fn controller_permission_file_and_grants_survive_reopen_with_expiry_and_cas() {
    use assistant_protocol::{AgentVariant, PermissionScope};
    use assistant_runtime::{
        GeneralPermissionMatcher, PermissionFileRevision, PermissionFileScope, PermissionMatcher,
        StoredPermissionGrant,
    };

    let root = TempDir::new().expect("controller storage home");
    let mut engine = open_engine(&root);

    let initial_file = engine
        .load_permission_file(&PermissionFileScope::Controller)
        .expect("initial controller permission file");
    assert_eq!(initial_file.revision, PermissionFileRevision::Missing);
    let bytes = assistant_runtime::PermissionDocument::empty()
        .render()
        .expect("render document");
    let next_rev = engine
        .replace_permission_file(
            &PermissionFileScope::Controller,
            &PermissionFileRevision::Missing,
            &bytes,
        )
        .expect("save controller permission file");
    assert_eq!(
        fs::read(root.path().join("controller-permissions.json"))
            .expect("controller-permissions.json written"),
        bytes
    );
    assert_eq!(
        engine
            .replace_permission_file(
                &PermissionFileScope::Controller,
                &PermissionFileRevision::Missing,
                &bytes,
            )
            .expect_err("stale missing revision must conflict")
            .kind(),
        StoreErrorKind::Conflict
    );

    let matcher = PermissionMatcher::General(GeneralPermissionMatcher {
        tool_name: "speak".to_owned(),
    });
    engine
        .create_permission_grant(StoredPermissionGrant {
            grant_id: "grant-b".to_owned(),
            scope: PermissionScope::Controller,
            variants: vec![AgentVariant::Build],
            matcher: matcher.clone(),
            max_uses: 2,
            remaining_uses: 2,
            expires_at_ms: Some(1_000),
            note: "two uses".to_owned(),
            created_at_ms: 20,
            consumed_at_ms: None,
        })
        .expect("create grant b");
    engine
        .create_permission_grant(StoredPermissionGrant {
            grant_id: "grant-a".to_owned(),
            scope: PermissionScope::Controller,
            variants: vec![AgentVariant::Build],
            matcher: matcher.clone(),
            max_uses: 1,
            remaining_uses: 1,
            expires_at_ms: Some(50),
            note: "earlier short lived".to_owned(),
            created_at_ms: 10,
            consumed_at_ms: None,
        })
        .expect("create grant a");

    let active = engine
        .list_permission_grants(false)
        .expect("list active grants");
    assert_eq!(
        active
            .iter()
            .map(|g| g.grant_id.as_str())
            .collect::<Vec<_>>(),
        vec!["grant-a", "grant-b"]
    );
    assert!(
        engine
            .consume_permission_grant("grant-a", 50)
            .expect("expired consume returns ok none")
            .is_none()
    );
    let first_consume = engine
        .consume_permission_grant("grant-b", 60)
        .expect("first consume")
        .expect("grant-b first use");
    assert_eq!(first_consume.remaining_uses, 1);
    assert_eq!(first_consume.consumed_at_ms, None);
    let second_consume = engine
        .consume_permission_grant("grant-b", 70)
        .expect("second consume")
        .expect("grant-b second use");
    assert_eq!(second_consume.remaining_uses, 0);
    assert_eq!(second_consume.consumed_at_ms, Some(70));
    assert!(
        engine
            .consume_permission_grant("grant-b", 80)
            .expect("exhausted consume")
            .is_none()
    );

    let still_active = engine
        .list_permission_grants(false)
        .expect("active after exhaustion");
    assert_eq!(still_active.len(), 1);
    assert_eq!(still_active[0].grant_id, "grant-a");
    assert_eq!(
        engine
            .list_permission_grants(true)
            .expect("include exhausted")
            .len(),
        2
    );

    drop(engine);
    let mut reopened = open_engine(&root);
    assert_eq!(
        reopened
            .load_permission_file(&PermissionFileScope::Controller)
            .expect("reopened controller file")
            .revision,
        next_rev
    );
    assert!(
        reopened
            .revoke_permission_grant("grant-a")
            .expect("revoke a")
    );
    assert!(
        !reopened
            .revoke_permission_grant("grant-a")
            .expect("revoke twice")
    );
    assert!(
        reopened
            .list_permission_grants(false)
            .expect("no active left")
            .is_empty()
    );
}

fn raw_user_message(value: &str, text: &str) -> UserMessage {
    let ConversationMessage::User(message) = user_message(value, text) else {
        unreachable!("fixture is a user message")
    };
    message
}

fn finish_fixture_run(
    engine: &mut StorageEngine,
    session: &str,
    run: &str,
    status: RunStatus,
    error: Option<assistant_protocol::RuntimeErrorInfo>,
    at: i64,
) {
    engine
        .settle_run(StoredRunSettlement {
            operation_id: format!("finish-fixture-{run}"),
            run_id: run_id(run),
            session_id: session_id(session),
            status,
            cancel_requested: false,
            error,
            queued_user_message: None,
            messages: Vec::new(),
            message_step: None,
            goal_effect: None,
            proxy_report: None,
            finished_at_ms: at,
        })
        .unwrap();
}

fn commit_completed_turn(
    engine: &mut StorageEngine,
    session: &SessionId,
    suffix: &str,
    accepted_at_ms: i64,
) {
    write_fixture_turn(engine, session, suffix, accepted_at_ms, true);
}

fn write_fixture_turn(
    engine: &mut StorageEngine,
    session: &SessionId,
    suffix: &str,
    accepted_at_ms: i64,
    finished: bool,
) {
    let input_id = InputId::new(format!("input-{suffix}")).expect("input id");
    let run_id = run_id(&format!("run-{suffix}"));
    let message = raw_user_message(&format!("user-{suffix}"), suffix);
    engine
        .accept_and_claim_input(
            NewStoredInput {
                feedback_answer: None,
                agent_shell_target: None,
                agent_variant: assistant_protocol::AgentVariant::Build,
                origin: assistant_runtime::InputOrigin::User,
                goal_binding: None,
                cross_session: None,
                channel_source: Some(desktop_channel_source()),
                skill_activation: None,
                mcp_selection: None,
                new_goal: None,
                resumed_goal: None,
                input_id: input_id.clone(),
                session_id: session.clone(),
                idempotency_key: None,
                message: message.clone(),
                generated_title: None,
                accepted_at_ms,
            },
            run_id.clone(),
            assistant_protocol::ApprovalMode::Ask,
        )
        .expect("accept fixture input");
    engine
        .commit_user_message(UserMessageCommit {
            context_management_mode: agent_model::ContextManagementMode::LocalSummary,
            shell: None,
            operation_id: format!("commit-{suffix}"),
            input_id,
            run_id: run_id.clone(),
            session_id: session.clone(),
            message: Some(message),
            reasoning_effort: None,
            created_at_ms: accepted_at_ms + 1,
        })
        .expect("commit fixture user message");
    if !finished {
        engine
            .append_messages(AppendRequest {
                operation_id: format!("append-{suffix}"),
                session_id: session.clone(),
                run_id,
                messages: vec![assistant_message(&format!("assistant-{suffix}"), suffix)],
                message_step: None,
                created_at_ms: accepted_at_ms + 2,
            })
            .unwrap();
        return;
    }
    engine
        .settle_run(StoredRunSettlement {
            message_step: None,
            operation_id: format!("settle-{suffix}"),
            run_id,
            session_id: session.clone(),
            status: RunStatus::Completed,
            cancel_requested: false,
            error: None,
            queued_user_message: None,
            messages: vec![assistant_message(&format!("assistant-{suffix}"), suffix)],
            goal_effect: None,
            proxy_report: None,
            finished_at_ms: accepted_at_ms + 2,
        })
        .expect("settle fixture run");
}

#[test]
fn fork_and_delete_commit_consistently_across_sqlite_and_session_directories() {
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    let source_id = session_id("s-transfer-source");
    let forked_id = session_id("s-transfer-fork");
    let sessions_directory = engine.sessions_directory.clone();
    engine
        .create_session(new_session(source_id.as_str(), &sessions_directory))
        .expect("create source");
    let selected = input_selections::selected_input(&source_id, "transfer", false);
    engine.accept_input(selected.clone()).unwrap();
    input_selections::complete_selected_turn(&mut engine, &selected);
    let source_generation = engine
        .connection
        .query_row(
            "SELECT body_generation FROM sessions WHERE session_id = ?1",
            [source_id.as_str()],
            |row| row.get::<_, i64>(0),
        )
        .expect("source generation") as u64;
    let source_conversation = engine
        .load_conversation(&source_id)
        .expect("source conversation");

    let forked = engine
        .fork_session(SessionFork {
            source_session_id: source_id.clone(),
            source_generation,
            session: new_session(forked_id.as_str(), &sessions_directory),
            conversation: source_conversation.clone(),
            attachments: Vec::new(),
            tool_images: Vec::new(),
            skill_activations: Vec::new(),
            mcp_selections: vec![StoredMcpSelection {
                selection_id: selected
                    .mcp_selection
                    .as_ref()
                    .unwrap()
                    .selection_id
                    .clone(),
                session_id: forked_id.clone(),
                input_id: None,
                message_id: MessageId::new("user-transfer").expect("message id"),
                server_key: McpServerKey::new("github").expect("server key"),
                display_name: "GitHub".to_owned(),
                created_at_ms: 2_000,
            }],
            session_commands: Vec::new(),
            work_plan: None,
            goal: None,
        })
        .expect("fork session");
    assert_eq!(forked.session.session_id, forked_id);
    assert_eq!(forked.session.body_generation, 1);
    assert_default_session_permissions(&forked.session);
    assert_eq!(forked.conversation, source_conversation);
    assert_eq!(forked.mcp_selections.len(), 1);
    assert!(forked.mcp_selections[0].input_id.is_none());
    let fork_history = engine
        .load_conversation_history(assistant_protocol::ConversationOwner::MainSession {
            session_id: forked_id.clone(),
        })
        .unwrap()
        .facts;
    assert_eq!(fork_history.runs.len(), 1);
    assert_eq!(fork_history.inputs.len(), 1);
    assert_eq!(fork_history.message_origins.len(), 2);
    assert!(fork_history.runs[0].inherited && !fork_history.runs[0].partial);
    assert_eq!(fork_history.runs[0].run_id, fixture_run_id(&selected));
    for table in ["runs", "inputs", "child_tasks"] {
        let count: i64 = engine
            .connection
            .query_row(
                &format!("SELECT COUNT(*) FROM {table} WHERE session_id = ?1"),
                [forked_id.as_str()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            count, 0,
            "Fork never creates executable controls in {table}"
        );
    }
    assert_eq!(
        engine
            .load_conversation(&forked.session.session_id)
            .expect("forked conversation"),
        source_conversation
    );

    let impact = engine
        .inspect_session_deletion(&source_id)
        .expect("delete impact");
    assert_eq!(impact.message_count, 2);
    assert_eq!(impact.run_count, 1);
    engine
        .delete_session(SessionDeletion {
            session_id: source_id.clone(),
            operation_id: "delete-transfer-source".to_owned(),
            expected_impact: impact,
        })
        .expect("delete source");
    assert!(!engine.sessions_directory.join(source_id.as_str()).exists());
    assert!(engine.sessions_directory.join(forked_id.as_str()).exists());
    assert!(engine.inspect_session_deletion(&source_id).is_err());

    drop(engine);
    let mut reopened = open_engine(&root);
    let recovered = reopened.load_runtime().expect("recover runtime");
    assert_eq!(recovered.sessions.len(), 1);
    assert_eq!(recovered.sessions[0].session_id, forked_id);
    assert_eq!(recovered.mcp_input_selections.len(), 1);
    assert_eq!(recovered.mcp_input_selections[0].session_id, forked_id);
    assert!(recovered.mcp_input_selections[0].input_id.is_none());
    assert_eq!(
        reopened
            .load_conversation_history(assistant_protocol::ConversationOwner::MainSession {
                session_id: forked_id,
            })
            .unwrap()
            .facts,
        fork_history,
        "target file is independent of the deleted source and SQL controls"
    );
}

#[test]
fn fork_clones_attachment_references_without_coupling_source_lifecycle() {
    verify_attachment_fork(false);
}

#[test]
fn fork_resolves_verified_pre_upgrade_attachment_references() {
    verify_attachment_fork(true);
}

fn verify_attachment_fork(historical: bool) {
    let root = TempDir::new().expect("runtime home");
    let user_home = if historical {
        root.path().join("users/_personal")
    } else {
        root.path().to_owned()
    };
    fs::create_dir_all(&user_home).unwrap();
    let mut engine = StorageEngine::open(&user_home).unwrap();
    let source_id = session_id("s-transfer-attachment-source");
    let forked_id = session_id("s-transfer-attachment-fork");
    let sessions_directory = engine.sessions_directory.clone();
    engine
        .create_session(new_session(source_id.as_str(), &sessions_directory))
        .expect("create source");

    let bytes = b"fork attachment payload";
    let original_name = "fork-source.txt";
    let blob_hash = crate::attachment_hash::digest_bytes(original_name, bytes);
    let staging = engine.upload_staging_directory.join("fork-source.part");
    fs::write(&staging, bytes).expect("write staging");
    let source_attachment = engine
        .upload_attachment(NewAttachmentUpload {
            attachment_id: AttachmentId::new("a-transfer-source").expect("attachment id"),
            session_id: source_id.clone(),
            original_name: original_name.to_owned(),
            staging_path: staging.to_string_lossy().into_owned(),
            blob_hash: blob_hash.clone(),
            size_bytes: bytes.len() as u64,
            media_type: None,
            created_at_ms: 2_000,
        })
        .expect("upload source attachment");
    let source_readable_path = if historical {
        super::resource_reference::historical_attachment_path(&user_home, &source_attachment)
            .unwrap()
    } else {
        source_attachment.agent_readable_path.clone()
    };
    let conversation = ConversationSnapshot::new(vec![
        ConversationMessage::User(UserMessage {
            origin: Default::default(),
            transcript_visibility: Default::default(),
            id: MessageId::new("message-transfer-file").expect("message id"),
            parts: vec![UserPart::FileReferences(FileReferencesPart {
                id: PartId::new("part-transfer-file").expect("part id"),
                files: vec![FileReference {
                    original_name: original_name.to_owned(),
                    readable_path: source_readable_path.clone(),
                }],
            })],
        }),
        assistant_message("assistant-transfer-file", "attachment received"),
    ]);
    let forked_attachment_id = AttachmentId::new("a-transfer-fork").expect("fork attachment id");
    let forked = engine
        .fork_session(SessionFork {
            source_session_id: source_id.clone(),
            source_generation: 1,
            session: new_session(forked_id.as_str(), &sessions_directory),
            conversation,
            attachments: vec![ForkedAttachmentReference {
                source_attachment_id: source_attachment.attachment_id.clone(),
                attachment_id: forked_attachment_id.clone(),
            }],
            tool_images: Vec::new(),
            skill_activations: Vec::new(),
            mcp_selections: Vec::new(),
            session_commands: Vec::new(),
            work_plan: None,
            goal: None,
        })
        .expect("fork attachment session");

    assert_eq!(forked.attachments.len(), 1);
    let forked_attachment = &forked.attachments[0];
    assert_eq!(forked_attachment.attachment_id, forked_attachment_id);
    assert_eq!(forked_attachment.session_id, forked_id);
    assert_eq!(forked_attachment.blob_hash, blob_hash);
    assert_ne!(forked_attachment.agent_readable_path, source_readable_path);
    assert_eq!(
        fs::read(&forked_attachment.agent_readable_path).expect("read fork attachment"),
        bytes
    );
    let ConversationMessage::User(forked_user) = &forked.conversation.messages[0] else {
        panic!("fork first message must be user")
    };
    let UserPart::FileReferences(forked_files) = &forked_user.parts[0] else {
        panic!("fork user message must keep file references")
    };
    assert_eq!(
        forked_files.files[0].readable_path,
        forked_attachment.agent_readable_path
    );

    let impact = engine
        .inspect_session_deletion(&source_id)
        .expect("source delete impact");
    assert_eq!(impact.attachment_count, 1);
    engine
        .delete_session(SessionDeletion {
            session_id: source_id,
            operation_id: "delete-transfer-attachment-source".to_owned(),
            expected_impact: impact,
        })
        .expect("delete source");
    assert_eq!(
        fs::read(&forked_attachment.agent_readable_path)
            .expect("fork attachment survives source deletion"),
        bytes
    );
    assert_eq!(
        engine
            .load_attachments()
            .expect("load remaining attachments")
            .into_iter()
            .map(|attachment| attachment.attachment_id)
            .collect::<Vec<_>>(),
        vec![forked_attachment_id]
    );
}

#[test]
fn deletion_staging_recovers_precommit_and_cleans_postcommit_interruptions() {
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    let restored_id = session_id("s-delete-restore");
    let removed_id = session_id("s-delete-remove");
    let sessions_directory = engine.sessions_directory.clone();
    engine
        .create_session(new_session(restored_id.as_str(), &sessions_directory))
        .expect("create restored fixture");
    engine
        .create_session(new_session(removed_id.as_str(), &sessions_directory))
        .expect("create removed fixture");
    let restored_staging = engine
        .deletion_staging_directory
        .join(format!("{}.interrupted", restored_id));
    fs::rename(
        engine.sessions_directory.join(restored_id.as_str()),
        &restored_staging,
    )
    .expect("stage uncommitted delete");
    let removed_staging = engine
        .deletion_staging_directory
        .join(format!("{}.committed", removed_id));
    fs::rename(
        engine.sessions_directory.join(removed_id.as_str()),
        &removed_staging,
    )
    .expect("stage committed delete");
    engine
        .connection
        .execute(
            "DELETE FROM sessions WHERE session_id = ?1",
            [removed_id.as_str()],
        )
        .expect("commit fixture delete");
    drop(engine);

    let mut reopened = open_engine(&root);
    assert!(
        reopened
            .sessions_directory
            .join(restored_id.as_str())
            .exists()
    );
    assert!(!restored_staging.exists());
    assert!(!removed_staging.exists());
    assert!(
        !reopened
            .sessions_directory
            .join(removed_id.as_str())
            .exists()
    );
    let recovered = reopened.load_runtime().expect("recover runtime");
    assert_eq!(recovered.sessions.len(), 1);
    assert_eq!(recovered.sessions[0].session_id, restored_id);
}

#[test]
fn queued_shell_intent_survives_reopen_without_changing_session_binding() {
    let root = TempDir::new().unwrap();
    let mut engine = open_engine(&root);
    let mut session = new_session("shell-intent", &engine.sessions_directory);
    session.agent_shell_kind = Some(assistant_protocol::ShellKind::Cmd);
    let id = session.session_id.clone();
    engine.create_session(session).unwrap();
    let accepted = engine
        .accept_and_claim_input(
            NewStoredInput {
                feedback_answer: None,
                agent_shell_target: Some(assistant_protocol::ShellKind::Powershell7),
                agent_variant: assistant_protocol::AgentVariant::Build,
                origin: assistant_runtime::InputOrigin::User,
                goal_binding: None,
                cross_session: None,
                channel_source: Some(desktop_channel_source()),
                skill_activation: None,
                mcp_selection: None,
                new_goal: None,
                resumed_goal: None,
                input_id: InputId::new("shell-intent-input").unwrap(),
                session_id: id.clone(),
                idempotency_key: None,
                message: raw_user_message("shell-intent-message", "switch shell"),
                generated_title: None,
                accepted_at_ms: 2_000,
            },
            run_id("shell-intent-run"),
            assistant_protocol::ApprovalMode::Ask,
        )
        .unwrap();
    assert_eq!(
        accepted_input(&accepted).agent_shell_target,
        Some(assistant_protocol::ShellKind::Powershell7)
    );
    assert!(accepted_control(&accepted).1.shell.is_none());
    drop(engine);
    let restored = open_engine(&root).load_session_state(&id).unwrap();
    assert_eq!(
        restored.state.inputs[0].agent_shell_target,
        accepted_input(&accepted).agent_shell_target
    );
    assert_eq!(
        restored.state.sessions[0].agent_shell_kind,
        Some(assistant_protocol::ShellKind::Cmd)
    );
    assert_eq!(
        restored.state.inputs[0].state,
        assistant_runtime::StoredInputState::Queued
    );
    assert!(restored.state.runs[0].shell.is_none());
    let mut engine = open_engine(&root);
    let shell = assistant_runtime::FrozenShellEnvironment {
        kind: assistant_protocol::ShellKind::Powershell7,
        operating_system: "windows".to_owned(),
        program: "pwsh.exe".to_owned(),
        fixed_args: vec!["-Command".to_owned()],
        command_prefix: String::new(),
        dialect: "PowerShell 7".to_owned(),
    };
    let commit = |snapshot| UserMessageCommit {
        context_management_mode: agent_model::ContextManagementMode::LocalSummary,
        shell: Some(snapshot),
        operation_id: "shell-intent-claim".to_owned(),
        input_id: accepted_input(&accepted).input_id.clone(),
        run_id: accepted_control(&accepted).1.run_id.clone(),
        session_id: id.clone(),
        message: accepted_input(&accepted).queued_message.clone(),
        reasoning_effort: None,
        created_at_ms: 2_001,
    };
    let mut wrong_shell = shell.clone();
    wrong_shell.kind = assistant_protocol::ShellKind::Cmd;
    assert!(engine.commit_user_message(commit(wrong_shell)).is_err());
    assert_eq!(engine.staged_append_count().unwrap(), 0);
    let rejected = engine.load_session_state(&id).unwrap();
    assert_eq!(
        rejected.state.sessions[0].agent_shell_kind,
        Some(assistant_protocol::ShellKind::Cmd)
    );
    assert_eq!(rejected.state.sessions[0].message_count, 0);
    assert_eq!(
        rejected.state.inputs[0].state,
        assistant_runtime::StoredInputState::Queued
    );
    engine.commit_user_message(commit(shell.clone())).unwrap();
    drop(engine);
    let claimed = open_engine(&root).load_session_state(&id).unwrap();
    assert_eq!(claimed.state.sessions[0].agent_shell_kind, Some(shell.kind));
    assert_eq!(
        claimed.state.sessions[0].agent_shell_environment.as_ref(),
        Some(&shell)
    );
    assert_eq!(claimed.state.runs[0].shell.as_ref(), Some(&shell));
    assert_eq!(
        claimed.state.inputs[0].state,
        assistant_runtime::StoredInputState::Committed
    );
    assert_eq!(claimed.state.sessions[0].message_count, 1);
}

fn child_file_fact(
    engine: &mut StorageEngine,
    session: &SessionId,
    child: &ChildTaskId,
) -> assistant_runtime::StoredChildTaskHistory {
    engine
        .load_conversation_history(ConversationOwner::ChildTask {
            session_id: session.clone(),
            child_task_id: child.clone(),
        })
        .unwrap()
        .facts
        .child_tasks
        .into_iter()
        .find(|task| &task.child_task_id == child)
        .unwrap()
}

fn seed_session_and_run(engine: &mut StorageEngine, session: &str, run: &str) {
    let new_session = new_session(session, &engine.sessions_directory);
    engine
        .create_session(new_session)
        .expect("create stored session");
    engine
        .connection
        .execute(
            "INSERT INTO inputs (
                input_id, session_id, idempotency_key, user_message_id, state,
                queued_message_json, accepted_at_ms
             ) VALUES (?1, ?2, NULL, ?3, 'committed', NULL, 1001)",
            params![format!("input-{run}"), session, format!("user-{run}")],
        )
        .expect("seed input");
    engine
        .connection
        .execute(
            "INSERT INTO runs (
                run_id, session_id, input_id, attempt, status, cancel_requested,
                created_at_ms, started_at_ms
             ) VALUES (?1, ?2, ?3, 1, 'accepted', 0, 1001, NULL)",
            params![run, session, format!("input-{run}")],
        )
        .expect("seed run");
}

#[test]
fn model_execution_failure_code_round_trips_without_schema_changes() {
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    seed_session_and_run(&mut engine, "session-model-failure", "run-model-failure");
    let message = "model execution failed before stream establishment (kind=service_unavailable, attempts=4, retries=3, output_observed=false)";
    engine
        .append_messages(AppendRequest {
            operation_id: "model-failure-user".into(),
            session_id: session_id("session-model-failure"),
            run_id: run_id("run-model-failure"),
            messages: vec![user_message("user-run-model-failure", "request")],
            message_step: None,
            created_at_ms: 1002,
        })
        .unwrap();
    finish_fixture_run(
        &mut engine,
        "session-model-failure",
        "run-model-failure",
        RunStatus::Failed,
        Some(assistant_protocol::RuntimeErrorInfo::new(
            assistant_protocol::RuntimeErrorCode::ModelExecutionFailed,
            message,
        )),
        2000,
    );
    assert!(engine.load_runs().unwrap().is_empty());
    let facts = engine
        .load_conversation_history(ConversationOwner::MainSession {
            session_id: session_id("session-model-failure"),
        })
        .unwrap()
        .facts;
    let error = facts.runs[0].error.as_ref().unwrap();

    assert_eq!(
        error.code,
        assistant_protocol::RuntimeErrorCode::ModelExecutionFailed
    );
    assert_eq!(error.message, message);
}

fn append_request(operation: &str, session: &str, run: &str) -> AppendRequest {
    AppendRequest {
        message_step: None,
        operation_id: operation.to_owned(),
        session_id: session_id(session),
        run_id: run_id(run),
        messages: vec![
            user_message(&format!("message-{operation}"), "hello"),
            assistant_message(&format!("assistant-{operation}"), "world"),
        ],
        created_at_ms: 2_000,
    }
}

fn assert_recovered_append(root: &TempDir, session: &str) {
    let mut reopened = open_engine(root);
    let recovered = reopened.load_runtime().expect("recover runtime");
    assert_eq!(recovered.sessions.len(), 1);
    assert_eq!(recovered.sessions[0].message_count, 2);
    assert_eq!(
        recovered.sessions[0].conversation_state,
        StoredConversationState::Available
    );
    assert_eq!(
        reopened
            .load_conversation(&session_id(session))
            .expect("load recovered conversation")
            .messages
            .len(),
        2
    );
    assert_eq!(reopened.staged_append_count().expect("count staged"), 0);
    let reference_count: i64 = reopened
        .connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_schema WHERE name='run_message_refs'",
            [],
            |row| row.get(0),
        )
        .expect("count refs");
    assert_eq!(reference_count, 0);
    let recall = reopened
        .search_conversations(ConversationSearchRequest {
            query: "world".to_owned(),
            scope: ConversationSearchScope::Session {
                session_id: session_id(session),
            },
            limit: 20,
        })
        .expect("search recovered append");
    assert_eq!(recall.hits.len(), 1);
}

#[test]
fn initializes_private_database_and_current_schema() {
    let root = tempfile::tempdir().expect("tempdir");
    let engine = open_engine(&root);
    let journal_mode: String = engine
        .connection
        .pragma_query_value(None, "journal_mode", |row| row.get(0))
        .expect("journal mode");
    let synchronous: i64 = engine
        .connection
        .pragma_query_value(None, "synchronous", |row| row.get(0))
        .expect("synchronous");
    let foreign_keys: i64 = engine
        .connection
        .pragma_query_value(None, "foreign_keys", |row| row.get(0))
        .expect("foreign keys");
    assert_eq!(journal_mode, "delete");
    assert_eq!(synchronous, 2);
    assert_eq!(foreign_keys, 1);
    let table_count: i64 = engine
        .connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master
             WHERE type = 'table' AND name IN (
                'devices', 'sessions', 'inputs', 'runs',
                'pending_tool_exchanges', 'pending_tool_starts', 'body_appends',
                'workspaces', 'session_resources', 'session_work_plans', 'session_goals'
             )",
            [],
            |row| row.get(0),
        )
        .expect("table count");
    assert_eq!(table_count, 11);

    #[cfg(unix)]
    {
        let database = root.path().join(DATA_DIRECTORY).join(DATABASE_FILE);
        assert_eq!(
            fs::metadata(database)
                .expect("database metadata")
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(root.path().join(DATA_DIRECTORY).join(SESSIONS_DIRECTORY))
                .expect("sessions metadata")
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
}

#[test]
fn paired_device_and_controller_hosting_survive_restart_and_revoke_atomically() {
    let root = tempfile::tempdir().expect("tempdir");
    let controller_id = session_id("s-device-controller");
    let device_id = DeviceId::new("device-durable").expect("device id");
    let mut engine = open_engine(&root);
    let sessions_directory = engine.sessions_directory.clone();
    let mut controller = new_session(controller_id.as_str(), &sessions_directory);
    controller.role = SessionRole::Controller;
    engine
        .create_session(controller)
        .expect("create controller");
    engine
        .register_paired_device(NewPairedDevice {
            device_id: device_id.clone(),
            display_name: "客厅终端".to_owned(),
            public_key: DevicePublicKey::new([3; 32]),
            paired_at_ms: 2_000,
            assistant_id: None,
        })
        .expect("register device");
    assert_eq!(
        engine
            .register_paired_device(NewPairedDevice {
                device_id: DeviceId::new("device-duplicate-key").expect("device id"),
                display_name: "重复终端".to_owned(),
                public_key: DevicePublicKey::new([3; 32]),
                paired_at_ms: 2_050,
                assistant_id: None,
            })
            .expect_err("public key identity must be unique")
            .kind(),
        StoreErrorKind::Conflict
    );
    engine
        .accept_and_claim_input(
            NewStoredInput {
                feedback_answer: None,
                agent_shell_target: None,
                input_id: InputId::new("input-device-durable").expect("input id"),
                session_id: controller_id.clone(),
                idempotency_key: Some(
                    IdempotencyKey::new("device-durable-input").expect("idempotency key"),
                ),
                agent_variant: assistant_protocol::AgentVariant::Build,
                origin: InputOrigin::User,
                goal_binding: None,
                cross_session: None,
                channel_source: Some(InputChannelSource::Device(DeviceInputSource {
                    device_id: device_id.clone(),
                    client_input_id: "client-device-durable".to_owned(),
                    modality: InputModality::SpeechTranscript,
                    requested_output: OutputPreference::Audio,
                })),
                skill_activation: None,
                mcp_selection: None,
                message: raw_user_message("message-device-durable", "设备输入"),
                new_goal: None,
                resumed_goal: None,
                generated_title: None,
                accepted_at_ms: 2_100,
            },
            run_id("run-device-durable"),
            assistant_protocol::ApprovalMode::Ask,
        )
        .expect("accept device input");
    assert!(
        engine
            .set_pc_output_hosting(PcOutputHostingChange {
                controller_session_id: controller_id.clone(),
                device_id: Some(device_id.clone()),
            })
            .expect("set hosting")
    );
    assert!(
        !engine
            .set_pc_output_hosting(PcOutputHostingChange {
                controller_session_id: controller_id.clone(),
                device_id: Some(device_id.clone()),
            })
            .expect("idempotent hosting")
    );
    drop(engine);

    let mut reopened = open_engine(&root);
    let recovered = reopened.load_runtime().expect("recover runtime");
    assert_eq!(recovered.devices.len(), 1);
    assert!(matches!(
        recovered.inputs[0].channel_source,
        Some(InputChannelSource::Device(_))
    ));
    assert_eq!(
        recovered.sessions[0]
            .pc_output_hosting
            .as_ref()
            .map(|hosting| hosting.device_name.as_str()),
        Some("客厅终端")
    );
    reopened
        .rename_device(DeviceNameChange {
            device_id: device_id.clone(),
            display_name: "书房终端".to_owned(),
            changed_at_ms: 3_000,
        })
        .expect("rename device");
    assert_eq!(
        reopened.load_sessions().expect("load renamed hosting")[0]
            .pc_output_hosting
            .as_ref()
            .map(|hosting| hosting.device_name.as_str()),
        Some("书房终端")
    );

    let revoked = reopened
        .revoke_device(DeviceRevocation {
            device_id: device_id.clone(),
            revoked_at_ms: 4_000,
        })
        .expect("revoke device");
    assert!(revoked.changed);
    assert_eq!(revoked.device.lifecycle, DeviceLifecycle::Revoked);
    assert_eq!(revoked.cleared_session_ids, vec![controller_id]);
    assert!(
        reopened.load_sessions().expect("load cleared hosting")[0]
            .pc_output_hosting
            .is_none()
    );
    assert!(matches!(
        reopened.load_inputs().expect("load historical source")[0].channel_source,
        Some(InputChannelSource::Device(_))
    ));

    // 同一物理密钥在撤销后被用户重新配对时，原地重新激活原设备身份，同时保留历史记录引用。
    let repaired = reopened
        .register_paired_device(NewPairedDevice {
            device_id: device_id.clone(),
            display_name: "重连书房终端".to_owned(),
            public_key: DevicePublicKey::new([3; 32]),
            paired_at_ms: 5_000,
            assistant_id: None,
        })
        .expect("reactivate revoked device with same key");
    assert_eq!(repaired.device_id, device_id);
    assert_eq!(repaired.display_name, "重连书房终端");
    assert_eq!(repaired.lifecycle, DeviceLifecycle::Paired);
    assert_eq!(repaired.revoked_at_ms, None);
    assert_eq!(repaired.paired_at_ms, 5_000);
    assert_eq!(
        reopened
            .register_paired_device(NewPairedDevice {
                device_id: DeviceId::new("device-other-same-key").expect("device id"),
                display_name: "冲突终端".to_owned(),
                public_key: DevicePublicKey::new([3; 32]),
                paired_at_ms: 5_100,
                assistant_id: None,
            })
            .expect_err("active paired public key must stay unique")
            .kind(),
        StoreErrorKind::Conflict
    );
}

#[test]
fn paired_device_input_can_target_an_active_standard_session() {
    let root = tempfile::tempdir().expect("tempdir");
    let mut engine = open_engine(&root);
    let target_id = session_id("s-device-standard");
    let device_id = DeviceId::new("device-standard-target").expect("device id");
    engine
        .create_session(new_session(
            target_id.as_str(),
            &engine.sessions_directory.clone(),
        ))
        .expect("create standard session");
    engine
        .register_paired_device(NewPairedDevice {
            device_id: device_id.clone(),
            display_name: "普通会话终端".to_owned(),
            public_key: DevicePublicKey::new([9; 32]),
            paired_at_ms: 2_000,
            assistant_id: None,
        })
        .expect("register device");

    let accepted = engine
        .accept_and_claim_input(
            NewStoredInput {
                feedback_answer: None,
                agent_shell_target: None,
                input_id: InputId::new("input-device-standard").expect("input id"),
                session_id: target_id,
                idempotency_key: Some(
                    IdempotencyKey::new("device-standard-input").expect("idempotency key"),
                ),
                agent_variant: assistant_protocol::AgentVariant::Build,
                origin: InputOrigin::User,
                goal_binding: None,
                cross_session: None,
                channel_source: Some(InputChannelSource::Device(DeviceInputSource {
                    device_id,
                    client_input_id: "client-device-standard".to_owned(),
                    modality: InputModality::Text,
                    requested_output: OutputPreference::Text,
                })),
                skill_activation: None,
                mcp_selection: None,
                message: raw_user_message("message-device-standard", "设备输入普通会话"),
                new_goal: None,
                resumed_goal: None,
                generated_title: None,
                accepted_at_ms: 2_100,
            },
            run_id("run-device-standard"),
            assistant_protocol::ApprovalMode::Ask,
        )
        .expect("accept device input for standard session");

    assert!(accepted_input(&accepted).channel_source.is_some());
    assert_eq!(accepted_control(&accepted).1.status, RunStatus::Accepted);
}

#[test]
fn repeated_version_alignment_preserves_session_run_and_child_rows() {
    let root = tempfile::tempdir().expect("tempdir");
    let mut engine = open_engine(&root);
    seed_session_and_run(&mut engine, "s-schema-child", "r-schema-child");
    let before: (i64, i64) = engine
        .connection
        .query_row(
            "SELECT (SELECT COUNT(*) FROM sessions), (SELECT COUNT(*) FROM runs)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("count legacy rows");

    drop(engine);
    drop(open_engine(&root));
    let engine = open_engine(&root);

    let after: (i64, i64, i64) = engine
        .connection
        .query_row(
            "SELECT (SELECT COUNT(*) FROM sessions), (SELECT COUNT(*) FROM runs),
                    (SELECT COUNT(*) FROM child_tasks)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .expect("count rows after compatible schema initialization");
    assert_eq!((after.0, after.1), before);
    assert_eq!(after.2, 0);
}

#[test]
fn work_plan_migration_cas_idempotency_restart_and_clear_are_durable() {
    let root = tempfile::tempdir().expect("tempdir");
    let session = session_id("s-work-plan-durable");
    let mut engine = open_engine(&root);
    let sessions_directory = engine.sessions_directory.clone();
    engine
        .create_session(new_session(session.as_str(), &sessions_directory))
        .expect("create session");
    let first_result = engine
        .mutate_work_plan(WorkPlanMutation {
            session_id: session.clone(),
            expected_revision: 0,
            operation_id: "call-work-plan-1".to_owned(),
            objective: "ship M1".to_owned(),
            items: vec![StoredWorkPlanItem {
                id: TodoItemId::new("todo-work-plan-1").expect("todo id"),
                text: "persist plan".to_owned(),
                status: StoredTodoItemStatus::InProgress,
            }],
            updated_at_ms: 2_000,
        })
        .expect("create work plan");
    assert!(!first_result.cleared);
    let first = first_result.plan;
    assert_eq!(first.revision, 1);

    let duplicate = engine
        .mutate_work_plan(WorkPlanMutation {
            session_id: session.clone(),
            expected_revision: 0,
            operation_id: "call-work-plan-1".to_owned(),
            objective: "ignored duplicate payload".to_owned(),
            items: Vec::new(),
            updated_at_ms: 3_000,
        })
        .expect("duplicate operation returns first result");
    assert!(!duplicate.cleared);
    assert_eq!(duplicate.plan, first);
    let conflict = engine
        .mutate_work_plan(WorkPlanMutation {
            session_id: session.clone(),
            expected_revision: 0,
            operation_id: "call-work-plan-2".to_owned(),
            objective: "stale update".to_owned(),
            items: Vec::new(),
            updated_at_ms: 3_000,
        })
        .expect_err("stale revision must conflict");
    assert_eq!(conflict.kind(), StoreErrorKind::Conflict);
    drop(engine);

    let mut reopened = open_engine(&root);
    let recovered = reopened.load_runtime().expect("recover runtime");
    assert_eq!(recovered.work_plans, vec![first.clone()]);
    reopened
        .clear_work_plan(WorkPlanClear {
            session_id: session.clone(),
            expected_revision: 1,
        })
        .expect("clear plan");
    assert!(
        reopened
            .load_work_plan(&session)
            .expect("load cleared plan")
            .is_none()
    );
    reopened
        .clear_work_plan(WorkPlanClear {
            session_id: session,
            expected_revision: 0,
        })
        .expect("empty clear is idempotent");
}

#[test]
fn completed_or_empty_work_plan_is_atomically_cleared_with_a_durable_operation_receipt() {
    let root = tempfile::tempdir().expect("tempdir");
    let session = session_id("s-work-plan-completed");
    let mut engine = open_engine(&root);
    let sessions_directory = engine.sessions_directory.clone();
    engine
        .create_session(new_session(session.as_str(), &sessions_directory))
        .expect("create session");
    let initial = engine
        .mutate_work_plan(WorkPlanMutation {
            session_id: session.clone(),
            expected_revision: 0,
            operation_id: "call-work-plan-start".to_owned(),
            objective: "ship completion".to_owned(),
            items: vec![StoredWorkPlanItem {
                id: TodoItemId::new("todo-work-plan-complete").expect("todo id"),
                text: "finish verification".to_owned(),
                status: StoredTodoItemStatus::InProgress,
            }],
            updated_at_ms: 2_000,
        })
        .expect("create work plan");
    let completed_mutation = WorkPlanMutation {
        session_id: session.clone(),
        expected_revision: initial.plan.revision,
        operation_id: "call-work-plan-complete".to_owned(),
        objective: initial.plan.objective.clone(),
        items: vec![StoredWorkPlanItem {
            id: initial.plan.items[0].id.clone(),
            text: initial.plan.items[0].text.clone(),
            status: StoredTodoItemStatus::Completed,
        }],
        updated_at_ms: 3_000,
    };
    let completed = engine
        .mutate_work_plan(completed_mutation.clone())
        .expect("complete work plan");
    assert!(completed.cleared);
    assert_eq!(completed.plan.revision, 2);
    assert!(
        engine
            .load_work_plan(&session)
            .expect("load plan")
            .is_none()
    );
    drop(engine);

    let mut reopened = open_engine(&root);
    assert!(
        reopened
            .load_runtime()
            .expect("recover runtime")
            .work_plans
            .is_empty()
    );
    let duplicate = reopened
        .mutate_work_plan(completed_mutation)
        .expect("replay completed operation");
    assert_eq!(duplicate, completed);
    let replacement = reopened
        .mutate_work_plan(WorkPlanMutation {
            session_id: session.clone(),
            expected_revision: 0,
            operation_id: "call-work-plan-restart".to_owned(),
            objective: "next plan".to_owned(),
            items: vec![StoredWorkPlanItem {
                id: TodoItemId::new("todo-work-plan-next").expect("todo id"),
                text: "start next task".to_owned(),
                status: StoredTodoItemStatus::Pending,
            }],
            updated_at_ms: 4_000,
        })
        .expect("create next work plan");
    assert!(!replacement.cleared);
    assert_eq!(replacement.plan.revision, 1);
    let empty = reopened
        .mutate_work_plan(WorkPlanMutation {
            session_id: session.clone(),
            expected_revision: replacement.plan.revision,
            operation_id: "call-work-plan-empty".to_owned(),
            objective: replacement.plan.objective,
            items: Vec::new(),
            updated_at_ms: 5_000,
        })
        .expect("clear work plan with an empty item list");
    assert!(empty.cleared);
    assert!(
        reopened
            .load_work_plan(&session)
            .expect("load empty-cleared plan")
            .is_none()
    );
}

#[test]
fn first_goal_input_goal_and_run_are_atomic_and_idempotent() {
    let root = tempfile::tempdir().expect("tempdir");
    let mut engine = open_engine(&root);
    let session_id = session_id("s-goal-first-input");
    engine
        .create_session(new_session(
            session_id.as_str(),
            &engine.sessions_directory.clone(),
        ))
        .expect("create session");
    let text = TextPart {
        id: PartId::new("goal-objective-text").expect("part id"),
        text: "ship the Goal".to_owned(),
    };
    let objective_part = StoredGoalObjectivePart::Text(text.clone());
    let objective_hash = format!(
        "sha256-v1:{:x}",
        Sha256::digest(
            serde_json::to_vec(&vec![objective_part.clone()]).expect("encode objective")
        )
    );
    let message = UserMessage {
        id: MessageId::new("goal-first-message").expect("message id"),
        origin: UserMessageOrigin::User,
        transcript_visibility: TranscriptVisibility::Visible,
        parts: vec![
            UserPart::Text(text),
            UserPart::Injected(TextPart {
                id: PartId::new("goal-start-context").expect("part id"),
                text: "GOAL_START_INJECTION_V1".to_owned(),
            }),
        ],
    };
    let goal_id = GoalId::new("goal-first").expect("goal id");
    let goal = StoredGoal {
        goal_id: goal_id.clone(),
        session_id: session_id.clone(),
        objective: StoredGoalObjective {
            source_message_id: message.id.clone(),
            payload: vec![objective_part],
            payload_hash: objective_hash,
        },
        mcp_server_key: None,
        state: StoredGoalState::Running,
        pause_reason: None,
        generation: 1,
        turn: 1,
        budget: StoredGoalBudget {
            max_runs: 20,
            max_total_tokens: 500_000,
            max_consecutive_failures: 3,
            used_runs: 0,
            used_total_tokens: 0,
            usage_complete: true,
        },
        consecutive_failures: 0,
        created_at_ms: 2_000,
        updated_at_ms: 2_000,
        completed_at_ms: None,
    };
    let input = NewStoredInput {
        feedback_answer: None,
        agent_shell_target: None,
        input_id: InputId::new("input-goal-first").expect("input id"),
        session_id: session_id.clone(),
        idempotency_key: Some(IdempotencyKey::new("goal-first-key").expect("key")),
        agent_variant: assistant_protocol::AgentVariant::Build,
        origin: InputOrigin::User,
        goal_binding: Some(GoalInputBinding {
            goal_id: goal_id.clone(),
            generation: 1,
            turn: 1,
            reply_route: None,
        }),
        cross_session: None,
        channel_source: Some(desktop_channel_source()),
        skill_activation: None,
        mcp_selection: None,
        message: message.clone(),
        new_goal: Some(goal.clone()),
        resumed_goal: None,
        generated_title: None,
        accepted_at_ms: 2_000,
    };
    let accepted = engine
        .accept_input(input.clone())
        .expect("accept Goal input");
    assert!(!accepted.is_duplicate());
    let duplicate = engine
        .accept_input(NewStoredInput {
            feedback_answer: None,
            agent_shell_target: None,
            input_id: InputId::new("input-goal-duplicate").expect("input id"),
            ..input.clone()
        })
        .expect("idempotent duplicate");
    assert!(duplicate.is_duplicate());
    assert_eq!(
        accepted_input(&duplicate).input_id,
        accepted_input(&accepted).input_id
    );
    assert!(duplicate.run_id().is_none());
    assert!(accepted.run_id().is_none());

    let rejected = engine.accept_input(NewStoredInput {
        feedback_answer: None,
        agent_shell_target: None,
        input_id: InputId::new("input-second-goal").expect("input id"),
        idempotency_key: None,
        ..input
    });
    assert!(rejected.is_err());
    assert_eq!(engine.load_inputs().expect("load inputs").len(), 1);
    assert_eq!(engine.load_runs().expect("load runs").len(), 0);
    assert_eq!(engine.load_all_goals().expect("load goals"), vec![goal]);
    engine
        .connection
        .execute(
            "UPDATE inputs SET origin = 'runtime' WHERE input_id = ?1",
            [accepted_input(&accepted).input_id.as_str()],
        )
        .expect("corrupt input origin");
    assert!(
        engine.load_inputs().is_err(),
        "an illegal persisted origin/message combination must fail closed"
    );
}

#[test]
fn goal_run_continuation_updates_budget_without_creating_input_or_run() {
    exercise_goal_run_continuation_and_resume(false);
}

fn exercise_goal_run_continuation_and_resume(resume_on_claim: bool) {
    let root = tempfile::tempdir().expect("tempdir");
    let mut engine = open_engine(&root);
    let sessions_directory = engine.sessions_directory.clone();
    let session = session_id("s-goal-settlement");
    engine
        .create_session(new_session(session.as_str(), &sessions_directory))
        .expect("create session");
    let objective_part = StoredGoalObjectivePart::Text(TextPart {
        id: PartId::new("goal-settlement-objective").expect("part id"),
        text: "finish release".to_owned(),
    });
    let objective_hash = format!(
        "sha256-v1:{:x}",
        Sha256::digest(
            serde_json::to_vec(&vec![objective_part.clone()]).expect("encode objective")
        )
    );
    let first_message = UserMessage {
        id: MessageId::new("goal-settlement-user").expect("message id"),
        origin: UserMessageOrigin::User,
        transcript_visibility: TranscriptVisibility::Visible,
        parts: vec![UserPart::Text(TextPart {
            id: PartId::new("goal-settlement-user-text").expect("part id"),
            text: "finish release".to_owned(),
        })],
    };
    let goal_id = GoalId::new("goal-settlement").expect("goal id");
    let goal = StoredGoal {
        goal_id: goal_id.clone(),
        session_id: session.clone(),
        objective: StoredGoalObjective {
            source_message_id: first_message.id.clone(),
            payload: vec![objective_part],
            payload_hash: objective_hash,
        },
        mcp_server_key: None,
        state: StoredGoalState::Running,
        pause_reason: None,
        generation: 1,
        turn: 1,
        budget: StoredGoalBudget {
            max_runs: 20,
            max_total_tokens: 500_000,
            max_consecutive_failures: 3,
            used_runs: 0,
            used_total_tokens: 0,
            usage_complete: true,
        },
        consecutive_failures: 0,
        created_at_ms: 2_000,
        updated_at_ms: 2_000,
        completed_at_ms: None,
    };
    let first = engine
        .accept_and_claim_input(
            NewStoredInput {
                feedback_answer: None,
                agent_shell_target: None,
                input_id: InputId::new("input-goal-settlement").expect("input id"),
                session_id: session.clone(),
                idempotency_key: None,
                agent_variant: assistant_protocol::AgentVariant::Build,
                origin: InputOrigin::User,
                goal_binding: Some(GoalInputBinding {
                    goal_id: goal_id.clone(),
                    generation: 1,
                    turn: 1,
                    reply_route: None,
                }),
                cross_session: None,
                channel_source: Some(desktop_channel_source()),
                skill_activation: None,
                mcp_selection: None,
                message: first_message,
                new_goal: Some(goal.clone()),
                resumed_goal: None,
                generated_title: None,
                accepted_at_ms: 2_000,
            },
            RunId::new("run-goal-settlement").expect("run id"),
            assistant_protocol::ApprovalMode::Ask,
        )
        .expect("accept first Goal input");
    engine
        .commit_user_message(UserMessageCommit {
            context_management_mode: agent_model::ContextManagementMode::LocalSummary,
            shell: None,
            operation_id: "start-goal-settlement".to_owned(),
            input_id: first.input_id().clone(),
            run_id: accepted_control(&first).1.run_id.clone(),
            session_id: session.clone(),
            message: accepted_input(&first).queued_message.clone(),
            reasoning_effort: None,
            created_at_ms: 2_100,
        })
        .expect("start first Goal Run");
    let mut updated_goal = goal.clone();
    updated_goal.turn = 2;
    updated_goal.budget.used_runs = 1;
    updated_goal.budget.used_total_tokens = 50;
    updated_goal.updated_at_ms = 3_000;
    let continuation_message = UserMessage {
        id: MessageId::new("goal-continuation-message").expect("message id"),
        origin: UserMessageOrigin::Runtime,
        transcript_visibility: TranscriptVisibility::Hidden,
        parts: vec![UserPart::Injected(TextPart {
            id: PartId::new("goal-continuation-context").expect("part id"),
            text: "GOAL_CONTINUATION_V1".to_owned(),
        })],
    };
    assert!(
        engine
            .commit_run_continuation(assistant_runtime::StoredRunContinuation {
                operation_id: "reject-invalid-goal-continuation".to_owned(),
                run_id: accepted_control(&first).1.run_id.clone(),
                session_id: session.clone(),
                messages: vec![
                    assistant_message("invalid-goal-answer", "must roll back"),
                    ConversationMessage::User(continuation_message.clone()),
                ],
                message_step: 1,
                goal_effect: Some(StoredGoalSettlementEffect::Progress {
                    expected_goal_id: goal_id.clone(),
                    expected_generation: 2,
                    goal: updated_goal.clone(),
                }),
                committed_at_ms: 3_000,
            })
            .is_err()
    );
    assert_eq!(
        engine.load_runs().expect("Runs after rejected settlement")[0].status,
        RunStatus::Running
    );
    assert_eq!(
        engine.load_all_goals().expect("Goal after rollback"),
        vec![goal.clone()]
    );
    assert_eq!(
        engine.load_inputs().expect("inputs after rollback").len(),
        1
    );
    assert_eq!(
        engine
            .load_conversation(&session)
            .expect("conversation after rollback")
            .messages
            .len(),
        1
    );
    let result = engine
        .commit_run_continuation(assistant_runtime::StoredRunContinuation {
            operation_id: "settle-goal-and-continue".to_owned(),
            run_id: accepted_control(&first).1.run_id.clone(),
            session_id: session.clone(),
            messages: vec![
                assistant_message("goal-settlement-answer", "progress"),
                ConversationMessage::User(continuation_message),
            ],
            message_step: 1,
            goal_effect: Some(StoredGoalSettlementEffect::Progress {
                expected_goal_id: goal_id,
                expected_generation: 1,
                goal: updated_goal.clone(),
            }),
            committed_at_ms: 3_000,
        })
        .expect("commit Goal progress inside the active Run");
    assert_eq!(result.goal, Some(updated_goal.clone()));
    assert_eq!(
        engine.load_all_goals().expect("load Goal"),
        vec![updated_goal.clone()]
    );
    assert_eq!(engine.load_inputs().expect("load inputs").len(), 1);
    let runs = engine.load_runs().expect("load runs");
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].run_id, accepted_control(&first).1.run_id);
    assert_eq!(runs[0].status, RunStatus::Running);
    let held_message = raw_user_message("goal-resume-user", "use stable channel");
    let held = engine
        .accept_input(NewStoredInput {
            feedback_answer: None,
            agent_shell_target: None,
            input_id: InputId::new("input-goal-resume").expect("input id"),
            session_id: session.clone(),
            idempotency_key: None,
            agent_variant: assistant_protocol::AgentVariant::Build,
            origin: InputOrigin::User,
            goal_binding: None,
            cross_session: None,
            channel_source: Some(desktop_channel_source()),
            skill_activation: None,
            mcp_selection: None,
            message: held_message.clone(),
            new_goal: None,
            resumed_goal: None,
            generated_title: None,
            accepted_at_ms: 3_500,
        })
        .expect("hold user guidance");

    let mut stopped_goal = updated_goal.clone();
    stopped_goal.state = StoredGoalState::Paused;
    stopped_goal.pause_reason = Some(StoredGoalPauseReason::UserStopped);
    stopped_goal.generation = 2;
    stopped_goal.updated_at_ms = 4_000;
    let stopped = engine
        .stop_goal(GoalStop {
            session_id: session.clone(),
            goal_id: updated_goal.goal_id.clone(),
            expected_generation: 1,
            stopped_goal: stopped_goal.clone(),
        })
        .expect("stop Goal");
    assert!(stopped.removed_input_ids.is_empty());
    assert_eq!(
        stopped.cancelling_run_id,
        Some(accepted_control(&first).1.run_id.clone())
    );
    assert_eq!(engine.load_inputs().expect("inputs after stop").len(), 2);
    engine
        .settle_run(StoredRunSettlement {
            message_step: None,
            operation_id: "cancel-stopped-goal-run".to_owned(),
            run_id: first.run_id().unwrap().clone(),
            session_id: session.clone(),
            status: RunStatus::Cancelled,
            cancel_requested: true,
            error: None,
            queued_user_message: None,
            messages: Vec::new(),
            goal_effect: None,
            proxy_report: None,
            finished_at_ms: 4_100,
        })
        .expect("settle stopped Goal Run");

    let mut resumed_goal = stopped_goal.clone();
    resumed_goal.state = StoredGoalState::Running;
    resumed_goal.pause_reason = None;
    resumed_goal.generation = 3;
    resumed_goal.turn = 3;
    resumed_goal.updated_at_ms = 5_000;
    let mut resume_message = held_message.clone();
    resume_message.parts.push(UserPart::Injected(TextPart {
        id: PartId::new("goal-resume-context").expect("part id"),
        text: "GOAL_RESUME_INJECTION_V1".to_owned(),
    }));
    let resumed_run_id = RunId::new("run-goal-resume").unwrap();
    let resume = assistant_runtime::GoalHeldInputResume {
        session_id: session.clone(),
        input_id: held.input_id().clone(),
        expected_goal_id: resumed_goal.goal_id.clone(),
        expected_generation: 2,
        resumed_goal: resumed_goal.clone(),
        message: resume_message.clone(),
        starts_goal: false,
        reply_route: None,
    };
    let input_id = resume.input_id.clone();
    if resume_on_claim {
        let run = stored_claim_fixture(accepted_input(&held), resumed_run_id.clone());
        engine
            .connection
            .execute_batch(
                "CREATE TRIGGER reject_goal_claim BEFORE INSERT ON runs
             BEGIN SELECT RAISE(ABORT, 'fixture rejected claim'); END;",
            )
            .unwrap();
        assert!(
            engine
                .claim_input(run.clone(), Some(resume.clone()))
                .is_err()
        );
        assert_eq!(engine.load_all_goals().unwrap(), vec![stopped_goal]);
        let inputs = engine.load_inputs().unwrap();
        assert_eq!(inputs.len(), 1);
        assert!(inputs[0].goal_binding.is_none());
        assert_eq!(inputs[0].queued_message.as_ref(), Some(&held_message));
        assert!(engine.load_runs().unwrap().is_empty());
        engine
            .connection
            .execute_batch("DROP TRIGGER reject_goal_claim")
            .unwrap();
        engine
            .claim_input(run.clone(), Some(resume.clone()))
            .unwrap();
        assert!(engine.claim_input(run, Some(resume.clone())).is_err());
        drop(engine);
        engine = open_engine(&root);
        assert_eq!(engine.load_all_goals().unwrap(), vec![resumed_goal.clone()]);
        let inputs = engine.load_inputs().unwrap();
        assert_eq!(inputs.len(), 1);
        assert_eq!(inputs[0].goal_binding, Some(resume.binding()));
        assert_eq!(inputs[0].queued_message.as_ref(), Some(&resume_message));
        let runs = engine.load_runs().unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].run_id, resumed_run_id);
        assert_eq!(runs[0].status, RunStatus::Accepted);
    } else {
        let resumed = engine.resume_goal_with_held_input(resume).unwrap();
        assert!(resumed.run.is_none());
        claim_stored_fixture(&mut engine, &resumed.input, resumed_run_id.clone());
    }
    engine
        .commit_user_message(UserMessageCommit {
            context_management_mode: agent_model::ContextManagementMode::LocalSummary,
            shell: None,
            operation_id: "start-goal-resume".to_owned(),
            input_id,
            run_id: resumed_run_id.clone(),
            session_id: session.clone(),
            message: Some(resume_message),
            reasoning_effort: None,
            created_at_ms: 5_100,
        })
        .expect("start resumed Goal Run");
    let mut completed_goal = resumed_goal;
    completed_goal.state = StoredGoalState::Completed;
    completed_goal.generation = 4;
    completed_goal.budget.used_runs = 2;
    completed_goal.updated_at_ms = 6_000;
    completed_goal.completed_at_ms = Some(6_000);
    let completed_result = engine
        .settle_run(StoredRunSettlement {
            message_step: None,
            operation_id: "complete-resumed-goal".to_owned(),
            run_id: resumed_run_id,
            session_id: session.clone(),
            status: RunStatus::Completed,
            cancel_requested: false,
            error: None,
            queued_user_message: None,
            messages: vec![assistant_message("goal-resume-answer", "done")],
            goal_effect: Some(StoredGoalSettlementEffect::Transition {
                expected_goal_id: completed_goal.goal_id.clone(),
                expected_generation: 3,
                goal: completed_goal.clone(),
                resume_required: false,
            }),
            proxy_report: None,
            finished_at_ms: 6_000,
        })
        .expect("complete resumed Goal");
    assert_eq!(completed_result.goal, Some(completed_goal));
    assert!(
        engine
            .load_all_goals()
            .expect("goals after completion")
            .is_empty()
    );
    assert!(engine.load_inputs().unwrap().is_empty());
    assert_eq!(
        engine
            .load_session_state(&session)
            .unwrap()
            .state
            .inputs
            .len(),
        2
    );
}

#[test]
fn running_goal_is_durably_paused_once_during_recovery() {
    let root = tempfile::tempdir().expect("tempdir");
    let mut engine = open_engine(&root);
    let sessions_directory = engine.sessions_directory.clone();
    let session = session_id("s-goal-recovery");
    engine
        .create_session(new_session(session.as_str(), &sessions_directory))
        .expect("create session");
    let payload = vec![StoredGoalObjectivePart::Text(TextPart {
        id: PartId::new("goal-objective-part").expect("part id"),
        text: "finish the release".to_owned(),
    })];
    let payload_json = serde_json::to_string(&payload).expect("encode payload");
    let objective_hash = format!(
        "sha256-v1:{:x}",
        Sha256::digest(serde_json::to_vec(&payload).expect("hash payload"))
    );
    engine
        .connection
        .execute(
            "INSERT INTO session_goals (
                goal_id, session_id, objective_message_id, objective_payload_json,
                objective_hash, state, pause_reason_json, generation, turn, max_runs,
                max_total_tokens, max_consecutive_failures, used_runs, used_total_tokens,
                usage_complete, consecutive_failures, created_at_ms, updated_at_ms,
                completed_at_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, 'running', NULL, 1, 1, 20, 500000, 3,
                       1, 100, 1, 0, 1000, 2000, NULL)",
            params![
                GoalId::new("goal-recovery").expect("goal id").as_str(),
                session.as_str(),
                "goal-source-message",
                payload_json,
                objective_hash,
            ],
        )
        .expect("seed running goal");
    engine
        .accept_and_claim_input(
            NewStoredInput {
                feedback_answer: None,
                agent_shell_target: None,
                input_id: InputId::new("input-recovery-continuation").expect("input id"),
                session_id: session.clone(),
                idempotency_key: None,
                agent_variant: assistant_protocol::AgentVariant::Build,
                origin: InputOrigin::Runtime,
                goal_binding: Some(GoalInputBinding {
                    goal_id: GoalId::new("goal-recovery").expect("goal id"),
                    generation: 1,
                    turn: 2,
                    reply_route: None,
                }),
                cross_session: None,
                channel_source: None,
                skill_activation: None,
                mcp_selection: None,
                message: UserMessage {
                    id: MessageId::new("recovery-continuation-message").expect("message id"),
                    origin: UserMessageOrigin::Runtime,
                    transcript_visibility: TranscriptVisibility::Hidden,
                    parts: vec![UserPart::Injected(TextPart {
                        id: PartId::new("recovery-continuation-context").expect("part id"),
                        text: "GOAL_CONTINUATION_V1".to_owned(),
                    })],
                },
                new_goal: None,
                resumed_goal: None,
                generated_title: None,
                accepted_at_ms: 2_500,
            },
            RunId::new("run-recovery-continuation").expect("run id"),
            assistant_protocol::ApprovalMode::Ask,
        )
        .expect("seed accepted continuation");

    let first = engine.load_runtime().expect("first recovery");
    assert_eq!(first.goals.len(), 1);
    assert_eq!(first.goals[0].state, StoredGoalState::Paused);
    assert_eq!(
        first.goals[0].pause_reason,
        Some(StoredGoalPauseReason::RecoveryRequired)
    );
    assert_eq!(first.goals[0].generation, 2);
    assert!(first.inputs.is_empty(), "stale continuation is removed");
    assert!(
        first.runs.is_empty(),
        "continuation Run is removed with Input"
    );

    let second = engine.load_runtime().expect("second recovery");
    assert_eq!(second.goals[0].generation, 2);
    let persisted: (String, String, i64) = engine
        .connection
        .query_row(
            "SELECT state, pause_reason_json, generation FROM session_goals WHERE session_id = ?1",
            [session.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .expect("persisted goal recovery state");
    assert_eq!(persisted.0, "paused");
    assert_eq!(persisted.2, 2);
    assert_eq!(
        serde_json::from_str::<StoredGoalPauseReason>(&persisted.1).expect("pause reason"),
        StoredGoalPauseReason::RecoveryRequired
    );
}

#[test]
fn work_plan_fork_is_independent_and_session_delete_cascades() {
    let root = tempfile::tempdir().expect("tempdir");
    let mut engine = open_engine(&root);
    let sessions_directory = engine.sessions_directory.clone();
    let source = session_id("s-work-plan-source");
    let target = session_id("s-work-plan-target");
    engine
        .create_session(new_session(source.as_str(), &sessions_directory))
        .expect("create source");
    let source_plan = engine
        .mutate_work_plan(WorkPlanMutation {
            session_id: source.clone(),
            expected_revision: 0,
            operation_id: "call-source-plan".to_owned(),
            objective: "source objective".to_owned(),
            items: vec![StoredWorkPlanItem {
                id: TodoItemId::new("todo-fork-1").expect("todo id"),
                text: "source item".to_owned(),
                status: StoredTodoItemStatus::Pending,
            }],
            updated_at_ms: 2_000,
        })
        .expect("create source plan")
        .plan;
    let forked = engine
        .fork_session(SessionFork {
            source_session_id: source.clone(),
            source_generation: 1,
            session: new_session(target.as_str(), &sessions_directory),
            conversation: ConversationSnapshot::default(),
            attachments: Vec::new(),
            tool_images: Vec::new(),
            skill_activations: Vec::new(),
            mcp_selections: Vec::new(),
            session_commands: Vec::new(),
            work_plan: Some(source_plan.clone()),
            goal: None,
        })
        .expect("fork with plan");
    let target_plan = forked.work_plan.expect("forked plan");
    assert_eq!(target_plan.revision, 1);
    assert_eq!(target_plan.objective, source_plan.objective);
    engine
        .mutate_work_plan(WorkPlanMutation {
            session_id: target.clone(),
            expected_revision: 1,
            operation_id: "call-target-plan".to_owned(),
            objective: "target objective".to_owned(),
            items: target_plan.items,
            updated_at_ms: 3_000,
        })
        .expect("update target plan");
    assert_eq!(
        engine
            .load_work_plan(&source)
            .expect("source plan")
            .expect("source exists")
            .objective,
        "source objective"
    );

    let impact = engine
        .inspect_session_deletion(&target)
        .expect("inspect target deletion");
    engine
        .delete_session(SessionDeletion {
            session_id: target.clone(),
            operation_id: "delete-work-plan-target".to_owned(),
            expected_impact: impact,
        })
        .expect("delete target");
    assert!(
        engine
            .load_work_plan(&target)
            .expect("query deleted plan")
            .is_none()
    );
}

#[test]
fn known_unversioned_storage_migrates_without_losing_existing_business_data() {
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    let source_id = session_id("s-v0142-source");
    let forked_id = session_id("s-v0142-fork");
    let child_session_id = session_id("s-v0142-child");
    let child_id = child_task_id("ct-v0142-child");
    let sessions_directory = engine.sessions_directory.clone();

    let source = engine
        .create_session(new_session(source_id.as_str(), &sessions_directory))
        .expect("create source session");
    commit_completed_turn(&mut engine, &source_id, "v0142-search-marker", 2_000);
    engine
        .rename_session(SessionTitleChange {
            session_id: source_id.clone(),
            title: "v0.14.2 archived session".to_owned(),
            changed_at_ms: 2_100,
        })
        .expect("rename source session");
    engine
        .set_session_pinned(SessionPinnedChange {
            session_id: source_id.clone(),
            is_pinned: true,
            changed_at_ms: 2_101,
        })
        .expect("pin source session");

    let attachment_bytes = b"v0.14.2 attachment payload";
    let attachment_name = "legacy-note.txt";
    let attachment_hash = crate::attachment_hash::digest_bytes(attachment_name, attachment_bytes);
    let staging = engine
        .upload_staging_directory
        .join("v0142-attachment.part");
    fs::write(&staging, attachment_bytes).expect("write attachment staging file");
    let attachment = engine
        .upload_attachment(NewAttachmentUpload {
            attachment_id: AttachmentId::new("a-v0142").expect("attachment id"),
            session_id: source_id.clone(),
            original_name: attachment_name.to_owned(),
            staging_path: staging.to_string_lossy().into_owned(),
            blob_hash: attachment_hash,
            size_bytes: attachment_bytes.len() as u64,
            media_type: None,
            created_at_ms: 2_102,
        })
        .expect("upload legacy attachment");

    let source_generation = engine
        .connection
        .query_row(
            "SELECT body_generation FROM sessions WHERE session_id = ?1",
            [source_id.as_str()],
            |row| row.get::<_, i64>(0),
        )
        .expect("source generation") as u64;
    let source_conversation = engine
        .load_conversation(&source_id)
        .expect("source conversation");
    engine
        .fork_session(SessionFork {
            source_session_id: source_id.clone(),
            source_generation,
            session: new_session(forked_id.as_str(), &sessions_directory),
            conversation: source_conversation.clone(),
            attachments: Vec::new(),
            tool_images: Vec::new(),
            skill_activations: Vec::new(),
            mcp_selections: Vec::new(),
            session_commands: Vec::new(),
            work_plan: None,
            goal: None,
        })
        .expect("fork legacy session");
    engine
        .set_session_archive(ArchiveChange {
            work_owner: None,
            contact_id: None,
            session_id: source_id.clone(),
            archived: true,
            changed_at_ms: 2_103,
        })
        .expect("archive source session");

    seed_session_and_run(&mut engine, child_session_id.as_str(), "r-v0142-child");
    // 父 Input 已提交的旧夹具也必须有可核验的 User 原文；不能靠迁移裁掉孤立身份掩盖缺失。
    engine
        .append_messages(AppendRequest {
            operation_id: "legacy-parent-user".into(),
            session_id: child_session_id.clone(),
            run_id: run_id("r-v0142-child"),
            messages: vec![ConversationMessage::User(raw_user_message(
                "user-r-v0142-child",
                "legacy child parent",
            ))],
            message_step: None,
            created_at_ms: 2103,
        })
        .unwrap();
    engine
        .commit_user_message(UserMessageCommit {
            operation_id: "legacy-parent-start".into(),
            session_id: child_session_id.clone(),
            input_id: InputId::new("input-r-v0142-child").unwrap(),
            run_id: run_id("r-v0142-child"),
            message: None,
            shell: None,
            reasoning_effort: None,
            context_management_mode: agent_model::ContextManagementMode::LocalSummary,
            created_at_ms: 2103,
        })
        .unwrap();
    engine
        .create_child_task(NewStoredChildTask {
            context_management_mode: agent_model::ContextManagementMode::LocalSummary,
            context_window_tokens: 8192,
            child_task_id: child_id.clone(),
            session_id: child_session_id.clone(),
            parent_run_id: run_id("r-v0142-child"),
            parent_tool_call_id: assistant_protocol::ToolCallId::new("delegate-v0142")
                .expect("tool call id"),
            title: "v0.14.2 child task".to_owned(),
            system_prompt: SystemPromptSnapshot::new(vec!["legacy child prompt".to_owned()]),
            agent_variant: assistant_protocol::AgentVariant::Build,
            created_at_ms: 2_104,
        })
        .expect("create legacy child task");
    engine
        .start_child_task(ChildTaskStart {
            operation_id: "start-v0142-child".to_owned(),
            child_task_id: child_id.clone(),
            session_id: child_session_id.clone(),
            message: raw_user_message("v0142-child-user", "legacy child marker"),
            started_at_ms: 2_105,
        })
        .expect("start legacy child task");

    let permission_path =
        Path::new(&source.environment.session_private_directory).join("permissions.json");
    let permission_bytes = fs::read(&permission_path).expect("read legacy permission document");

    // 构造当前迁移契约认可的无账本旧结构；缺失 persona 等业务表属于损坏库，不应自动补齐。
    let fixture_backup = root.path().join("before-legacy.sqlite3");
    engine
        .connection
        .backup("main", &fixture_backup, None)
        .expect("independent backup before legacy fixture conversion");
    let saved =
        Connection::open_with_flags(&fixture_backup, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .expect("read independent backup");
    for table in ["sessions", "inputs", "runs", "child_tasks", "attachments"] {
        let query = format!("SELECT COUNT(*) FROM {table}");
        assert_eq!(
            saved
                .query_row(&query, [], |row| row.get::<_, i64>(0))
                .unwrap(),
            engine
                .connection
                .query_row(&query, [], |row| row.get::<_, i64>(0))
                .unwrap()
        );
    }
    drop(saved);
    // 从可靠文件还原这个旧格式夹具所需的 Input 元数据；产品路径不执行反向写回。
    let historical_input = engine
        .load_session_state(&source_id)
        .unwrap()
        .state
        .inputs
        .into_iter()
        .next()
        .unwrap();
    engine
        .connection
        .execute(
            "INSERT INTO inputs(queue_order,input_id,session_id,idempotency_key,user_message_id,
            state,accepted_at_ms,agent_variant,origin,channel_source_json)
         VALUES(?1,?2,?3,?4,?5,'committed',?6,?7,?8,?9)",
            params![
                i64::try_from(historical_input.queue_order).unwrap(),
                historical_input.input_id.as_str(),
                source_id.as_str(),
                historical_input
                    .idempotency_key
                    .as_ref()
                    .map(IdempotencyKey::as_str),
                historical_input.user_message_id.as_str(),
                historical_input.accepted_at_ms,
                super::mode::agent_variant_value(historical_input.agent_variant),
                super::input_state::input_origin_value(historical_input.origin),
                historical_input
                    .channel_source
                    .as_ref()
                    .map(serde_json::to_string)
                    .transpose()
                    .unwrap(),
            ],
        )
        .unwrap();
    let legacy_inputs = engine.load_inputs().unwrap();
    for id in [&source_id, &forked_id, &child_session_id] {
        let directory = engine.session_directory(id).unwrap();
        downgrade_fixture_header(&body_path(
            &directory,
            engine.session_generation(id).unwrap(),
        ));
    }
    let child_generation = engine
        .child_generation(&child_session_id, &child_id)
        .unwrap();
    let child_path = engine
        .child_body(&child_session_id, &child_id, child_generation)
        .unwrap();
    downgrade_fixture_header(&child_path);
    let source_schema = include_str!("migrations/v0_25_1/schema.sql");
    let input_schema = source_schema
        .split("CREATE TABLE IF NOT EXISTS inputs (")
        .nth(1)
        .unwrap()
        .split("\n);\n")
        .next()
        .unwrap();
    let columns: Vec<String> = engine.connection.prepare("SELECT name FROM pragma_table_info('inputs') WHERE name!='agent_shell_target' ORDER BY cid").unwrap().query_map([], |row|row.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
    engine
        .connection
        .execute_batch("PRAGMA foreign_keys=OFF; BEGIN IMMEDIATE;")
        .unwrap();
    for input in legacy_inputs {
        engine.connection.execute(
            "UPDATE inputs SET user_message_id=?1,accepted_at_ms=?2,agent_variant=?3,origin=?4,channel_source_json=?5,cross_session_json=?6 WHERE input_id=?7",
            params![input.user_message_id.as_str(),input.accepted_at_ms,super::mode::agent_variant_value(input.agent_variant),super::input_state::input_origin_value(input.origin),input.channel_source.as_ref().map(serde_json::to_string).transpose().unwrap(),input.cross_session.as_ref().map(serde_json::to_string).transpose().unwrap(),input.input_id.as_str()],
        ).unwrap();
    }
    let column_names = columns.join(",");
    engine.connection.execute_batch(&format!("CREATE TABLE legacy_inputs ({input_schema}\n); INSERT INTO legacy_inputs({column_names}) SELECT {column_names} FROM inputs; DROP TABLE inputs; ALTER TABLE legacy_inputs RENAME TO inputs; COMMIT; PRAGMA foreign_keys=ON;")).unwrap();
    // 原发布布局的终态列仅在这个旧库夹具中存在；保留当前控制的共同列及全部引用。
    engine
        .connection
        .execute_batch("PRAGMA foreign_keys=OFF; BEGIN IMMEDIATE;")
        .unwrap();
    for table in ["runs", "child_tasks"] {
        let marker = format!("CREATE TABLE IF NOT EXISTS {table} (");
        let schema = source_schema
            .split(&marker)
            .nth(1)
            .unwrap()
            .split("\n);\n")
            .next()
            .unwrap();
        let legacy = format!("legacy_{table}");
        engine
            .connection
            .execute_batch(&format!("CREATE TABLE {legacy} ({schema}\n);"))
            .unwrap();
        let columns:Vec<String>=engine.connection.prepare("SELECT target.name FROM pragma_table_info(?1) target JOIN pragma_table_info(?2) current ON current.name=target.name ORDER BY target.cid").unwrap().query_map(params![legacy,table],|row|row.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
        let columns = columns.join(",");
        engine.connection.execute_batch(&format!("INSERT INTO {legacy}({columns}) SELECT {columns} FROM {table}; DROP TABLE {table}; ALTER TABLE {legacy} RENAME TO {table};")).unwrap();
    }
    engine
        .connection
        .execute_batch("COMMIT; PRAGMA foreign_keys=ON;")
        .unwrap();
    let ledger_sql: String = engine
        .connection
        .query_row(
            "SELECT sql FROM sqlite_master WHERE name='model_request_records'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let ledger_indexes: Vec<String> = engine.connection.prepare("SELECT sql FROM sqlite_master WHERE type='index' AND tbl_name='model_request_records' AND sql IS NOT NULL").unwrap().query_map([], |row| row.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
    let legacy_ledger_sql = ledger_sql
        .replacen("model_request_records", "legacy_request_records", 1)
        .replace("'context_compaction', ", "");
    engine.connection.execute_batch(&format!("BEGIN IMMEDIATE; {legacy_ledger_sql}; INSERT INTO legacy_request_records SELECT * FROM model_request_records; DROP TABLE model_request_records; ALTER TABLE legacy_request_records RENAME TO model_request_records; COMMIT;")).unwrap();
    for index in ledger_indexes {
        engine.connection.execute_batch(&index).unwrap();
    }
    engine
        .connection
        .execute_batch("ALTER TABLE model_request_records ADD COLUMN run_id TEXT")
        .unwrap();
    engine
        .connection
        .execute_batch(
            "BEGIN IMMEDIATE;
             CREATE TABLE run_message_refs (
                run_id TEXT NOT NULL REFERENCES runs(run_id) ON DELETE CASCADE,
                message_id TEXT NOT NULL,
                step INTEGER CHECK(step IS NULL OR step>0),
                PRIMARY KEY(run_id,message_id)
             );
             CREATE TABLE message_feedback (
                session_id TEXT NOT NULL REFERENCES sessions(session_id) ON DELETE CASCADE,
                message_id TEXT NOT NULL,
                feedback TEXT NOT NULL CHECK(feedback IN ('positive','negative')),
                changed_at_ms INTEGER NOT NULL,
                PRIMARY KEY(session_id,message_id)
             );
             DROP TABLE session_feedback;
             DROP TABLE model_fixed_configs;
             DROP TABLE model_settings;
             DROP TABLE providers;
             DROP TABLE conversation_usage_snapshots;
             DROP TABLE message_cards;
             DROP TABLE assistant_capability_backfill;
             DROP TABLE assistant_chat_deliveries;
             DROP TABLE assistant_memory_requests;
             DROP TABLE assistant_subscription_events;
             DROP TABLE assistant_subscriptions;
             DROP INDEX pinned_memories_contact;
             ALTER TABLE pinned_memories DROP COLUMN contact_id;
             DROP TABLE assistant_contacts;
             DROP TABLE assistant_channels;
             DROP TABLE assistant_file_imports;
             DROP TABLE assistant_collab_messages;
             DROP TABLE assistant_collab_chains;
             DROP TABLE assistant_chat_files;
             DROP TABLE assistant_chat_messages;
             DROP TABLE assistant_group_files;
             DROP TABLE assistant_group_messages;
             DROP TABLE assistant_group_members;
             DROP TABLE assistant_groups;
             DROP TABLE assistant_matters;
             DROP INDEX devices_assistant;
             ALTER TABLE devices DROP COLUMN assistant_id;
             DROP INDEX pinned_memories_assistant;
             ALTER TABLE pinned_memories DROP COLUMN assistant_id;
             DROP INDEX sessions_assistant_controller;
             DROP INDEX sessions_assistant;
             ALTER TABLE sessions DROP COLUMN contact_id;
             ALTER TABLE sessions DROP COLUMN assistant_id;
             DROP TABLE assistants;
             DROP TABLE controller_permission_grants;
             DROP TABLE controller_prompt;
             DROP TABLE schedule_deliveries;
             DROP TABLE schedule_executions;
             DROP TABLE schedules;
DROP INDEX workspaces_sort_order;
         DROP INDEX session_resources_workspace_order;
         DROP INDEX sessions_pin_order;
         DROP INDEX sessions_created_order;
         ALTER TABLE workspaces DROP COLUMN sort_order;
         ALTER TABLE workspaces DROP COLUMN created_by_assistant_id;
         ALTER TABLE session_resources DROP COLUMN sort_order;
         ALTER TABLE sessions DROP COLUMN pin_order;
         CREATE INDEX session_resources_workspace ON session_resources(workspace_id,session_id);
         DROP TABLE schema_migrations;
             DROP TABLE database_compatibility;
             DROP TABLE plugin_operations;
             DROP TABLE plugins;
             DROP TABLE custom_agents;
             DROP TABLE agent_shell_settings;
             ALTER TABLE sessions DROP COLUMN context_management_mode;
             ALTER TABLE sessions DROP COLUMN agent_shell_kind;
             ALTER TABLE sessions DROP COLUMN agent_shell_environment_json;
             ALTER TABLE sessions DROP COLUMN custom_agent_json;
             ALTER TABLE sessions DROP COLUMN server_history_key;
             ALTER TABLE sessions DROP COLUMN materialization_input_id;
             ALTER TABLE pending_tool_starts DROP COLUMN delegated_child_json;
             ALTER TABLE sessions DROP COLUMN model_id;
             ALTER TABLE sessions DROP COLUMN model_provider_instance_id;
             ALTER TABLE sessions DROP COLUMN model_source;
             ALTER TABLE sessions ADD COLUMN model_key TEXT NOT NULL DEFAULT 'discarded-old-model';
             COMMIT;",
        )
        .expect("construct known unversioned fixture");
    drop(engine);

    let mut reopened = open_engine(&root);
    let recovered = reopened.load_runtime().expect("recover migrated runtime");
    let source = recovered
        .sessions
        .iter()
        .find(|session| session.session_id == source_id)
        .expect("migrated source session");
    assert_eq!(source.title, "v0.14.2 archived session");
    assert_eq!(source.lifecycle, StoredSessionLifecycle::Archived);
    assert!(source.is_pinned);
    assert_eq!(
        reopened.load_conversation(&source_id).unwrap(),
        source_conversation
    );
    assert_eq!(
        reopened.load_conversation(&forked_id).unwrap(),
        source_conversation
    );
    assert!(recovered.child_tasks.is_empty());
    assert!(
        child_file_fact(&mut reopened, &child_session_id, &child_id)
            .context_window_tokens
            .is_none()
    );
    assert_eq!(
        reopened
            .load_child_conversation(&child_session_id, &child_id)
            .expect("migrated child conversation")
            .messages
            .len(),
        1
    );
    let migrated_attachment = recovered
        .attachments
        .iter()
        .find(|stored| stored.attachment_id == attachment.attachment_id)
        .expect("migrated attachment");
    assert_eq!(
        fs::read(&migrated_attachment.agent_readable_path).expect("read migrated attachment"),
        attachment_bytes
    );
    assert_eq!(
        fs::read(&permission_path).expect("read migrated permission document"),
        permission_bytes
    );

    let memory = reopened
        .load_memory_context()
        .expect("load migrated memory defaults");
    assert_eq!(memory.persona.revision, 0);
    assert!(!memory.persona.enabled);
    assert_eq!(memory.pinned_collection_revision, 0);
    assert!(memory.pinned_memories.is_empty());
    let search = reopened
        .search_conversations(ConversationSearchRequest {
            query: "v0142-search-marker".to_owned(),
            scope: ConversationSearchScope::Global,
            limit: 20,
        })
        .expect("rebuild recall index from migrated conversation");
    assert_eq!(search.hits.len(), 4);
    assert!(!search.partial);
    assert!(search.hits.iter().all(|hit| matches!(
        &hit.owner,
        ConversationOwner::MainSession { session_id }
            if session_id == &source_id || session_id == &forked_id
    )));
}

#[test]
fn child_task_body_is_independent_and_round_trips_all_reliable_steps() {
    let root = tempfile::tempdir().expect("tempdir");
    let mut engine = open_engine(&root);
    seed_session_and_run(&mut engine, "s-child", "r-child");
    let child_id = child_task_id("ct-child");
    let created = engine
        .create_child_task(NewStoredChildTask {
            context_management_mode: agent_model::ContextManagementMode::LocalSummary,
            context_window_tokens: 8192,
            child_task_id: child_id.clone(),
            session_id: session_id("s-child"),
            parent_run_id: run_id("r-child"),
            parent_tool_call_id: assistant_protocol::ToolCallId::new("delegate-call")
                .expect("parent tool call id"),
            title: "inspect storage".to_owned(),
            system_prompt: SystemPromptSnapshot::new(vec!["child prompt".to_owned()]),
            agent_variant: assistant_protocol::AgentVariant::Build,
            created_at_ms: 2_000,
        })
        .expect("create child task");
    assert_eq!(created.status, ChildTaskStatus::Accepted);
    let task_directory = child_task_directory(
        &engine
            .session_directory(&session_id("s-child"))
            .expect("session directory"),
        &child_id,
    );
    assert!(child_body_path(&task_directory, 1).is_file());

    engine
        .start_child_task(ChildTaskStart {
            operation_id: "start-child".to_owned(),
            child_task_id: child_id.clone(),
            session_id: session_id("s-child"),
            message: raw_user_message("child-user", "inspect"),
            started_at_ms: 2_100,
        })
        .expect("start child task");
    let ConversationMessage::Assistant(tool_assistant) = tool_exchange().remove(0) else {
        unreachable!("tool fixture starts with assistant")
    };
    engine
        .begin_child_tool_exchange(PendingChildToolExchange {
            step: 1,
            receipt: ExchangeReceipt::new("child-receipt").expect("receipt"),
            child_task_id: child_id.clone(),
            session_id: session_id("s-child"),
            assistant: tool_assistant,
            created_at_ms: 2_200,
        })
        .expect("begin child tool exchange");
    engine
        .mark_child_tool_execution_started(ChildToolExecutionStart {
            receipt: ExchangeReceipt::new("child-receipt").expect("receipt"),
            child_task_id: child_id.clone(),
            session_id: session_id("s-child"),
            call_id: assistant_protocol::ToolCallId::new("call-1").expect("call id"),
            started_at_ms: 2_300,
        })
        .expect("mark child tool started");
    engine
        .complete_child_tool_exchange(CompletedChildToolExchange {
            step: 1,
            operation_id: "complete-child-tool".to_owned(),
            receipt: ExchangeReceipt::new("child-receipt").expect("receipt"),
            child_task_id: child_id.clone(),
            session_id: session_id("s-child"),
            results: tool_results(),
            activation_message: None,
            skill_activations: Vec::new(),
            completed_at_ms: 2_400,
        })
        .expect("complete child tool exchange");
    engine
        .settle_child_task(StoredChildTaskSettlement {
            operation_id: "settle-child".to_owned(),
            child_task_id: child_id.clone(),
            session_id: session_id("s-child"),
            status: ChildTaskStatus::Completed,
            cancel_requested: false,
            error: None,
            messages: vec![assistant_message("child-final", "done")],
            final_message_id: Some(MessageId::new("child-final").expect("final id")),
            finished_at_ms: 2_500,
        })
        .expect("settle child task");

    assert_eq!(
        engine
            .load_child_conversation(&session_id("s-child"), &child_id)
            .expect("load child body")
            .messages
            .len(),
        4
    );
    assert!(
        engine
            .load_conversation(&session_id("s-child"))
            .expect("load parent body")
            .messages
            .is_empty()
    );
    drop(engine);

    let mut reopened = open_engine(&root);
    let recovered = reopened.load_runtime().expect("recover child task");
    assert!(recovered.child_tasks.is_empty());
    let child = child_file_fact(&mut reopened, &session_id("s-child"), &child_id);
    assert_eq!(child.status, Some(ChildTaskStatus::Completed));
    assert_eq!(child.message_count, 4);
    assert_eq!(recovered.sessions[0].message_count, 0);
    assert_eq!(
        reopened
            .load_child_conversation(&session_id("s-child"), &child_id)
            .expect("load recovered child body")
            .messages
            .len(),
        4
    );
}

#[test]
fn accepted_child_can_fail_before_its_initial_message_is_started() {
    let root = tempfile::tempdir().expect("tempdir");
    let mut engine = open_engine(&root);
    seed_session_and_run(&mut engine, "s-child-prestart", "r-child-prestart");
    let child_id = child_task_id("ct-child-prestart");
    engine
        .create_child_task(NewStoredChildTask {
            context_management_mode: agent_model::ContextManagementMode::LocalSummary,
            context_window_tokens: 8192,
            child_task_id: child_id.clone(),
            session_id: session_id("s-child-prestart"),
            parent_run_id: run_id("r-child-prestart"),
            parent_tool_call_id: assistant_protocol::ToolCallId::new("delegate-prestart")
                .expect("tool call id"),
            title: "prepare workspace".to_owned(),
            system_prompt: SystemPromptSnapshot::new(vec!["child".to_owned()]),
            agent_variant: assistant_protocol::AgentVariant::Build,
            created_at_ms: 2_000,
        })
        .expect("create accepted child");
    engine
        .request_child_task_cancellation(&session_id("s-child-prestart"), &child_id)
        .expect("record cancellation request");
    engine
        .settle_child_task(StoredChildTaskSettlement {
            operation_id: "settle-child-prestart".to_owned(),
            child_task_id: child_id.clone(),
            session_id: session_id("s-child-prestart"),
            status: ChildTaskStatus::Failed,
            cancel_requested: false,
            error: Some(assistant_protocol::RuntimeErrorInfo::new(
                assistant_protocol::RuntimeErrorCode::Internal,
                "child task workspace could not be prepared",
            )),
            messages: Vec::new(),
            final_message_id: None,
            finished_at_ms: 2_100,
        })
        .expect("settle accepted child as failed");

    let recovered = engine.load_runtime().expect("recover failed child");
    assert!(recovered.child_tasks.is_empty());
    let child = child_file_fact(&mut engine, &session_id("s-child-prestart"), &child_id);
    assert_eq!(child.status, Some(ChildTaskStatus::Failed));
    assert!(child.cancel_requested);
    assert_eq!(child.message_count, 0);
    assert!(
        engine
            .load_child_conversation(&session_id("s-child-prestart"), &child_id)
            .expect("empty child body")
            .messages
            .is_empty()
    );
}

#[test]
fn child_task_parent_and_read_ownership_reject_cross_session_access() {
    let root = tempfile::tempdir().expect("tempdir");
    let mut engine = open_engine(&root);
    seed_session_and_run(&mut engine, "s-owner", "r-owner");
    engine
        .create_session(new_session("s-other", &engine.sessions_directory))
        .expect("create second session");

    let error = engine
        .create_child_task(NewStoredChildTask {
            context_management_mode: agent_model::ContextManagementMode::LocalSummary,
            context_window_tokens: 8192,
            child_task_id: child_task_id("ct-wrong-owner"),
            session_id: session_id("s-other"),
            parent_run_id: run_id("r-owner"),
            parent_tool_call_id: assistant_protocol::ToolCallId::new("delegate-wrong")
                .expect("tool call id"),
            title: "wrong owner".to_owned(),
            system_prompt: SystemPromptSnapshot::new(vec!["child".to_owned()]),
            agent_variant: assistant_protocol::AgentVariant::Build,
            created_at_ms: 2_000,
        })
        .expect_err("cross-session parent must be rejected");
    assert_eq!(error.kind(), StoreErrorKind::Conflict);

    let child_id = child_task_id("ct-owner");
    engine
        .create_child_task(NewStoredChildTask {
            context_management_mode: agent_model::ContextManagementMode::LocalSummary,
            context_window_tokens: 8192,
            child_task_id: child_id.clone(),
            session_id: session_id("s-owner"),
            parent_run_id: run_id("r-owner"),
            parent_tool_call_id: assistant_protocol::ToolCallId::new("delegate-owner")
                .expect("tool call id"),
            title: "owned".to_owned(),
            system_prompt: SystemPromptSnapshot::new(vec!["child".to_owned()]),
            agent_variant: assistant_protocol::AgentVariant::Build,
            created_at_ms: 2_000,
        })
        .expect("create owned child");
    assert_eq!(
        engine
            .load_child_conversation(&session_id("s-other"), &child_id)
            .expect_err("cross-session child read must fail")
            .kind(),
        StoreErrorKind::Conflict
    );
}

#[test]
fn startup_repairs_started_child_tool_exchange_inside_the_child_body_only() {
    let root = tempfile::tempdir().expect("tempdir");
    let mut engine = open_engine(&root);
    seed_session_and_run(&mut engine, "s-child-recovery", "r-child-recovery");
    let child_id = child_task_id("ct-child-recovery");
    engine
        .create_child_task(NewStoredChildTask {
            context_management_mode: agent_model::ContextManagementMode::LocalSummary,
            context_window_tokens: 8192,
            child_task_id: child_id.clone(),
            session_id: session_id("s-child-recovery"),
            parent_run_id: run_id("r-child-recovery"),
            parent_tool_call_id: assistant_protocol::ToolCallId::new("delegate-recovery")
                .expect("tool call id"),
            title: "recover pending tool".to_owned(),
            system_prompt: SystemPromptSnapshot::new(vec!["child".to_owned()]),
            agent_variant: assistant_protocol::AgentVariant::Build,
            created_at_ms: 2_000,
        })
        .expect("create child");
    engine
        .start_child_task(ChildTaskStart {
            operation_id: "start-child-recovery".to_owned(),
            child_task_id: child_id.clone(),
            session_id: session_id("s-child-recovery"),
            message: raw_user_message("child-recovery-user", "inspect"),
            started_at_ms: 2_100,
        })
        .expect("start child");
    let ConversationMessage::Assistant(assistant) = tool_exchange().remove(0) else {
        unreachable!("tool fixture starts with assistant")
    };
    engine
        .begin_child_tool_exchange(PendingChildToolExchange {
            step: 1,
            receipt: ExchangeReceipt::new("child-recovery-receipt").expect("receipt"),
            child_task_id: child_id.clone(),
            session_id: session_id("s-child-recovery"),
            assistant,
            created_at_ms: 2_200,
        })
        .expect("begin child exchange");
    engine
        .mark_child_tool_execution_started(ChildToolExecutionStart {
            receipt: ExchangeReceipt::new("child-recovery-receipt").expect("receipt"),
            child_task_id: child_id.clone(),
            session_id: session_id("s-child-recovery"),
            call_id: assistant_protocol::ToolCallId::new("call-1").expect("call id"),
            started_at_ms: 2_300,
        })
        .expect("mark child tool started");
    drop(engine);

    let mut reopened = open_engine(&root);
    let recovered = reopened.load_runtime().expect("repair child exchange");
    assert!(recovered.child_tasks.is_empty());
    let child = child_file_fact(&mut reopened, &session_id("s-child-recovery"), &child_id);
    assert_eq!(child.message_count, 3);
    assert_eq!(child.context_window_tokens, Some(8192));
    let conversation = reopened
        .load_child_conversation(&session_id("s-child-recovery"), &child_id)
        .expect("load repaired child conversation");
    assert_eq!(conversation.messages.len(), 3);
    let ConversationMessage::Tool(result) = &conversation.messages[2] else {
        panic!("repaired child exchange must end with a tool result")
    };
    assert_eq!(
        result.result.content,
        ToolResultContent::text("runtime restarted; tool execution outcome is unknown".to_owned())
    );
    assert!(
        reopened
            .load_conversation(&session_id("s-child-recovery"))
            .expect("load parent conversation")
            .messages
            .is_empty()
    );
    assert_eq!(
        reopened
            .connection
            .query_row(
                "SELECT COUNT(*) FROM child_pending_tool_exchanges",
                [],
                |row| row.get::<_, i64>(0)
            )
            .expect("count child pending exchanges"),
        0
    );
}

/// 助理登记已有目录时不改主人的记录，也不恢复已移除的；删除助理后项目保留、创建者清空。
#[test]
fn assistant_workspaces_keep_existing_records_and_survive_assistant_deletion() {
    let (home, mut engine) = contact_memory_engine("v0372-workspace-creator-");
    let assistant_id = assistant_protocol::AssistantId::new("a").unwrap();
    let directory = home.path().parent().unwrap().to_str().unwrap().to_owned();
    let registration = |id: &str, label: &str, primary: Option<&String>, by_assistant: bool| {
        NewWorkspaceRegistration {
            workspace_id: workspace_id(id),
            label: label.to_owned(),
            requested_primary_directory: primary.cloned(),
            requested_additional_directories: Vec::new(),
            changed_at_ms: 100,
            created_by: by_assistant.then(|| assistant_id.clone()),
        }
    };
    let own = engine
        .register_workspace(registration("w-own", "方屿", None, true))
        .unwrap();
    assert_eq!(own.created_by.as_ref(), Some(&assistant_id));
    let owner = engine
        .register_workspace(registration("w-owner", "主人的", Some(&directory), false))
        .unwrap();
    assert_eq!(
        engine
            .register_workspace(registration("w-again", "改名", Some(&directory), true))
            .unwrap(),
        owner
    );
    let removed = engine
        .remove_workspace(assistant_runtime::WorkspaceRemoval {
            workspace_id: owner.workspace_id.clone(),
            changed_at_ms: 101,
        })
        .unwrap();
    assert_eq!(
        engine
            .register_workspace(registration("w-again", "恢复", Some(&directory), true))
            .unwrap(),
        removed
    );

    engine
        .mark_assistant_deleting(assistant_id.clone(), 5)
        .unwrap();
    engine.finish_assistant_deletion(assistant_id).unwrap();
    let kept = engine.get_workspace(&own.workspace_id).unwrap();
    assert_eq!((kept.label.as_str(), kept.created_by), ("方屿", None));
}

/// 闲置候选只含活动的工作会话，按最近活动升序翻页；协作、定时、已归档和删除中助理的会话不在其中。
#[test]
fn idle_work_sessions_page_by_activity_and_skip_other_sessions() {
    let (_home, mut engine) = contact_memory_engine("v0372-idle-work-");
    engine
        .connection
        .execute_batch(
            "INSERT INTO sessions(session_id,title,system_prompt_json,skill_catalog_json,lifecycle,archived_at_ms,body_generation,message_count,created_at_ms,updated_at_ms,role,assistant_id,contact_id)
             VALUES('work_2','t','[]','[]','active',NULL,1,0,1,20,'standard','a',NULL),
                   ('work_1','t','[]','[]','active',NULL,1,0,1,20,'standard','a','c1'),
                   ('work_0','t','[]','[]','active',NULL,1,0,1,10,'standard','a',NULL),
                   ('work_new','t','[]','[]','active',NULL,1,0,1,30,'standard','a',NULL),
                   ('work_archived','t','[]','[]','archived',5,1,0,1,10,'standard','a',NULL),
                   ('work_deleting','t','[]','[]','active',NULL,1,0,1,10,'standard','b',NULL),
                   ('schedule_run','t','[]','[]','active',NULL,1,0,1,10,'standard','a',NULL),
                   ('work_plain','t','[]','[]','active',NULL,1,0,1,10,'standard',NULL,NULL);",
        )
        .unwrap();
    engine
        .mark_assistant_deleting(assistant_protocol::AssistantId::new("b").unwrap(), 5)
        .unwrap();
    let page = |after| {
        engine
            .idle_work_sessions(assistant_runtime::IdleWorkSessionQuery {
                updated_before_ms: 30,
                after,
                limit: 2,
            })
            .unwrap()
    };
    let ids = |rows: &[assistant_runtime::IdleWorkSession]| {
        rows.iter()
            .map(|row| row.session_id.to_string())
            .collect::<Vec<_>>()
    };
    let first = page(None);
    assert_eq!(ids(&first), ["work_0", "work_1"]);
    let second = page(first.last().cloned());
    assert_eq!(ids(&second), ["work_2"]);
    assert!(page(second.last().cloned()).is_empty());
}

#[test]
fn workspaces_without_user_directories_are_distinct_and_restore_by_id() {
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    let first = engine
        .register_workspace(NewWorkspaceRegistration {
            workspace_id: workspace_id("w-private-first"),
            label: "private".to_owned(),
            requested_primary_directory: None,
            requested_additional_directories: Vec::new(),
            changed_at_ms: 100,
            created_by: None,
        })
        .expect("register first private workspace");
    let second = engine
        .register_workspace(NewWorkspaceRegistration {
            workspace_id: workspace_id("w-private-second"),
            label: "private".to_owned(),
            requested_primary_directory: None,
            requested_additional_directories: Vec::new(),
            changed_at_ms: 101,
            created_by: None,
        })
        .expect("register second private workspace");
    assert_ne!(first.workspace_id, second.workspace_id);
    assert_eq!(first.user_directory, None);
    assert_eq!(second.user_directory, None);
    assert!(Path::new(&first.agent_directory).is_dir());
    assert!(Path::new(&second.agent_directory).is_dir());

    let removed = engine
        .remove_workspace(WorkspaceRemoval {
            workspace_id: first.workspace_id.clone(),
            changed_at_ms: 200,
        })
        .expect("remove private workspace");
    assert_eq!(removed.lifecycle, StoredWorkspaceLifecycle::Removed);
    let restored = engine
        .restore_workspace(assistant_runtime::WorkspaceRestoration {
            workspace_id: first.workspace_id.clone(),
            changed_at_ms: 300,
        })
        .expect("restore private workspace by id");
    assert_eq!(restored.lifecycle, StoredWorkspaceLifecycle::Active);
    assert_eq!(restored.updated_at_ms, 300);
    assert_eq!(restored.removed_at_ms, None);
    assert_eq!(
        engine
            .restore_workspace(assistant_runtime::WorkspaceRestoration {
                workspace_id: first.workspace_id,
                changed_at_ms: 400,
            })
            .expect("repeat restore")
            .updated_at_ms,
        300,
        "idempotent restore keeps the first reliable changed time"
    );
}

#[test]
fn private_workspace_restore_rejects_unusable_original_directory_without_reactivating() {
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    let workspace_id = workspace_id("w-private-restore-failure");
    let workspace = engine
        .register_workspace(NewWorkspaceRegistration {
            workspace_id: workspace_id.clone(),
            label: "private".to_owned(),
            requested_primary_directory: None,
            requested_additional_directories: Vec::new(),
            changed_at_ms: 100,
            created_by: None,
        })
        .expect("register private workspace");
    engine
        .remove_workspace(WorkspaceRemoval {
            workspace_id: workspace_id.clone(),
            changed_at_ms: 200,
        })
        .expect("remove private workspace");
    fs::remove_dir(&workspace.agent_directory).expect("remove empty test agent directory");
    fs::write(&workspace.agent_directory, b"blocked")
        .expect("replace test agent directory with a file");

    assert!(
        engine
            .restore_workspace(assistant_runtime::WorkspaceRestoration {
                workspace_id: workspace_id.clone(),
                changed_at_ms: 300,
            })
            .is_err(),
        "restore must not choose a different directory or silently reactivate"
    );
    let stored = engine
        .get_workspace(&workspace_id)
        .expect("read stored workspace");
    assert_eq!(stored.lifecycle, StoredWorkspaceLifecycle::Removed);
    assert_eq!(stored.removed_at_ms, Some(200));
    assert_eq!(fs::read(&workspace.agent_directory).unwrap(), b"blocked");
}

#[cfg(unix)]
#[test]
fn workspace_registration_canonicalizes_soft_deletes_and_restores_the_original_id() {
    let root = TempDir::new().expect("runtime home");
    let user_directory = TempDir::new().expect("user workspace");
    let alias = root.path().join("workspace-alias");
    symlink(user_directory.path(), &alias).expect("workspace alias");
    let mut engine = open_engine(&root);

    let first = engine
        .register_workspace(NewWorkspaceRegistration {
            workspace_id: workspace_id("w-first"),
            label: "first".to_owned(),
            requested_primary_directory: Some(alias.to_string_lossy().into_owned()),
            requested_additional_directories: Vec::new(),
            changed_at_ms: 100,
            created_by: None,
        })
        .expect("register workspace");
    assert_eq!(
        first.user_directory.as_deref(),
        fs::canonicalize(user_directory.path())
            .expect("canonical workspace")
            .to_str()
    );
    assert!(Path::new(&first.agent_directory).is_dir());
    assert!(
        !Path::new(&first.agent_directory)
            .join("permissions.json")
            .exists(),
        "Workspace defaults are derived by Runtime and do not create explicit rules"
    );

    let duplicate = engine
        .register_workspace(NewWorkspaceRegistration {
            workspace_id: workspace_id("w-unused"),
            label: "duplicate".to_owned(),
            requested_primary_directory: Some(user_directory.path().to_string_lossy().into_owned()),
            requested_additional_directories: Vec::new(),
            changed_at_ms: 200,
            created_by: None,
        })
        .expect("idempotent workspace");
    assert_eq!(duplicate.workspace_id, first.workspace_id);

    let removed = engine
        .remove_workspace(WorkspaceRemoval {
            workspace_id: first.workspace_id.clone(),
            changed_at_ms: 300,
        })
        .expect("remove workspace");
    assert_eq!(removed.lifecycle, StoredWorkspaceLifecycle::Removed);
    let active_count: i64 = engine
        .connection
        .query_row(
            "SELECT COUNT(*) FROM workspaces WHERE lifecycle = 'active'",
            [],
            |row| row.get(0),
        )
        .expect("count active workspaces");
    assert_eq!(active_count, 0);
    assert!(Path::new(&removed.agent_directory).is_dir());
    assert!(user_directory.path().is_dir());

    let restored = engine
        .register_workspace(NewWorkspaceRegistration {
            workspace_id: workspace_id("w-other-unused"),
            label: "restored".to_owned(),
            requested_primary_directory: Some(alias.to_string_lossy().into_owned()),
            requested_additional_directories: Vec::new(),
            changed_at_ms: 400,
            created_by: None,
        })
        .expect("restore workspace");
    assert_eq!(restored.workspace_id, first.workspace_id);
    assert_eq!(restored.lifecycle, StoredWorkspaceLifecycle::Active);
}

#[cfg(unix)]
#[test]
fn workspace_update_canonicalizes_the_full_form_and_cannot_take_another_workspace_identity() {
    let root = TempDir::new().expect("runtime home");
    let first_primary = TempDir::new().expect("first primary");
    let second_primary = TempDir::new().expect("second primary");
    let replacement_primary = TempDir::new().expect("replacement primary");
    let additional = TempDir::new().expect("additional directory");
    let replacement_alias = root.path().join("replacement-alias");
    symlink(replacement_primary.path(), &replacement_alias).expect("replacement alias");
    let mut engine = open_engine(&root);
    let first = engine
        .register_workspace(NewWorkspaceRegistration {
            workspace_id: workspace_id("w-update-first"),
            label: "first".to_owned(),
            requested_primary_directory: Some(first_primary.path().to_string_lossy().into_owned()),
            requested_additional_directories: Vec::new(),
            changed_at_ms: 100,
            created_by: None,
        })
        .expect("register first workspace");
    let second = engine
        .register_workspace(NewWorkspaceRegistration {
            workspace_id: workspace_id("w-update-second"),
            label: "second".to_owned(),
            requested_primary_directory: Some(second_primary.path().to_string_lossy().into_owned()),
            requested_additional_directories: Vec::new(),
            changed_at_ms: 100,
            created_by: None,
        })
        .expect("register second workspace");

    let updated = engine
        .update_workspace(WorkspaceUpdate {
            workspace_id: first.workspace_id.clone(),
            label: "renamed".to_owned(),
            requested_primary_directory: Some(replacement_alias.to_string_lossy().into_owned()),
            requested_additional_directories: vec![
                additional.path().to_string_lossy().into_owned(),
            ],
            changed_at_ms: 200,
        })
        .expect("update first workspace");
    assert_eq!(updated.label, "renamed");
    assert_eq!(
        updated.user_directory.as_deref(),
        fs::canonicalize(replacement_primary.path())
            .expect("canonical replacement")
            .to_str()
    );
    assert_eq!(
        updated.additional_directories,
        vec![
            fs::canonicalize(additional.path())
                .expect("canonical additional")
                .to_string_lossy()
                .into_owned()
        ]
    );

    let conflict = engine
        .update_workspace(WorkspaceUpdate {
            workspace_id: first.workspace_id,
            label: "conflict".to_owned(),
            requested_primary_directory: second.user_directory,
            requested_additional_directories: Vec::new(),
            changed_at_ms: 300,
        })
        .expect_err("another workspace primary remains reserved");
    assert_eq!(conflict.kind(), StoreErrorKind::Conflict);
}

#[test]
fn workspace_registration_preserves_an_existing_permission_file() {
    let root = TempDir::new().expect("runtime home");
    let user_directory = TempDir::new().expect("user workspace");
    let mut engine = open_engine(&root);
    let workspace = engine
        .register_workspace(NewWorkspaceRegistration {
            workspace_id: workspace_id("w-custom-permissions"),
            label: "custom-permissions".to_owned(),
            requested_primary_directory: Some(user_directory.path().to_string_lossy().into_owned()),
            requested_additional_directories: Vec::new(),
            changed_at_ms: 100,
            created_by: None,
        })
        .expect("register workspace");
    let permission_path = Path::new(&workspace.agent_directory).join("permissions.json");
    let custom = br#"{"schema_version":1,"rules":[]}
"#;
    fs::write(&permission_path, custom).expect("custom permissions");

    let restored = engine
        .register_workspace(NewWorkspaceRegistration {
            workspace_id: workspace_id("w-unused-custom"),
            label: "restored-custom".to_owned(),
            requested_primary_directory: Some(user_directory.path().to_string_lossy().into_owned()),
            requested_additional_directories: Vec::new(),
            changed_at_ms: 200,
            created_by: None,
        })
        .expect("register existing workspace");

    assert_eq!(restored.workspace_id, workspace.workspace_id);
    assert_eq!(
        fs::read(permission_path).expect("custom file remains"),
        custom
    );
}

#[test]
fn runtime_recovery_removes_only_the_exact_legacy_workspace_rule_set() {
    let root = TempDir::new().expect("runtime home");
    let first_directory = TempDir::new().expect("first workspace");
    let second_directory = TempDir::new().expect("second workspace");
    let third_directory = TempDir::new().expect("third workspace");
    let mut engine = open_engine(&root);
    let first = engine
        .register_workspace(NewWorkspaceRegistration {
            workspace_id: workspace_id("w-backfill-default"),
            label: "backfill-default".to_owned(),
            requested_primary_directory: Some(
                first_directory.path().to_string_lossy().into_owned(),
            ),
            requested_additional_directories: Vec::new(),
            changed_at_ms: 100,
            created_by: None,
        })
        .expect("register first workspace");
    let second = engine
        .register_workspace(NewWorkspaceRegistration {
            workspace_id: workspace_id("w-backfill-custom"),
            label: "backfill-custom".to_owned(),
            requested_primary_directory: Some(
                second_directory.path().to_string_lossy().into_owned(),
            ),
            requested_additional_directories: Vec::new(),
            changed_at_ms: 100,
            created_by: None,
        })
        .expect("register second workspace");
    let third = engine
        .register_workspace(NewWorkspaceRegistration {
            workspace_id: workspace_id("w-missing-permissions"),
            label: "missing-permissions".to_owned(),
            requested_primary_directory: Some(
                third_directory.path().to_string_lossy().into_owned(),
            ),
            requested_additional_directories: Vec::new(),
            changed_at_ms: 100,
            created_by: None,
        })
        .expect("register third workspace");
    let first_path = Path::new(&first.agent_directory).join("permissions.json");
    let second_path = Path::new(&second.agent_directory).join("permissions.json");
    let third_path = Path::new(&third.agent_directory).join("permissions.json");
    let mut legacy_rules = [
        ("read", vec!["plan", "build"]),
        ("list", vec!["plan", "build"]),
        ("find", vec!["plan", "build"]),
        ("search", vec!["plan", "build"]),
        ("write", vec!["build"]),
        ("edit", vec!["build"]),
        ("delete", vec!["build"]),
    ]
    .into_iter()
    .map(|(operation, variants)| {
        serde_json::json!({
            "id": format!("default-workspace-{operation}"),
            "effect": "allow",
            "variants": variants,
            "matcher": {
                "type": "file",
                "operation": operation,
                "path": first.user_directory.clone(),
                "path_match": "recursive"
            }
        })
    })
    .collect::<Vec<_>>();
    let mut modified_rules = legacy_rules.clone();
    modified_rules[0]["effect"] = serde_json::json!("ask");
    let custom = serde_json::to_vec_pretty(&serde_json::json!({
        "schema_version": 1,
        "rules": modified_rules
    }))
    .expect("modified permission document");
    legacy_rules.push(serde_json::json!({
        "id": "user-explicit-deny",
        "effect": "deny",
        "variants": ["build"],
        "matcher": {
            "type": "file",
            "operation": "write",
            "path": first.user_directory.clone(),
            "path_match": "exact"
        }
    }));
    fs::write(
        &first_path,
        serde_json::to_vec_pretty(&serde_json::json!({
            "schema_version": 1,
            "rules": legacy_rules
        }))
        .expect("legacy permission document"),
    )
    .expect("legacy permissions");
    #[cfg(unix)]
    fs::set_permissions(&first_path, fs::Permissions::from_mode(0o600))
        .expect("legacy permissions mode");
    fs::write(&second_path, &custom).expect("custom permissions");
    #[cfg(unix)]
    fs::set_permissions(&second_path, fs::Permissions::from_mode(0o600))
        .expect("custom permissions mode");

    let recovered = engine.load_runtime().expect("recover runtime");

    assert_eq!(recovered.workspaces.len(), 3);
    let migrated =
        PermissionDocument::parse(&fs::read(first_path).expect("migrated explicit permissions"))
            .expect("valid migrated permissions");
    assert_eq!(migrated.rules.len(), 1);
    assert_eq!(migrated.rules[0].id, "user-explicit-deny");
    assert_eq!(fs::read(second_path).expect("custom file remains"), custom);
    assert!(!third_path.exists(), "missing Workspace file stays missing");
}

#[test]
fn session_creation_preserves_an_existing_permission_file() {
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    let session = new_session("s-custom-permissions", &engine.sessions_directory);
    let permission_path =
        Path::new(&session.environment.session_private_directory).join("permissions.json");
    fs::create_dir_all(permission_path.parent().expect("permission parent"))
        .expect("session private directory");
    let custom = br#"{"schema_version":1,"rules":[]}
"#;
    fs::write(&permission_path, custom).expect("custom permissions");

    engine.create_session(session).expect("create session");

    assert_eq!(
        fs::read(permission_path).expect("custom file remains"),
        custom
    );
}

#[test]
fn runtime_recovery_backfills_only_missing_session_permission_files() {
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    let sessions_directory = engine.sessions_directory.clone();
    let first = engine
        .create_session(new_session("s-backfill-default", &sessions_directory))
        .expect("create first session");
    let second = engine
        .create_session(new_session("s-backfill-custom", &sessions_directory))
        .expect("create second session");
    let first_path =
        Path::new(&first.environment.session_private_directory).join("permissions.json");
    let second_path =
        Path::new(&second.environment.session_private_directory).join("permissions.json");
    fs::remove_file(&first_path).expect("simulate legacy missing permissions");
    let custom = br#"{"schema_version":1,"rules":[]}
"#;
    fs::write(&second_path, custom).expect("custom permissions");
    drop(engine);

    let mut recovered = open_engine(&root);
    assert!(!first_path.exists());
    recovered
        .prepare_session_execution(&first.session_id)
        .expect("prepare selected session resources");

    assert_default_session_permissions(&first);
    assert_eq!(fs::read(second_path).expect("custom file remains"), custom);
}

#[test]
fn session_workspace_binding_and_legacy_unbound_repair_are_persisted_without_prompt_rewrite() {
    let root = TempDir::new().expect("runtime home");
    let user_directory = TempDir::new().expect("user workspace");
    let user_additional = TempDir::new().expect("user additional workspace");
    let updated_directory = TempDir::new().expect("updated workspace");
    let updated_additional = TempDir::new().expect("updated additional workspace");
    let mut engine = open_engine(&root);
    let workspace = engine
        .register_workspace(NewWorkspaceRegistration {
            workspace_id: workspace_id("w-bound"),
            label: "bound".to_owned(),
            requested_primary_directory: Some(user_directory.path().to_string_lossy().into_owned()),
            requested_additional_directories: vec![
                user_additional.path().to_string_lossy().into_owned(),
            ],
            changed_at_ms: 100,
            created_by: None,
        })
        .expect("register workspace");

    let mut bound = new_session("s-bound", &engine.sessions_directory);
    bound.environment.workspace_id = Some(workspace.workspace_id.clone());
    bound.environment.working_directory = workspace.effective_working_directory().to_owned();
    bound.environment.additional_workspace_directories = workspace.additional_directories.clone();
    bound.environment.workspace_private_directory = Some(workspace.agent_directory.clone());
    let created = engine.create_session(bound).expect("create bound session");
    assert_eq!(
        created.environment.workspace_id.as_ref(),
        Some(&workspace.workspace_id)
    );
    assert!(Path::new(&created.environment.session_attachment_directory).is_dir());
    assert!(Path::new(&created.environment.session_private_directory).is_dir());
    assert_default_session_permissions(&created);

    let mut second_bound = new_session("s-bound-two", &engine.sessions_directory);
    second_bound.environment.workspace_id = Some(workspace.workspace_id.clone());
    second_bound.environment.working_directory = workspace.effective_working_directory().to_owned();
    second_bound.environment.additional_workspace_directories =
        workspace.additional_directories.clone();
    second_bound.environment.workspace_private_directory = Some(workspace.agent_directory.clone());
    let second_created = engine
        .create_session(second_bound)
        .expect("create second bound session");
    assert_eq!(
        created.environment.workspace_private_directory,
        second_created.environment.workspace_private_directory
    );

    let legacy = new_session("s-legacy", &engine.sessions_directory);
    let original_prompt = legacy.system_prompt.clone();
    engine
        .create_session(legacy)
        .expect("create legacy fixture session");
    engine
        .connection
        .execute(
            "DELETE FROM session_resources WHERE session_id = 's-legacy'",
            [],
        )
        .expect("remove resource row to emulate v0.10");
    let legacy_body = body_path(
        &engine
            .session_directory(&session_id("s-legacy"))
            .expect("legacy session directory"),
        1,
    );
    let original_body = fs::read(&legacy_body).expect("read legacy body");
    let original_prompt_json: String = engine
        .connection
        .query_row(
            "SELECT system_prompt_json FROM sessions WHERE session_id = 's-legacy'",
            [],
            |row| row.get(0),
        )
        .expect("read legacy prompt JSON");
    let updated = engine
        .update_workspace(WorkspaceUpdate {
            workspace_id: workspace.workspace_id.clone(),
            label: "renamed bound".to_owned(),
            requested_primary_directory: Some(
                updated_directory.path().to_string_lossy().into_owned(),
            ),
            requested_additional_directories: vec![
                updated_additional.path().to_string_lossy().into_owned(),
            ],
            changed_at_ms: 200,
        })
        .expect("update workspace");
    assert_ne!(
        updated.user_directory.as_deref(),
        Some(created.environment.working_directory.as_str())
    );
    drop(engine);

    let mut reopened = open_engine(&root);
    let recovered = reopened.load_runtime().expect("recover runtime");
    let recovered_bound = recovered
        .sessions
        .iter()
        .find(|session| session.session_id.as_str() == "s-bound")
        .expect("bound session");
    assert_eq!(
        recovered_bound.environment.workspace_id.as_ref(),
        Some(&workspace.workspace_id)
    );
    assert_eq!(
        recovered_bound.environment.working_directory,
        created.environment.working_directory
    );
    assert_eq!(
        recovered_bound.environment.additional_workspace_directories,
        created.environment.additional_workspace_directories
    );
    let repaired = recovered
        .sessions
        .iter()
        .find(|session| session.session_id.as_str() == "s-legacy")
        .expect("legacy session");
    assert_eq!(repaired.environment.workspace_id, None);
    assert_eq!(repaired.system_prompt, original_prompt);
    let repaired_prompt_json: String = reopened
        .connection
        .query_row(
            "SELECT system_prompt_json FROM sessions WHERE session_id = 's-legacy'",
            [],
            |row| row.get(0),
        )
        .expect("read repaired prompt JSON");
    assert_eq!(repaired_prompt_json, original_prompt_json);
    assert_eq!(
        fs::read(legacy_body).expect("read repaired body"),
        original_body
    );
    assert_eq!(
        repaired.environment.working_directory,
        repaired.environment.session_private_directory
    );
    assert!(Path::new(&repaired.environment.session_attachment_directory).is_dir());
    assert!(Path::new(&repaired.environment.session_private_directory).is_dir());
}

#[tokio::test]
async fn worker_round_trips_session_and_shuts_down_explicitly() {
    let root = tempfile::tempdir().expect("tempdir");
    let store = LocalRuntimeStore::open(root.path(), 4)
        .await
        .expect("open local store");
    let sessions_directory = root.path().join(DATA_DIRECTORY).join(SESSIONS_DIRECTORY);
    let created = store
        .create_session(new_session("s-worker", &sessions_directory))
        .await
        .expect("create session");
    assert_eq!(created.message_count, 0);
    assert_eq!(
        store
            .create_session(new_session("s-worker", &sessions_directory))
            .await
            .expect_err("duplicate session")
            .kind(),
        StoreErrorKind::Conflict
    );
    assert!(
        store
            .load_conversation(&created.session_id)
            .await
            .expect("load conversation")
            .messages
            .is_empty()
    );
    assert_eq!(
        store.load_runtime().await.expect("load runtime").sessions,
        vec![created]
    );
    store.shutdown().await.expect("shutdown worker");
    assert_eq!(
        store.load_runtime().await.expect_err("closed store").kind(),
        StoreErrorKind::Unavailable
    );
}

#[test]
fn queued_input_priority_is_non_negative_and_survives_reopen() {
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    let session = session_id("s-priority");
    engine
        .create_session(new_session(session.as_str(), &engine.sessions_directory))
        .expect("create session");
    for (suffix, at) in [("one", 1_001), ("two", 1_002), ("three", 1_003)] {
        engine
            .accept_input(NewStoredInput {
                feedback_answer: None,
                agent_shell_target: None,
                agent_variant: assistant_protocol::AgentVariant::Build,
                origin: assistant_runtime::InputOrigin::User,
                goal_binding: None,
                cross_session: None,
                channel_source: Some(desktop_channel_source()),
                skill_activation: None,
                mcp_selection: None,
                new_goal: None,
                resumed_goal: None,
                input_id: InputId::new(format!("input-{suffix}")).expect("input id"),
                session_id: session.clone(),
                idempotency_key: None,
                message: raw_user_message(&format!("user-{suffix}"), suffix),
                generated_title: None,
                accepted_at_ms: at,
            })
            .expect("accept queued input");
    }
    for selected in ["input-three", "input-two"] {
        engine
            .prioritize_queued_input(QueuePriorityChange {
                session_id: session.clone(),
                input_id: InputId::new(selected).expect("input id"),
            })
            .expect("prioritize queued input");
    }
    drop(engine);

    let mut reopened = open_engine(&root);
    let recovered = reopened.load_runtime().expect("recover runtime");
    let order = recovered
        .inputs
        .iter()
        .map(|input| (input.input_id.as_str(), input.queue_order))
        .collect::<Vec<_>>();
    assert_eq!(
        order,
        vec![("input-two", 0), ("input-three", 1), ("input-one", 2)]
    );
}

#[test]
fn conversation_window_uses_display_boundaries_and_rebuilds_after_append() {
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    let session = session_id("s-window");
    engine
        .create_session(new_session(session.as_str(), &engine.sessions_directory))
        .expect("create session");
    for (suffix, at) in [("one", 1_100), ("two", 1_200), ("three", 1_300)] {
        commit_completed_turn(&mut engine, &session, suffix, at);
    }

    let owner = ConversationOwner::MainSession {
        session_id: session.clone(),
    };
    let latest = engine
        .load_conversation_window(ConversationWindowRequest {
            owner: owner.clone(),
            generation: 1,
            end: assistant_runtime::ConversationWindowEnd::Latest,
            turn_limit: 1,
        })
        .expect("latest window");
    assert_eq!((latest.start, latest.end, latest.total), (4, 6, 6));
    assert_eq!(latest.conversation.messages.len(), 2);
    assert_eq!(
        conversation::message_id(&latest.conversation.messages[0]).as_str(),
        "user-three"
    );

    let older = engine
        .load_conversation_window(ConversationWindowRequest {
            owner: owner.clone(),
            generation: 1,
            end: assistant_runtime::ConversationWindowEnd::Before(latest.start),
            turn_limit: 1,
        })
        .expect("older window");
    assert_eq!((older.start, older.end, older.total), (2, 4, 6));
    assert_eq!(
        conversation::message_id(&older.conversation.messages[0]).as_str(),
        "user-two"
    );

    write_fixture_turn(&mut engine, &session, "four", 1_400, false);
    let appended = engine
        .load_conversation_window(ConversationWindowRequest {
            owner: owner.clone(),
            generation: 1,
            end: assistant_runtime::ConversationWindowEnd::Latest,
            turn_limit: 1,
        })
        .expect("window after append");
    assert_eq!((appended.start, appended.end, appended.total), (6, 8, 8));
    assert_eq!(
        conversation::message_id(&appended.conversation.messages[0]).as_str(),
        "user-four"
    );

    let hidden_id = MessageId::new("runtime-hidden-window").expect("message id");
    engine
        .append_messages(AppendRequest {
            message_step: None,
            operation_id: "append-runtime-hidden-window".to_owned(),
            session_id: session.clone(),
            run_id: run_id("run-four"),
            messages: vec![ConversationMessage::User(UserMessage {
                id: hidden_id.clone(),
                origin: UserMessageOrigin::Runtime,
                transcript_visibility: TranscriptVisibility::Hidden,
                parts: vec![UserPart::Injected(TextPart {
                    id: PartId::new("runtime-hidden-window-injected").expect("part id"),
                    text: "continue the active goal".to_owned(),
                })],
            })],
            created_at_ms: 1_403,
        })
        .expect("append hidden runtime message");

    let after_hidden = engine
        .load_conversation_window(ConversationWindowRequest {
            owner: owner.clone(),
            generation: 1,
            end: assistant_runtime::ConversationWindowEnd::Latest,
            turn_limit: 1,
        })
        .expect("window after hidden runtime message");
    assert_eq!(
        (after_hidden.start, after_hidden.end, after_hidden.total),
        (6, 8, 8)
    );
    assert_eq!(after_hidden.conversation.messages.len(), 3);
    assert!(!after_hidden.conversation.messages[2].is_transcript_visible());

    let location = engine
        .locate_conversation_message(ConversationMessageLocationRequest {
            owner,
            message_id: hidden_id,
        })
        .expect("locate hidden runtime message")
        .expect("hidden runtime message exists");
    assert_eq!(location.message_ordinal, 8);
    assert_eq!(location.display_ordinal, None);
}

#[tokio::test]
async fn permission_files_use_fixed_scopes_and_cas_does_not_overwrite_external_edits() {
    let root = tempfile::tempdir().expect("tempdir");
    let user_directory = root.path().join("user-workspace");
    fs::create_dir(&user_directory).expect("user workspace");
    let store = LocalRuntimeStore::open(root.path(), 8)
        .await
        .expect("open local store");
    let workspace = store
        .register_workspace(NewWorkspaceRegistration {
            workspace_id: workspace_id("w-permission"),
            label: "permission".to_owned(),
            requested_primary_directory: Some(user_directory.to_string_lossy().into_owned()),
            requested_additional_directories: Vec::new(),
            changed_at_ms: 1,
            created_by: None,
        })
        .await
        .expect("register workspace");
    let sessions_directory = root.path().join(DATA_DIRECTORY).join(SESSIONS_DIRECTORY);
    let mut session = new_session("s-permission", &sessions_directory);
    session.environment.workspace_id = Some(workspace.workspace_id.clone());
    session.environment.working_directory = workspace.effective_working_directory().to_owned();
    session.environment.workspace_private_directory = Some(workspace.agent_directory.clone());
    let session = store
        .create_session(session)
        .await
        .expect("create bound session");

    let content = PermissionDocument::empty()
        .render()
        .expect("permission JSON");
    let scopes = [
        PermissionFileScope::Global,
        PermissionFileScope::Workspace(workspace.workspace_id.clone()),
        PermissionFileScope::Session(session.session_id.clone()),
    ];
    for scope in &scopes {
        let current = store
            .load_permission_file(scope)
            .await
            .expect("load current permission");
        if matches!(scope, PermissionFileScope::Session(_)) {
            assert!(matches!(
                current.revision,
                PermissionFileRevision::Content(_)
            ));
        } else {
            assert_eq!(current.revision, PermissionFileRevision::Missing);
        }
        let revision = store
            .replace_permission_file(scope, &current.revision, content.clone())
            .await
            .expect("replace permission file");
        assert!(matches!(revision, PermissionFileRevision::Content(_)));
    }

    let global_path = root.path().join("permissions.json");
    let workspace_path = Path::new(&workspace.agent_directory).join("permissions.json");
    let session_path =
        Path::new(&session.environment.session_private_directory).join("permissions.json");
    assert_eq!(fs::read(&global_path).expect("global file"), content);
    assert_eq!(fs::read(workspace_path).expect("workspace file"), content);
    assert_eq!(fs::read(session_path).expect("session file"), content);

    let original = store
        .load_permission_file(&PermissionFileScope::Global)
        .await
        .expect("load original revision");
    fs::write(&global_path, b"external edit\n").expect("external edit");
    assert_eq!(
        store
            .replace_permission_file(
                &PermissionFileScope::Global,
                &original.revision,
                PermissionDocument::empty().render().expect("replacement"),
            )
            .await
            .expect_err("stale revision must conflict")
            .kind(),
        StoreErrorKind::Conflict
    );
    assert_eq!(
        fs::read(&global_path).expect("external content remains"),
        b"external edit\n"
    );

    #[cfg(unix)]
    fs::set_permissions(&global_path, fs::Permissions::from_mode(0o644))
        .expect("broaden fixture permissions");
    #[cfg(unix)]
    let warning = store
        .load_permission_file(&PermissionFileScope::Global)
        .await
        .expect("broad permissions remain loadable");
    #[cfg(unix)]
    assert!(warning.diagnostics.iter().any(|diagnostic| {
        diagnostic.code == assistant_protocol::PermissionDiagnosticCode::UnsafePermissions
    }));
    store.shutdown().await.expect("shutdown worker");
}

#[cfg(unix)]
#[test]
fn permission_loader_rejects_symlinks_and_non_regular_files() {
    let root = tempfile::tempdir().expect("tempdir");
    let target = root.path().join("target.json");
    fs::write(&target, b"{}\n").expect("target");
    symlink(&target, root.path().join("permissions.json")).expect("symlink");
    let engine = open_engine(&root);
    assert_eq!(
        engine
            .load_permission_file(&PermissionFileScope::Global)
            .expect_err("symlink must be rejected")
            .kind(),
        StoreErrorKind::InvalidData
    );

    let directory_root = tempfile::tempdir().expect("directory tempdir");
    fs::create_dir(directory_root.path().join("permissions.json"))
        .expect("permission directory fixture");
    let directory_engine = open_engine(&directory_root);
    assert_eq!(
        directory_engine
            .load_permission_file(&PermissionFileScope::Global)
            .expect_err("directory must be rejected")
            .kind(),
        StoreErrorKind::InvalidData
    );
}

#[test]
fn mcp_always_grants_round_trip_with_private_permissions() {
    use assistant_protocol::McpServerKey;
    use assistant_runtime::StoredMcpAlwaysGrant;

    let root = TempDir::new().expect("tempdir");
    let engine = open_engine(&root);
    assert!(
        engine
            .load_mcp_always_grants()
            .expect("empty load")
            .is_empty()
    );

    let grants = vec![
        StoredMcpAlwaysGrant {
            server_key: McpServerKey::new("trade-doc-guard").expect("key"),
            app_title: "单证风控工作台".to_owned(),
            granted_at_ms: 1_700_000_000_001,
        },
        StoredMcpAlwaysGrant {
            server_key: McpServerKey::new("hibrush").expect("key"),
            app_title: "Hibrush 工作台".to_owned(),
            granted_at_ms: 1_700_000_000_002,
        },
    ];
    engine
        .save_mcp_always_grants(&grants)
        .expect("save mcp always grants");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(root.path().join("ui-tool-grants.json"))
            .expect("grants file metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    let reopened = open_engine(&root);
    let loaded = reopened
        .load_mcp_always_grants()
        .expect("reload mcp always grants");
    assert_eq!(loaded, grants);

    reopened
        .save_mcp_always_grants(&[])
        .expect("clear mcp always grants");
    assert!(
        open_engine(&root)
            .load_mcp_always_grants()
            .expect("empty after clear")
            .is_empty()
    );
}

#[test]
fn file_references_survive_queued_json_and_conversation_restart_round_trip() {
    let root = TempDir::new().expect("tempdir");
    let mut engine = open_engine(&root);
    let session = session_id("s-file-references");
    engine
        .create_session(new_session(session.as_str(), &engine.sessions_directory))
        .expect("create session");
    let message = UserMessage {
        origin: Default::default(),
        transcript_visibility: Default::default(),
        id: MessageId::new("message-files").expect("message id"),
        parts: vec![
            UserPart::Text(TextPart {
                id: PartId::new("text-files").expect("part id"),
                text: "compare".to_owned(),
            }),
            UserPart::FileReferences(FileReferencesPart {
                id: PartId::new("references-files").expect("part id"),
                files: vec![
                    FileReference {
                        original_name: "first.pdf".to_owned(),
                        readable_path: "/stable/first.pdf".to_owned(),
                    },
                    FileReference {
                        original_name: "second.xlsx".to_owned(),
                        readable_path: "/stable/second.xlsx".to_owned(),
                    },
                ],
            }),
        ],
    };
    engine
        .accept_and_claim_input(
            NewStoredInput {
                feedback_answer: None,
                agent_shell_target: None,
                agent_variant: assistant_protocol::AgentVariant::Build,
                origin: assistant_runtime::InputOrigin::User,
                goal_binding: None,
                cross_session: None,
                channel_source: Some(desktop_channel_source()),
                skill_activation: None,
                mcp_selection: None,
                new_goal: None,
                resumed_goal: None,
                input_id: InputId::new("input-files").expect("input id"),
                session_id: session.clone(),
                idempotency_key: None,
                message: message.clone(),
                generated_title: None,
                accepted_at_ms: 2_000,
            },
            run_id("run-files"),
            assistant_protocol::ApprovalMode::Ask,
        )
        .expect("accept input");
    assert_eq!(
        engine.load_inputs().expect("load queued input")[0]
            .queued_message
            .as_ref(),
        Some(&message)
    );
    engine
        .commit_user_message(UserMessageCommit {
            context_management_mode: agent_model::ContextManagementMode::LocalSummary,
            shell: None,
            operation_id: "commit-files".to_owned(),
            input_id: InputId::new("input-files").expect("input id"),
            run_id: run_id("run-files"),
            session_id: session.clone(),
            message: Some(message.clone()),
            reasoning_effort: None,
            created_at_ms: 2_001,
        })
        .expect("commit user message");
    let queued_json: Option<String> = engine
        .connection
        .query_row(
            "SELECT queued_message_json FROM inputs WHERE input_id = 'input-files'",
            [],
            |row| row.get(0),
        )
        .expect("queued JSON state");
    assert_eq!(queued_json, None);
    drop(engine);

    let mut reopened = open_engine(&root);
    assert_eq!(
        reopened
            .load_conversation(&session)
            .expect("load conversation after restart"),
        ConversationSnapshot::new(vec![ConversationMessage::User(message)])
    );
}

#[tokio::test]
async fn worker_panic_is_observable_as_unavailable_and_shutdown_still_joins() {
    let root = tempfile::tempdir().expect("tempdir");
    let store = LocalRuntimeStore::open(root.path(), 4)
        .await
        .expect("open local store");

    assert_eq!(
        store
            .panic_worker_for_test()
            .await
            .expect_err("worker panic must close the reply")
            .kind(),
        StoreErrorKind::Unavailable
    );
    assert_eq!(
        store
            .shutdown()
            .await
            .expect_err("shutdown must observe the failed worker")
            .kind(),
        StoreErrorKind::Unavailable
    );
}

#[test]
fn jsonl_requires_complete_records_unique_ids_and_valid_tool_pairs() {
    let mut expected = vec![
        user_message("message-1", "hello"),
        assistant_message("message-2", "world"),
    ];
    expected.extend(tool_exchange());
    let valid = conversation::encode_messages(&expected).expect("encode");
    assert_eq!(
        conversation::decode(std::io::BufReader::new(valid.as_slice()))
            .expect("decode")
            .messages,
        expected
    );

    let without_newline = &valid[..valid.len() - 1];
    assert_eq!(
        conversation::decode(std::io::BufReader::new(without_newline))
            .expect_err("incomplete record")
            .kind(),
        StoreErrorKind::InvalidData
    );

    let duplicate = conversation::encode_messages(&[
        user_message("message-1", "one"),
        user_message("message-1", "two"),
    ])
    .expect("encode duplicate");
    assert_eq!(
        conversation::decode(std::io::BufReader::new(duplicate.as_slice()))
            .expect_err("duplicate id")
            .kind(),
        StoreErrorKind::InvalidData
    );
}

#[test]
fn staged_append_recovers_from_each_durable_interruption_point() {
    for phase in ["staged", "partial", "written", "finalized"] {
        let root = tempfile::tempdir().expect("tempdir");
        let mut engine = open_engine(&root);
        seed_session_and_run(&mut engine, "s-recovery", "r-recovery");
        let request = append_request("operation-recovery", "s-recovery", "r-recovery");

        match phase {
            "staged" => engine.stage_append(request).expect("stage append"),
            "partial" => {
                engine.stage_append(request).expect("stage append");
                let (base, payload): (i64, Vec<u8>) = engine
                    .connection
                    .query_row(
                        "SELECT base_byte_length, payload FROM body_appends WHERE operation_id = 'operation-recovery'",
                        [],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .expect("read staged payload");
                let path = body_path(
                    &engine
                        .session_directory(&session_id("s-recovery"))
                        .expect("session directory"),
                    1,
                );
                let mut file = OpenOptions::new()
                    .write(true)
                    .open(path)
                    .expect("open body");
                // 新文件的格式头已经可靠存在；故障必须发生在回执记录的真实基长之后。
                file.seek(SeekFrom::Start(u64::try_from(base).expect("base offset")))
                    .expect("seek staged append base");
                file.write_all(&payload[..payload.len() / 2])
                    .expect("write partial payload");
                file.sync_data().expect("sync partial payload");
            }
            "written" => {
                engine.stage_append(request).expect("stage append");
                engine
                    .write_staged_append("operation-recovery")
                    .expect("write staged append");
            }
            "finalized" => engine.append_messages(request).expect("append messages"),
            _ => unreachable!("known phase"),
        }
        drop(engine);

        assert_recovered_append(&root, "s-recovery");
    }
}

#[test]
fn completed_tool_exchange_enters_body_as_one_batch_and_clears_pending() {
    let root = tempfile::tempdir().expect("tempdir");
    let mut engine = open_engine(&root);
    seed_session_and_run(&mut engine, "s-tool", "r-tool");
    engine
        .connection
        .execute(
            "UPDATE runs SET status = 'running', started_at_ms = 1_500 WHERE run_id = 'r-tool'",
            [],
        )
        .expect("mark run running");
    engine
        .begin_tool_exchange(pending_tool_exchange("s-tool", "r-tool", "receipt-tool"))
        .expect("begin tool exchange");
    start_tool(&mut engine, "s-tool", "r-tool", "receipt-tool");
    let pending_state: String = engine
        .connection
        .query_row(
            "SELECT state FROM pending_tool_exchanges WHERE receipt_id = 'receipt-tool'",
            [],
            |row| row.get(0),
        )
        .expect("query pending state");
    assert_eq!(pending_state, "begun");

    engine
        .complete_tool_exchange(CompletedToolExchange {
            step: 1,
            operation_id: "append-tool".to_owned(),
            receipt: ExchangeReceipt::new("receipt-tool").expect("receipt"),
            session_id: session_id("s-tool"),
            run_id: run_id("r-tool"),
            results: tool_results(),
            activation_message: None,
            skill_activations: Vec::new(),
            completed_at_ms: 2_500,
        })
        .expect("complete tool exchange");

    let pending_count: i64 = engine
        .connection
        .query_row("SELECT COUNT(*) FROM pending_tool_exchanges", [], |row| {
            row.get(0)
        })
        .expect("count pending");
    assert_eq!(pending_count, 0);
    let started_count: i64 = engine
        .connection
        .query_row("SELECT COUNT(*) FROM pending_tool_starts", [], |row| {
            row.get(0)
        })
        .expect("count pending starts");
    assert_eq!(started_count, 0);
    let conversation = engine
        .load_conversation(&session_id("s-tool"))
        .expect("load conversation");
    assert_eq!(conversation.messages, tool_exchange());
    assert_eq!(
        engine
            .connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_schema WHERE name='run_message_refs'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .expect("count refs"),
        0
    );
    let facts = engine
        .load_conversation_history(ConversationOwner::MainSession {
            session_id: session_id("s-tool"),
        })
        .unwrap()
        .facts;
    assert_eq!(
        facts
            .message_origins
            .iter()
            .map(|origin| origin.step)
            .collect::<Vec<_>>(),
        vec![Some(1), Some(1)]
    );
}

#[test]
fn model_skill_activation_commits_with_tool_results_and_recovers_as_one_fact() {
    let root = tempfile::tempdir().expect("tempdir");
    let mut engine = open_engine(&root);
    seed_session_and_run(&mut engine, "s-model-skill", "r-model-skill");
    engine
        .connection
        .execute(
            "UPDATE runs SET status = 'running', started_at_ms = 1_500 \
             WHERE run_id = 'r-model-skill'",
            [],
        )
        .expect("mark run running");
    engine
        .begin_tool_exchange(pending_tool_exchange(
            "s-model-skill",
            "r-model-skill",
            "receipt-model-skill",
        ))
        .expect("begin tool exchange");
    start_tool(
        &mut engine,
        "s-model-skill",
        "r-model-skill",
        "receipt-model-skill",
    );
    let activation_message = UserMessage {
        id: MessageId::new("message-model-skill").expect("message id"),
        origin: UserMessageOrigin::Runtime,
        transcript_visibility: TranscriptVisibility::Hidden,
        parts: vec![UserPart::InternalContext(
            InternalContextPart::new(
                PartId::new("part-model-skill").expect("part id"),
                "boundary-model-skill".to_owned(),
                "skill_activation".to_owned(),
                "SKILL_ACTIVATION_V1\ntrigger: model".to_owned(),
            )
            .expect("internal context"),
        )],
    };
    let activation = StoredSkillActivation {
        activation_id: "activation-model-skill".to_owned(),
        session_id: session_id("s-model-skill"),
        owner: SkillActivationOwner::Session(session_id("s-model-skill")),
        run_id: Some(run_id("r-model-skill")),
        input_id: None,
        message_id: activation_message.id.clone(),
        name: SkillName::parse("review").expect("name"),
        catalog_revision: "catalog-revision".to_owned(),
        definition_digest: format!("sha256-v1:{}", "1".repeat(64)),
        trigger: SkillActivationTrigger::Model,
        created_at_ms: 2_500,
    };
    engine
        .complete_tool_exchange(CompletedToolExchange {
            step: 1,
            operation_id: "append-model-skill".to_owned(),
            receipt: ExchangeReceipt::new("receipt-model-skill").expect("receipt"),
            session_id: session_id("s-model-skill"),
            run_id: run_id("r-model-skill"),
            results: tool_results(),
            activation_message: Some(activation_message.clone()),
            skill_activations: vec![activation.clone()],
            completed_at_ms: 2_500,
        })
        .expect("complete model activation exchange");

    let conversation = engine
        .load_conversation(&session_id("s-model-skill"))
        .expect("load conversation");
    assert_eq!(conversation.messages.len(), 3);
    assert_eq!(
        conversation.messages.last(),
        Some(&ConversationMessage::User(activation_message))
    );
    assert_eq!(
        engine
            .connection
            .query_row("SELECT COUNT(*) FROM skill_activations", [], |row| {
                row.get::<_, i64>(0)
            })
            .expect("count activations"),
        0
    );
    drop(engine);

    let mut reopened = StorageEngine::open(root.path()).expect("reopen engine");
    assert_eq!(
        reopened
            .load_runtime()
            .expect("recover runtime")
            .skill_activations,
        vec![activation]
    );
}

#[test]
fn startup_repairs_unstarted_tool_as_not_executed() {
    let root = tempfile::tempdir().expect("tempdir");
    let mut engine = open_engine(&root);
    seed_session_and_run(&mut engine, "s-unstarted", "r-unstarted");
    engine
        .connection
        .execute(
            "UPDATE runs SET status = 'running', started_at_ms = 1_500 WHERE run_id = 'r-unstarted'",
            [],
        )
        .expect("mark run running");
    engine
        .begin_tool_exchange(pending_tool_exchange(
            "s-unstarted",
            "r-unstarted",
            "receipt-unstarted",
        ))
        .expect("begin tool exchange");
    drop(engine);

    let mut reopened = open_engine(&root);
    reopened.load_runtime().expect("recover unstarted exchange");
    let conversation = reopened
        .load_conversation(&session_id("s-unstarted"))
        .expect("load repaired conversation");
    let ConversationMessage::Tool(result) = &conversation.messages[1] else {
        panic!("repaired batch must end with a tool result")
    };
    assert_eq!(result.result.status, ToolResultStatus::Error);
    assert_eq!(
        result.result.content,
        ToolResultContent::text("runtime restarted before tool execution started".to_owned())
    );
}

#[test]
fn pending_tool_exchange_prevents_run_terminal_settlement() {
    let root = tempfile::tempdir().expect("tempdir");
    let mut engine = open_engine(&root);
    seed_session_and_run(&mut engine, "s-pending", "r-pending");
    engine
        .connection
        .execute(
            "UPDATE runs SET status = 'running', started_at_ms = 1_500 WHERE run_id = 'r-pending'",
            [],
        )
        .expect("mark run running");
    engine
        .begin_tool_exchange(pending_tool_exchange(
            "s-pending",
            "r-pending",
            "receipt-pending",
        ))
        .expect("begin tool exchange");

    let error = engine
        .settle_run(StoredRunSettlement {
            message_step: None,
            operation_id: "settle-pending".to_owned(),
            run_id: run_id("r-pending"),
            session_id: session_id("s-pending"),
            status: assistant_protocol::RunStatus::Failed,
            cancel_requested: false,
            error: None,
            queued_user_message: None,
            messages: Vec::new(),
            goal_effect: None,
            proxy_report: None,
            finished_at_ms: 3_000,
        })
        .expect_err("pending exchange must block terminal settlement");
    assert_eq!(error.kind(), StoreErrorKind::Conflict);
    assert_eq!(
        engine
            .connection
            .query_row(
                "SELECT status FROM runs WHERE run_id = 'r-pending'",
                [],
                |row| row.get::<_, String>(0),
            )
            .expect("query run status"),
        "running"
    );
}

#[test]
fn startup_repairs_begun_tool_exchange_with_unknown_results_without_reexecution() {
    let root = tempfile::tempdir().expect("tempdir");
    let mut engine = open_engine(&root);
    seed_session_and_run(&mut engine, "s-begun", "r-begun");
    engine
        .connection
        .execute(
            "UPDATE runs SET status = 'running', started_at_ms = 1_500 WHERE run_id = 'r-begun'",
            [],
        )
        .expect("mark run running");
    engine
        .begin_tool_exchange(pending_tool_exchange("s-begun", "r-begun", "receipt-begun"))
        .expect("begin tool exchange");
    start_tool(&mut engine, "s-begun", "r-begun", "receipt-begun");
    drop(engine);

    let mut reopened = open_engine(&root);
    let recovered = reopened.load_runtime().expect("recover begun exchange");
    assert_eq!(
        recovered.runs[0].status,
        assistant_protocol::RunStatus::Running
    );
    let conversation = reopened
        .load_conversation(&session_id("s-begun"))
        .expect("load repaired conversation");
    assert_eq!(conversation.messages.len(), 2);
    let ConversationMessage::Tool(result) = &conversation.messages[1] else {
        panic!("repaired batch must end with a tool result")
    };
    assert_eq!(result.result.status, ToolResultStatus::Error);
    assert_eq!(
        result.result.content,
        ToolResultContent::text("runtime restarted; tool execution outcome is unknown".to_owned())
    );
    assert_eq!(
        reopened
            .connection
            .query_row("SELECT COUNT(*) FROM pending_tool_exchanges", [], |row| row
                .get::<_, i64>(0))
            .expect("count pending"),
        0
    );
    assert_eq!(
        reopened
            .connection
            .query_row("SELECT COUNT(*) FROM pending_tool_starts", [], |row| row
                .get::<_, i64>(0))
            .expect("count pending starts"),
        0
    );
}

#[test]
fn startup_recovers_committed_publish_receipt_without_a_second_message() {
    let key = assistant_runtime::ChatReceipt::publish_key(
        &ExchangeReceipt::new("receipt-publish").unwrap(),
        0,
    );
    check_publish_recovery(&[(&key, 2200)], 1, 2000, Some("im_published_0"));
}

#[test]
fn startup_recovers_legacy_publish_receipts_only_for_the_pending_call() {
    // 本批在 2000ms 建立，调用在 2200ms 开始；新、旧格式分别验证。
    for key in ["call-1", "r-publish/call-1"] {
        check_publish_recovery(&[(key, 2200)], 2, 2000, Some("im_published_0"));
        check_publish_recovery(&[(key, 2200)], 1, 2200, Some("im_published_0"));
        check_publish_recovery(&[(key, 2200)], 2, 2200, None);
        check_publish_recovery(&[(key, 2199)], 2, 2000, None);
    }
    check_publish_recovery(
        &[("call-1", 2201), ("r-publish/call-1", 2201)],
        2,
        2000,
        None,
    );
}

fn check_publish_recovery(
    receipts: &[(&str, i64)],
    step: u32,
    begun_at: i64,
    expected: Option<&str>,
) {
    use assistant_protocol::{AssistantId, AssistantMessageId};
    use assistant_runtime::{ChatReceipt, NewChatMessage};
    let root = tempfile::tempdir().unwrap();
    let mut engine = open_engine(&root);
    seed_session_and_run(&mut engine, "s-publish", "r-publish");
    engine.connection.execute_batch(
        "INSERT INTO assistants(assistant_id,name,specialist_agents_json,capabilities_json,created_at_ms,updated_at_ms)
         VALUES ('a-publish','inbox','[]','{}',1,1);
         UPDATE sessions SET role='controller',assistant_id='a-publish' WHERE session_id='s-publish';
         UPDATE runs SET status='running', started_at_ms=1500 WHERE run_id='r-publish';"
    ).unwrap();
    let mut pending = pending_tool_exchange("s-publish", "r-publish", "receipt-publish");
    pending
        .assistant
        .parts
        .retain(|p| matches!(p, AssistantPart::ToolCall(_)));
    let AssistantPart::ToolCall(call) = &mut pending.assistant.parts[0] else {
        unreachable!()
    };
    call.name = ToolName::new("publish_message").unwrap();
    call.arguments = serde_json::json!({"text":"committed"});
    pending.step = step;
    pending.created_at_ms = begun_at;
    engine.begin_tool_exchange(pending).unwrap();
    start_tool(&mut engine, "s-publish", "r-publish", "receipt-publish");
    for (i, (key, created_at_ms)) in receipts.iter().enumerate() {
        let message = |id: String| NewChatMessage {
            assistant_id: AssistantId::new("a-publish").unwrap(),
            message_id: AssistantMessageId::new(id).unwrap(),
            receipt: ChatReceipt::Publish((*key).to_owned()),
            parts: vec![assistant_runtime::ChatPartLayout::Text {
                text: "committed".into(),
            }],
            files: vec![],
            reply_to: None,
            created_at_ms: *created_at_ms,
            speaker_id: None,
            contact_id: None,
            channel: None,
            deliveries: Vec::new(),
        };
        let published = engine
            .append_chat_message(message(format!("im_published_{i}")))
            .unwrap();
        assert_eq!(
            engine
                .append_chat_message(message(format!("im_replayed_{i}")))
                .unwrap(),
            published
        );
    }
    // 旧键只出现在 v0.34 前写入的消息里，那时正文存在 body_text；当前写入只填 parts_json。
    engine
        .connection
        .execute(
            "UPDATE assistant_chat_messages SET body_text='committed'",
            [],
        )
        .unwrap();
    drop(engine);
    let mut reopened = open_engine(&root);
    reopened.load_runtime().unwrap();
    let history = reopened
        .load_conversation(&session_id("s-publish"))
        .unwrap();
    let [
        ConversationMessage::Assistant(_),
        ConversationMessage::Tool(result),
    ] = history.messages.as_slice()
    else {
        panic!("expected one recovered tool exchange")
    };
    if let Some(id) = expected {
        assert_eq!(result.result.status, ToolResultStatus::Success);
        assert_eq!(
            result.result.content,
            ToolResultContent::json(serde_json::json!(id))
        );
    } else {
        assert_eq!(result.result.status, ToolResultStatus::Error);
        assert_eq!(
            result.result.content,
            ToolResultContent::text(
                "runtime restarted; tool execution outcome is unknown".to_owned()
            )
        );
    }
    let count: i64 = reopened
        .connection
        .query_row("SELECT COUNT(*) FROM assistant_chat_messages", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(usize::try_from(count).unwrap(), receipts.len());
}

#[test]
fn startup_rebuilds_parent_delegate_result_from_completed_child() {
    let root = tempfile::tempdir().expect("tempdir");
    let mut engine = open_engine(&root);
    seed_session_and_run(&mut engine, "s-delegate-complete", "r-delegate-complete");
    engine
        .connection
        .execute(
            "UPDATE runs SET status = 'running', started_at_ms = 1_500
             WHERE run_id = 'r-delegate-complete'",
            [],
        )
        .expect("mark parent running");
    engine
        .begin_tool_exchange(pending_delegate_exchange(
            "s-delegate-complete",
            "r-delegate-complete",
            "receipt-delegate-complete",
        ))
        .expect("begin delegate exchange");
    start_tool(
        &mut engine,
        "s-delegate-complete",
        "r-delegate-complete",
        "receipt-delegate-complete",
    );
    let child_id = child_task_id("ct-delegate-complete");
    engine
        .create_child_task(NewStoredChildTask {
            context_management_mode: agent_model::ContextManagementMode::LocalSummary,
            context_window_tokens: 8192,
            child_task_id: child_id.clone(),
            session_id: session_id("s-delegate-complete"),
            parent_run_id: run_id("r-delegate-complete"),
            parent_tool_call_id: assistant_protocol::ToolCallId::new("call-1").expect("call id"),
            title: "recover completed child".to_owned(),
            system_prompt: SystemPromptSnapshot::new(vec!["child".to_owned()]),
            agent_variant: assistant_protocol::AgentVariant::Build,
            created_at_ms: 2_100,
        })
        .expect("create child");
    engine
        .start_child_task(ChildTaskStart {
            operation_id: "start-delegate-child".to_owned(),
            child_task_id: child_id.clone(),
            session_id: session_id("s-delegate-complete"),
            message: raw_user_message("delegate-child-user", "inspect"),
            started_at_ms: 2_200,
        })
        .expect("start child");
    engine
        .settle_child_task(StoredChildTaskSettlement {
            operation_id: "settle-delegate-child".to_owned(),
            child_task_id: child_id.clone(),
            session_id: session_id("s-delegate-complete"),
            status: ChildTaskStatus::Completed,
            cancel_requested: false,
            error: None,
            messages: vec![assistant_message(
                "delegate-child-final",
                "recovered answer",
            )],
            final_message_id: Some(MessageId::new("delegate-child-final").expect("message id")),
            finished_at_ms: 2_300,
        })
        .expect("settle child");
    // 正式 child 结算已释放控制；父交换仍未完成，恢复必须只依赖回执位置与文件。
    assert_eq!(
        engine
            .connection
            .execute(
                "DELETE FROM child_tasks WHERE child_task_id=?1",
                [child_id.as_str()]
            )
            .unwrap(),
        0
    );
    drop(engine);

    let mut reopened = open_engine(&root);
    let recovered = reopened.load_runtime().expect("recover runtime");
    assert!(recovered.child_tasks.is_empty());
    assert_eq!(
        recovered.child_history[0].1.status,
        Some(ChildTaskStatus::Completed)
    );
    assert_eq!(recovered.runs[0].status, RunStatus::Running);
    let conversation = reopened
        .load_conversation(&session_id("s-delegate-complete"))
        .expect("parent conversation");
    let ConversationMessage::Tool(tool) = &conversation.messages[1] else {
        panic!("delegate recovery must append one tool result");
    };
    assert_eq!(tool.result.status, ToolResultStatus::Success);
    let Some(content) = tool.result.content.as_single_json() else {
        panic!("completed child result must remain structured");
    };
    assert_eq!(content["task_id"], child_id.as_str());
    assert_eq!(content["result"], "recovered answer");
    assert_eq!(
        reopened
            .connection
            .query_row("SELECT COUNT(*) FROM pending_tool_starts", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn startup_interrupts_running_child_before_rebuilding_parent_result() {
    let root = tempfile::tempdir().expect("tempdir");
    let mut engine = open_engine(&root);
    seed_session_and_run(&mut engine, "s-delegate-running", "r-delegate-running");
    engine
        .connection
        .execute(
            "UPDATE runs SET status = 'running', started_at_ms = 1_500
             WHERE run_id = 'r-delegate-running'",
            [],
        )
        .expect("mark parent running");
    engine
        .begin_tool_exchange(pending_delegate_exchange(
            "s-delegate-running",
            "r-delegate-running",
            "receipt-delegate-running",
        ))
        .expect("begin delegate exchange");
    start_tool(
        &mut engine,
        "s-delegate-running",
        "r-delegate-running",
        "receipt-delegate-running",
    );
    let child_id = child_task_id("ct-delegate-running");
    engine
        .create_child_task(NewStoredChildTask {
            context_management_mode: agent_model::ContextManagementMode::LocalSummary,
            context_window_tokens: 8192,
            child_task_id: child_id.clone(),
            session_id: session_id("s-delegate-running"),
            parent_run_id: run_id("r-delegate-running"),
            parent_tool_call_id: assistant_protocol::ToolCallId::new("call-1").expect("call id"),
            title: "recover running child".to_owned(),
            system_prompt: SystemPromptSnapshot::new(vec!["child".to_owned()]),
            agent_variant: assistant_protocol::AgentVariant::Build,
            created_at_ms: 2_100,
        })
        .expect("create child");
    engine
        .start_child_task(ChildTaskStart {
            operation_id: "start-running-child".to_owned(),
            child_task_id: child_id.clone(),
            session_id: session_id("s-delegate-running"),
            message: raw_user_message("running-child-user", "inspect"),
            started_at_ms: 2_200,
        })
        .expect("start child");
    drop(engine);

    let mut reopened = open_engine(&root);
    let recovered = reopened.load_runtime().expect("recover runtime");
    assert_eq!(
        recovered.child_history[0].1.status,
        Some(ChildTaskStatus::Interrupted)
    );
    assert_eq!(recovered.runs[0].status, RunStatus::Running);
    let conversation = reopened
        .load_conversation(&session_id("s-delegate-running"))
        .expect("parent conversation");
    let ConversationMessage::Tool(tool) = &conversation.messages[1] else {
        panic!("delegate recovery must append one tool result");
    };
    let Some(content) = tool.result.content.as_single_json() else {
        panic!("interrupted child result must remain structured");
    };
    assert_eq!(content["error"]["details"]["task_id"], child_id.as_str());
    assert_eq!(content["error"]["details"]["code"], "interrupted");
}

#[test]
fn startup_commits_ready_tool_exchange_with_its_recorded_results() {
    let root = tempfile::tempdir().expect("tempdir");
    let mut engine = open_engine(&root);
    seed_session_and_run(&mut engine, "s-ready", "r-ready");
    engine
        .connection
        .execute(
            "UPDATE runs SET status = 'running', started_at_ms = 1_500 WHERE run_id = 'r-ready'",
            [],
        )
        .expect("mark run running");
    engine
        .begin_tool_exchange(pending_tool_exchange("s-ready", "r-ready", "receipt-ready"))
        .expect("begin tool exchange");
    start_tool(&mut engine, "s-ready", "r-ready", "receipt-ready");
    engine
        .connection
        .execute(
            "UPDATE pending_tool_exchanges SET state = 'ready', results_json = ?1
             WHERE receipt_id = 'receipt-ready'",
            [serde_json::to_string(&tool_results()).expect("encode results")],
        )
        .expect("mark ready fixture");
    drop(engine);

    let mut reopened = open_engine(&root);
    let recovered = reopened.load_runtime().expect("recover ready exchange");
    assert_eq!(
        recovered.runs[0].status,
        assistant_protocol::RunStatus::Running
    );
    assert_eq!(
        reopened
            .load_conversation(&session_id("s-ready"))
            .expect("load recovered conversation")
            .messages,
        tool_exchange_with_ids("assistant-tool", "call-1", "toolmsg_receipt-ready_1")
    );
    assert_eq!(
        reopened
            .connection
            .query_row("SELECT COUNT(*) FROM pending_tool_exchanges", [], |row| row
                .get::<_, i64>(0))
            .expect("count pending"),
        0
    );
    assert_eq!(
        reopened
            .connection
            .query_row("SELECT COUNT(*) FROM pending_tool_starts", [], |row| row
                .get::<_, i64>(0))
            .expect("count pending starts"),
        0
    );
}

#[test]
fn startup_rewrites_legacy_ready_tool_id_that_conflicts_with_history() {
    let root = tempfile::tempdir().expect("tempdir");
    let mut engine = open_engine(&root);
    seed_session_and_run(&mut engine, "s-legacy-ready", "r-legacy-ready");
    engine
        .append_messages(AppendRequest {
            operation_id: "append-prior-tool".to_owned(),
            session_id: session_id("s-legacy-ready"),
            run_id: run_id("r-legacy-ready"),
            messages: tool_exchange_with_ids("assistant-prior", "call-prior", "toolmsg_1"),
            message_step: Some(1),
            created_at_ms: 1_400,
        })
        .expect("append prior exchange");
    engine
        .connection
        .execute(
            "UPDATE runs SET status = 'running', started_at_ms = 1_500
             WHERE run_id = 'r-legacy-ready'",
            [],
        )
        .expect("mark run running");
    engine
        .begin_tool_exchange(pending_tool_exchange(
            "s-legacy-ready",
            "r-legacy-ready",
            "receipt-legacy-ready",
        ))
        .expect("begin tool exchange");
    start_tool(
        &mut engine,
        "s-legacy-ready",
        "r-legacy-ready",
        "receipt-legacy-ready",
    );
    let legacy_results = tool_exchange_with_ids("unused", "call-1", "toolmsg_1")
        .into_iter()
        .filter_map(|message| match message {
            ConversationMessage::Tool(message) => Some(message),
            _ => None,
        })
        .collect::<Vec<_>>();
    engine
        .connection
        .execute(
            "UPDATE pending_tool_exchanges SET state = 'ready', results_json = ?1
             WHERE receipt_id = 'receipt-legacy-ready'",
            [serde_json::to_string(&legacy_results).expect("encode legacy results")],
        )
        .expect("mark legacy ready fixture");
    drop(engine);

    let mut reopened = open_engine(&root);
    let recovered = reopened
        .load_runtime()
        .expect("recover legacy ready exchange");
    assert_eq!(recovered.runs[0].status, RunStatus::Running);
    let mut expected = tool_exchange_with_ids("assistant-prior", "call-prior", "toolmsg_1");
    expected.extend(tool_exchange_with_ids(
        "assistant-tool",
        "call-1",
        "toolmsg_receipt-legacy-ready_1",
    ));
    assert_eq!(
        reopened
            .load_conversation(&session_id("s-legacy-ready"))
            .expect("load recovered conversation")
            .messages,
        expected
    );
    assert_eq!(
        reopened
            .connection
            .query_row("SELECT COUNT(*) FROM pending_tool_exchanges", [], |row| row
                .get::<_, i64>(0))
            .expect("count pending"),
        0
    );
}

#[test]
fn host_recovery_returns_nonterminal_run_for_runtime_settlement() {
    let root = tempfile::tempdir().expect("tempdir");
    let mut engine = open_engine(&root);
    seed_session_and_run(&mut engine, "s-interrupted", "r-interrupted");
    engine
        .connection
        .execute(
            "UPDATE runs SET status = 'running', started_at_ms = 1002
             WHERE run_id = 'r-interrupted'",
            [],
        )
        .expect("mark run running");

    let recovered = engine.load_runtime().expect("recover runtime");
    assert_eq!(recovered.runs.len(), 1);
    assert_eq!(
        recovered.runs[0].status,
        assistant_protocol::RunStatus::Running
    );
    assert!(recovered.runs[0].finished_at_ms.is_none());
}

#[test]
fn startup_finishes_staged_run_start_before_runtime_settlement() {
    let root = tempfile::tempdir().expect("tempdir");
    let mut engine = open_engine(&root);
    seed_session_and_run(&mut engine, "s-start", "r-start");
    let shell = assistant_runtime::FrozenShellEnvironment {
        kind: assistant_protocol::ShellKind::Powershell7,
        operating_system: "windows".to_owned(),
        program: "C:/Program Files/PowerShell/7/pwsh.exe".to_owned(),
        fixed_args: vec!["-NoProfile".to_owned(), "-Command".to_owned()],
        command_prefix: "[Console]::OutputEncoding = [Text.UTF8Encoding]::new(); ".to_owned(),
        dialect: "PowerShell 7".to_owned(),
    };
    engine
        .connection
        .execute(
            "UPDATE inputs
             SET state = 'queued', queued_message_json = '{}', agent_shell_target = 'powershell_7'
             WHERE input_id = 'input-r-start'",
            [],
        )
        .expect("restore queued input fixture");
    engine
        .stage_append_for(
            AppendRequest {
                message_step: None,
                operation_id: "operation-start".to_owned(),
                session_id: session_id("s-start"),
                run_id: run_id("r-start"),
                messages: vec![user_message("user-r-start", "hello")],
                created_at_ms: 2_000,
            },
            AppendPurpose::UserMessage {
                reuse_committed_input: false,
                input_id: None,
                context_management_mode: agent_model::ContextManagementMode::LocalSummary,
                shell: Some(shell.clone()),
                reasoning_effort: None,
            },
        )
        .expect("stage run start");
    drop(engine);

    let mut reopened = open_engine(&root);
    let recovered = reopened.load_runtime().expect("recover staged run start");
    assert_eq!(
        recovered.runs[0].status,
        assistant_protocol::RunStatus::Running
    );
    let input_state: String = reopened
        .connection
        .query_row(
            "SELECT state FROM inputs WHERE input_id = 'input-r-start'",
            [],
            |row| row.get(0),
        )
        .expect("query recovered input");
    assert_eq!(input_state, "committed");
    assert_eq!(recovered.sessions[0].message_count, 1);
    assert_eq!(recovered.runs[0].message_ids.len(), 1);
    assert_eq!(recovered.runs[0].shell.as_ref(), Some(&shell));
    assert_eq!(recovered.sessions[0].agent_shell_kind, Some(shell.kind));
    // 再次打开不得重新探测解释器或重复提交正文。
    drop(reopened);
    let recovered_again = open_engine(&root).load_runtime().unwrap();
    assert_eq!(recovered_again.runs[0].shell.as_ref(), Some(&shell));
    assert_eq!(recovered_again.sessions[0].message_count, 1);
}

#[test]
fn startup_finishes_staged_terminal_message_and_run_status_together() {
    let root = tempfile::tempdir().expect("tempdir");
    let mut engine = open_engine(&root);
    seed_session_and_run(&mut engine, "s-settle", "r-settle");
    engine
        .append_messages(AppendRequest {
            message_step: None,
            operation_id: "operation-user".to_owned(),
            session_id: session_id("s-settle"),
            run_id: run_id("r-settle"),
            messages: vec![user_message("user-r-settle", "hello")],
            created_at_ms: 2_000,
        })
        .expect("append user fixture");
    engine
        .connection
        .execute(
            "UPDATE runs SET status = 'running', started_at_ms = 2000
             WHERE run_id = 'r-settle'",
            [],
        )
        .expect("mark fixture running");
    engine
        .stage_append_for(
            AppendRequest {
                message_step: None,
                operation_id: "operation-settle".to_owned(),
                session_id: session_id("s-settle"),
                run_id: run_id("r-settle"),
                messages: vec![assistant_message("assistant-r-settle", "done")],
                created_at_ms: 3_000,
            },
            AppendPurpose::RunSettlement {
                status: assistant_protocol::RunStatus::Completed,
                cancel_requested: false,
                error: None,
                queued_user_message: None,
                goal_effect: None,
                proxy_report: None,
            },
        )
        .expect("stage run settlement");
    drop(engine);

    let mut reopened = open_engine(&root);
    let recovered = reopened.load_runtime().expect("recover staged settlement");
    assert!(recovered.runs.is_empty());
    assert_eq!(
        recovered.run_history[0].1.status,
        Some(assistant_protocol::RunStatus::Completed)
    );
    assert_eq!(recovered.sessions[0].message_count, 2);
    assert_eq!(
        reopened
            .load_conversation_history(ConversationOwner::MainSession {
                session_id: session_id("s-settle"),
            })
            .unwrap()
            .facts
            .message_origins
            .len(),
        2
    );
    assert_eq!(
        reopened
            .load_conversation(&session_id("s-settle"))
            .expect("load settled conversation")
            .messages
            .len(),
        2
    );
}

#[test]
fn queued_input_settlement_rejects_mismatch_without_partial_write_then_commits_atomically() {
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    seed_session_and_run(&mut engine, "s-prestart", "r-prestart");
    let queued = raw_user_message("user-r-prestart", "preserve the original input");
    engine
        .connection
        .execute(
            "UPDATE inputs SET state = 'queued', queued_message_json = ?1
             WHERE input_id = 'input-r-prestart'",
            [serde_json::to_string(&queued).expect("queued message")],
        )
        .expect("restore queued input");
    let mismatched = raw_user_message("user-r-prestart", "different body");
    let error = engine
        .settle_run(StoredRunSettlement {
            operation_id: "settle-prestart-mismatch".to_owned(),
            run_id: run_id("r-prestart"),
            session_id: session_id("s-prestart"),
            status: RunStatus::Failed,
            cancel_requested: false,
            error: None,
            queued_user_message: Some(mismatched),
            messages: vec![assistant_message("assistant-prestart", "not committed")],
            message_step: None,
            goal_effect: None,
            proxy_report: None,
            finished_at_ms: 2_000,
        })
        .expect_err("mismatched queued message must fail before append");
    assert_eq!(error.kind(), StoreErrorKind::Conflict);
    let (input_state, run_status): (String, String) = engine
        .connection
        .query_row(
            "SELECT inputs.state, runs.status
             FROM runs JOIN inputs ON inputs.input_id = runs.input_id
             WHERE runs.run_id = 'r-prestart'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("unchanged run input");
    assert_eq!(
        (input_state.as_str(), run_status.as_str()),
        ("queued", "accepted")
    );
    assert!(
        engine
            .load_conversation(&session_id("s-prestart"))
            .expect("unchanged conversation")
            .messages
            .is_empty()
    );
    assert_eq!(engine.staged_append_count().expect("staged count"), 0);

    engine
        .settle_run(StoredRunSettlement {
            operation_id: "settle-prestart".to_owned(),
            run_id: run_id("r-prestart"),
            session_id: session_id("s-prestart"),
            status: RunStatus::Failed,
            cancel_requested: false,
            error: None,
            queued_user_message: Some(queued.clone()),
            messages: vec![assistant_message("assistant-prestart", "visible failure")],
            message_step: None,
            goal_effect: None,
            proxy_report: None,
            finished_at_ms: 2_001,
        })
        .expect("settle queued input atomically");
    let recovered = engine.load_runtime().expect("load settled runtime");
    assert_eq!(
        recovered.inputs[0].state,
        assistant_runtime::StoredInputState::Committed
    );
    assert!(recovered.inputs[0].queued_message.is_none());
    assert!(recovered.runs.is_empty());
    assert_eq!(recovered.run_history[0].1.status, Some(RunStatus::Failed));
    assert_eq!(
        engine
            .load_conversation_history(ConversationOwner::MainSession {
                session_id: session_id("s-prestart"),
            })
            .unwrap()
            .facts
            .message_origins
            .len(),
        2
    );
    assert_eq!(
        engine
            .load_conversation(&session_id("s-prestart"))
            .expect("settled conversation")
            .messages,
        [
            ConversationMessage::User(queued),
            assistant_message("assistant-prestart", "visible failure"),
        ]
    );
}

#[test]
fn normal_store_refuses_legacy_terminal_reconciliation_without_touching_other_queue() {
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    seed_session_and_run(&mut engine, "s-reconcile", "r-reconcile");
    let source = raw_user_message("user-r-reconcile", "recover me once");
    engine
        .connection
        .execute(
            "UPDATE inputs SET state = 'queued', queued_message_json = ?1
             WHERE input_id = 'input-r-reconcile'",
            [serde_json::to_string(&source).expect("source message")],
        )
        .expect("restore source queued input");
    engine
        .connection
        .execute(
            "UPDATE runs SET status = 'failed'
             WHERE run_id = 'r-reconcile'",
            [],
        )
        .expect("create historical terminal run");
    let unrelated_input_id = InputId::new("input-unrelated").expect("input id");
    let unrelated_run_id = run_id("r-unrelated");
    let unrelated = raw_user_message("user-unrelated", "leave me queued");
    engine
        .accept_and_claim_input(
            NewStoredInput {
                feedback_answer: None,
                agent_shell_target: None,
                input_id: unrelated_input_id.clone(),
                session_id: session_id("s-reconcile"),
                idempotency_key: None,
                agent_variant: assistant_protocol::AgentVariant::Build,
                origin: InputOrigin::User,
                goal_binding: None,
                cross_session: None,
                channel_source: Some(desktop_channel_source()),
                skill_activation: None,
                mcp_selection: None,
                message: unrelated.clone(),
                new_goal: None,
                resumed_goal: None,
                generated_title: None,
                accepted_at_ms: 2_100,
            },
            unrelated_run_id,
            assistant_protocol::ApprovalMode::Ask,
        )
        .expect("accept unrelated queue item");

    let error = engine
        .reconcile_terminal_run_input(StoredTerminalRunInputReconciliation {
            operation_id: "reconcile-wrong-input".to_owned(),
            run_id: run_id("r-reconcile"),
            session_id: session_id("s-reconcile"),
            input_id: unrelated_input_id.clone(),
            user_message: unrelated,
            recovered_at_ms: 3_000,
        })
        .expect_err("an unrelated queued input must not be repaired");
    assert_eq!(error.kind(), StoreErrorKind::Conflict);
    assert_eq!(engine.staged_append_count().expect("staged count"), 0);

    let reconciliation = StoredTerminalRunInputReconciliation {
        operation_id: "reconcile-terminal-input".to_owned(),
        run_id: run_id("r-reconcile"),
        session_id: session_id("s-reconcile"),
        input_id: InputId::new("input-r-reconcile").expect("input id"),
        user_message: source.clone(),
        recovered_at_ms: 3_001,
    };
    assert!(engine.reconcile_terminal_run_input(reconciliation).is_err());
    assert_eq!(engine.staged_append_count().unwrap(), 0);
    assert!(
        engine
            .load_conversation(&session_id("s-reconcile"))
            .unwrap()
            .messages
            .is_empty()
    );
    let queued = engine.load_inputs().unwrap();
    assert_eq!(queued.len(), 2);
    assert!(
        queued
            .iter()
            .all(|input| input.state == assistant_runtime::StoredInputState::Queued)
    );
    assert_eq!(
        queued
            .iter()
            .find(|input| input.input_id.as_str() == "input-r-reconcile")
            .unwrap()
            .queued_message,
        Some(source)
    );
    drop(engine);
    assert!(StorageEngine::open(root.path()).is_err());
}

#[test]
fn prestart_failure_user_message_input_and_terminal_state_recover_together() {
    for body_already_written in [false, true] {
        let root = TempDir::new().unwrap();
        let mut engine = open_engine(&root);
        seed_session_and_run(&mut engine, "shell-failure", "shell-failure-run");
        let queued = raw_user_message("user-shell-failure-run", "Switch Shell to Git Bash");
        engine.connection.execute(
            "UPDATE inputs SET state = 'queued', queued_message_json = ?1, agent_shell_target = 'git_bash' WHERE session_id = 'shell-failure'",
            [serde_json::to_string(&queued).unwrap()],
        ).unwrap();
        engine
            .connection
            .execute(
                "UPDATE sessions SET agent_shell_kind = 'cmd' WHERE session_id = 'shell-failure'",
                [],
            )
            .unwrap();
        let message = agent_types::ConversationMessage::User(agent_types::UserMessage {
            id: agent_types::MessageId::new("shell-failed-result").unwrap(),
            origin: agent_types::UserMessageOrigin::Runtime,
            transcript_visibility: agent_types::TranscriptVisibility::Visible,
            parts: vec![
                agent_types::UserPart::InternalContext(
                    agent_types::InternalContextPart::new(
                        agent_types::PartId::new("shell-failed-part").unwrap(),
                        "shell-failed-boundary",
                        "shell_switch_result",
                        "Shell switch failed; the previous binding is unchanged.",
                    )
                    .unwrap(),
                ),
                agent_types::UserPart::InternalContext(
                    agent_types::InternalContextPart::new(
                        agent_types::PartId::new("shell-previous-part").unwrap(),
                        "shell-previous-boundary",
                        "shell_switch_previous",
                        r#"{"previous_shell":"cmd"}"#,
                    )
                    .unwrap(),
                ),
            ],
        });
        let error = assistant_protocol::RuntimeErrorInfo::new(
            assistant_protocol::RuntimeErrorCode::Internal,
            "Shell unavailable",
        );
        engine
            .stage_append_for(
                AppendRequest {
                    operation_id: "shell-failure-settlement".to_owned(),
                    session_id: session_id("shell-failure"),
                    run_id: run_id("shell-failure-run"),
                    messages: vec![ConversationMessage::User(queued.clone()), message.clone()],
                    message_step: None,
                    created_at_ms: 3_000,
                },
                AppendPurpose::RunSettlement {
                    status: RunStatus::Failed,
                    cancel_requested: false,
                    error: Some(error.clone()),
                    queued_user_message: Some(queued.clone()),
                    goal_effect: None,
                    proxy_report: None,
                },
            )
            .unwrap();
        if body_already_written {
            engine
                .write_staged_append("shell-failure-settlement")
                .unwrap();
        }
        drop(engine);
        // 两个真实持久化断点，以及一次已恢复后的再次重开，都必须得到相同历史。
        for _ in 0..2 {
            let mut reopened = open_engine(&root);
            let restored = reopened
                .prepare_session_execution(&session_id("shell-failure"))
                .unwrap();
            assert_eq!(
                restored.state.sessions[0].agent_shell_kind,
                Some(assistant_protocol::ShellKind::Cmd)
            );
            assert_eq!(restored.state.sessions[0].message_count, 2);
            assert!(restored.state.runs.is_empty());
            assert_eq!(
                restored.state.run_history[0].1.status,
                Some(RunStatus::Failed)
            );
            assert_eq!(restored.state.run_history[0].1.error.as_ref(), Some(&error));
            assert!(restored.state.run_history[0].1.agent_shell_kind.is_none());
            assert_eq!(
                reopened
                    .load_conversation_history(ConversationOwner::MainSession {
                        session_id: session_id("shell-failure"),
                    })
                    .unwrap()
                    .facts
                    .message_origins
                    .into_iter()
                    .map(|origin| origin.message_id)
                    .collect::<Vec<_>>(),
                [
                    agent_types::MessageId::new("user-shell-failure-run").unwrap(),
                    agent_types::MessageId::new("shell-failed-result").unwrap(),
                ]
            );
            assert_eq!(
                restored.state.inputs[0].state,
                assistant_runtime::StoredInputState::Committed
            );
            assert!(restored.state.inputs[0].queued_message.is_none());
            assert_eq!(
                reopened
                    .load_conversation(&session_id("shell-failure"))
                    .unwrap()
                    .messages
                    .as_slice(),
                [ConversationMessage::User(queued.clone()), message.clone()]
            );
            assert_eq!(reopened.staged_append_count().unwrap(), 0);
        }
    }
}

#[tokio::test]
async fn shell_switch_forks_reopen_with_historical_results_and_without_source_runs() {
    verify_shell_fork_reopen(false).await;
}

#[tokio::test]
async fn failed_shell_switch_history_survives_retry_forks_and_reopen() {
    verify_shell_fork_reopen(true).await;
}

async fn verify_shell_fork_reopen(include_failed_attempt: bool) {
    use assistant_protocol::ShellKind;
    use std::sync::Arc;

    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.runtime-test");
    fs::create_dir_all(&base).unwrap();
    let root = tempfile::Builder::new()
        .prefix("f06-shell-fork-")
        .tempdir_in(fs::canonicalize(base).unwrap())
        .unwrap();
    let mut engine = open_engine(&root);
    seed_session_and_run(&mut engine, "shell-fork-source", "shell-source-run");
    // 该夹具后续经正式 Host 工厂 Fork，不能沿用纯 Store 测试的占位提示词。
    let prepared = crate::resources::HostResources::new(root.path())
        .unwrap()
        .session_environment_factory
        .create_environment(assistant_runtime::SessionEnvironmentFactoryRequest {
            session_id: &session_id("shell-fork-source"),
            workspace: None,
            memory_context: &assistant_runtime::MemoryContextSnapshot::default(),
        })
        .unwrap();
    assert_eq!(
        engine.load_sessions().unwrap()[0].environment,
        prepared.environment
    );
    assert_eq!(engine.connection.execute(
        "UPDATE sessions SET system_prompt_json = ?1 WHERE session_id = 'shell-fork-source'",
        [serde_json::to_string(&prepared.system_prompt).unwrap()],
    ).unwrap(), 1);
    let frozen = assistant_runtime::FrozenShellEnvironment {
        kind: ShellKind::Powershell7,
        operating_system: "windows".into(),
        program: "fixture-pwsh.exe".into(),
        fixed_args: vec!["-Command".into()],
        command_prefix: String::new(),
        dialect: "PowerShell".into(),
    };
    // 仅在临时库构造已完成切换的可靠源事实；后续 Fork 和投影均走正式 Runtime。
    engine.connection.execute("UPDATE sessions SET agent_shell_kind = 'powershell_7' WHERE session_id = 'shell-fork-source'", []).unwrap();
    engine.connection.execute("UPDATE inputs SET agent_shell_target = 'powershell_7' WHERE session_id = 'shell-fork-source'", []).unwrap();
    engine.connection.execute("UPDATE runs SET status = 'running', started_at_ms = 1100, shell_snapshot_json = ?1 WHERE run_id = 'shell-source-run'", [serde_json::to_string(&frozen).unwrap()]).unwrap();
    let failure = assistant_protocol::RuntimeErrorInfo::new(
        assistant_protocol::RuntimeErrorCode::Internal,
        "Shell unavailable at first attempt",
    );
    if include_failed_attempt {
        engine
            .connection
            .execute(
                "UPDATE runs SET attempt = 2 WHERE run_id = 'shell-source-run'",
                [],
            )
            .unwrap();
        engine.connection.execute("INSERT INTO runs (run_id, session_id, input_id, attempt, status, cancel_requested, created_at_ms) VALUES ('shell-failed-run', 'shell-fork-source', 'input-shell-source-run', 1, 'accepted', 0, 1000)", []).unwrap();
        let failed_message = UserMessage {
            id: MessageId::new("shell-failed-message").unwrap(),
            origin: UserMessageOrigin::Runtime,
            transcript_visibility: TranscriptVisibility::Visible,
            parts: vec![
                UserPart::InternalContext(
                    InternalContextPart::new(
                        PartId::new("failed-result-part").unwrap(),
                        "failed-result-boundary",
                        "shell_switch_result",
                        "Shell switch failed; the previous binding is unchanged.",
                    )
                    .unwrap(),
                ),
                UserPart::InternalContext(
                    InternalContextPart::new(
                        PartId::new("failed-old-part").unwrap(),
                        "failed-old-boundary",
                        "shell_switch_previous",
                        r#"{"previous_shell":"windows_powershell_51"}"#,
                    )
                    .unwrap(),
                ),
            ],
        };
        engine
            .append_messages(AppendRequest {
                operation_id: "shell-failed-history".into(),
                session_id: session_id("shell-fork-source"),
                run_id: run_id("shell-failed-run"),
                messages: vec![ConversationMessage::User(failed_message)],
                message_step: None,
                created_at_ms: 1050,
            })
            .unwrap();
        finish_fixture_run(
            &mut engine,
            "shell-fork-source",
            "shell-failed-run",
            RunStatus::Failed,
            Some(failure.clone()),
            1050,
        );
    }
    let mut message = raw_user_message(
        "user-shell-source-run",
        "Switch Agent Shell to PowerShell 7",
    );
    message.parts.push(UserPart::InternalContext(
        InternalContextPart::new(
            PartId::new("shell-old-part").unwrap(),
            "shell-old-boundary",
            "shell_switch_previous",
            r#"{"previous_shell":"windows_powershell_51"}"#,
        )
        .unwrap(),
    ));
    engine
        .append_messages(AppendRequest {
            operation_id: "shell-source-history".into(),
            session_id: session_id("shell-fork-source"),
            run_id: run_id("shell-source-run"),
            messages: vec![
                ConversationMessage::User(message),
                assistant_message("shell-fork-point", "done"),
            ],
            message_step: Some(1),
            created_at_ms: 1200,
        })
        .unwrap();
    finish_fixture_run(
        &mut engine,
        "shell-fork-source",
        "shell-source-run",
        RunStatus::Completed,
        None,
        1200,
    );
    drop(engine);

    let mut source_id = session_id("shell-fork-source");
    for generation in 0..3 {
        let store = Arc::new(LocalRuntimeStore::open(root.path(), 32).await.unwrap());
        let resources = crate::resources::HostResources::new(root.path()).unwrap();
        let runtime = assistant_runtime::AssistantRuntime::open_with_recall_key(
            assistant_runtime::RuntimeConfig::new(std::num::NonZeroUsize::new(32).unwrap()),
            Arc::new(crate::config_source::LocalConfigSource::new(
                root.path().join("config.toml"),
            )),
            resources.model_factory,
            resources.session_environment_factory,
            resources.skill_package_source,
            resources.run_tool_factory,
            resources.child_task_workspace_factory,
            store.clone(),
            store.clone(),
            [17; 32],
        )
        .await
        .unwrap();
        let view = runtime
            .get_session_view(assistant_protocol::GetSessionViewRequest {
                session_id: source_id.clone(),
            })
            .await
            .unwrap()
            .snapshot
            .value;
        assert_eq!(view.agent_shell_kind, Some(ShellKind::Powershell7));
        let page = runtime
            .list_conversation_page(assistant_protocol::ListConversationPageRequest {
                owner: ConversationOwner::MainSession {
                    session_id: source_id.clone(),
                },
                cursor: None,
                turn_limit: Some(30),
            })
            .await
            .unwrap()
            .snapshot
            .value;
        let results = page
            .items
            .iter()
            .filter_map(|item| match item {
                assistant_protocol::ConversationItem::ShellSwitchResult {
                    previous_shell,
                    shell,
                    run_id,
                    success,
                    error,
                    ..
                } => Some((
                    *previous_shell,
                    *shell,
                    run_id.clone(),
                    *success,
                    error.clone(),
                )),
                _ => None,
            })
            .collect::<Vec<_>>();
        let mut expected = Vec::new();
        if include_failed_attempt {
            expected.push((
                Some(ShellKind::WindowsPowershell51),
                ShellKind::Powershell7,
                (generation == 0).then(|| run_id("shell-failed-run")),
                false,
                Some(failure.clone()),
            ));
        }
        expected.push((
            Some(ShellKind::WindowsPowershell51),
            ShellKind::Powershell7,
            (generation == 0).then(|| run_id("shell-source-run")),
            true,
            None,
        ));
        assert_eq!(results, expected);
        let state = store.load_session_state(&source_id).await.unwrap();
        if generation > 0 {
            let environment = &state.state.sessions[0].environment;
            assert_eq!(
                environment.working_directory,
                environment.session_private_directory
            );
            assert!(!environment.working_directory.contains("shell-fork-source"));
            assert!(state.state.runs.is_empty());
            assert!(state.state.inputs.is_empty());
            let history = store.load_conversation(&source_id).await.unwrap();
            assert_eq!(
                serde_json::to_string(&history)
                    .unwrap()
                    .matches("inherited_shell_switch_result")
                    .count(),
                if include_failed_attempt { 2 } else { 1 }
            );
        }
        if generation < 2 {
            source_id = runtime
                .fork_session(assistant_protocol::ForkSessionRequest {
                    session_id: source_id,
                    fork_point: assistant_protocol::MessageId::new("shell-fork-point").unwrap(),
                    expected_generation: view.conversation_generation,
                })
                .await
                .unwrap()
                .session
                .session_id;
        }
        runtime.shutdown(Default::default()).await.unwrap();
    }
}

#[test]
fn conflicting_append_tail_isolated_to_its_session() {
    let root = tempfile::tempdir().expect("tempdir");
    let mut engine = open_engine(&root);
    seed_session_and_run(&mut engine, "s-broken", "r-broken");
    let healthy = new_session("s-healthy", &engine.sessions_directory);
    engine
        .create_session(healthy)
        .expect("create healthy session");
    engine
        .stage_append(append_request("operation-broken", "s-broken", "r-broken"))
        .expect("stage append");
    let broken_path = body_path(
        &engine
            .session_directory(&session_id("s-broken"))
            .expect("session directory"),
        1,
    );
    let mut file = OpenOptions::new()
        .append(true)
        .open(broken_path)
        .expect("open broken body");
    file.write_all(b"conflicting bytes")
        .expect("write conflicting tail");
    file.sync_data().expect("sync conflicting tail");
    drop(engine);

    let mut reopened = open_engine(&root);
    let recovered = reopened.load_runtime().expect("recover runtime");
    let broken = recovered
        .sessions
        .iter()
        .find(|session| session.session_id.as_str() == "s-broken")
        .expect("broken session");
    let healthy = recovered
        .sessions
        .iter()
        .find(|session| session.session_id.as_str() == "s-healthy")
        .expect("healthy session");
    assert_eq!(
        broken.conversation_state,
        StoredConversationState::Unavailable
    );
    assert_eq!(
        healthy.conversation_state,
        StoredConversationState::Available
    );
    assert_eq!(
        reopened
            .load_conversation(&broken.session_id)
            .expect_err("broken body remains unavailable")
            .kind(),
        StoreErrorKind::InvalidData
    );
    assert!(
        reopened
            .load_conversation(&healthy.session_id)
            .expect("healthy conversation")
            .messages
            .is_empty()
    );
    assert_eq!(reopened.staged_append_count().expect("staged count"), 1);
}

#[test]
fn generation_switch_keeps_old_authority_until_sqlite_commit() {
    let root = tempfile::tempdir().expect("tempdir");
    let mut engine = open_engine(&root);
    seed_session_and_run(&mut engine, "s-rewrite", "r-rewrite");
    engine
        .append_messages(append_request(
            "operation-original",
            "s-rewrite",
            "r-rewrite",
        ))
        .expect("append original");
    let replacement = ConversationSnapshot::new(vec![user_message("message-new", "replacement")]);
    let plan = engine
        .begin_replacement(session_id("s-rewrite"), replacement.clone(), 2)
        .expect("write replacement generation");
    drop(engine);

    let mut reopened = open_engine(&root);
    assert_eq!(
        reopened
            .load_conversation(&session_id("s-rewrite"))
            .expect("old authority")
            .messages
            .len(),
        2
    );
    drop(reopened);

    let mut switched = open_engine(&root);
    switch_generation_without_cleanup(&mut switched.connection, &plan);
    drop(switched);
    let mut authoritative = open_engine(&root);
    assert_eq!(
        authoritative
            .load_conversation(&session_id("s-rewrite"))
            .expect("new authority"),
        replacement
    );
}

#[test]
fn committed_generation_replaces_message_count_and_removes_old_body() {
    let root = tempfile::tempdir().expect("tempdir");
    let mut engine = open_engine(&root);
    seed_session_and_run(&mut engine, "s-commit", "r-commit");
    engine
        .append_messages(append_request("operation-old", "s-commit", "r-commit"))
        .expect("append original");
    let replacement = ConversationSnapshot::new(vec![user_message("message-only", "replacement")]);
    let plan = engine
        .begin_replacement(session_id("s-commit"), replacement.clone(), 2)
        .expect("begin replacement");
    let old_path = body_path(
        &engine
            .session_directory(&session_id("s-commit"))
            .expect("session directory"),
        plan.previous_generation,
    );
    engine
        .commit_replacement(&plan)
        .expect("commit replacement");
    assert!(!old_path.exists());
    let recovered = engine.load_runtime().expect("load runtime");
    assert_eq!(recovered.sessions[0].body_generation, plan.new_generation);
    assert_eq!(recovered.sessions[0].message_count, 1);
    assert_eq!(
        engine
            .load_conversation(&session_id("s-commit"))
            .expect("load replacement"),
        replacement
    );
}

#[test]
fn active_run_context_replacement_switches_generation_without_rewriting_run_relations() {
    let root = tempfile::tempdir().expect("tempdir");
    let mut engine = open_engine(&root);
    seed_session_and_run(&mut engine, "s-compact-run", "r-compact-run");
    engine
        .connection
        .execute(
            "UPDATE runs SET status = 'running', started_at_ms = 1_100 WHERE run_id = 'r-compact-run'",
            [],
        )
        .expect("activate run");
    engine
        .append_messages(append_request(
            "operation-compact-run-old",
            "s-compact-run",
            "r-compact-run",
        ))
        .expect("append original");
    engine
        .append_messages(append_request(
            "operation-compact-run-retained",
            "s-compact-run",
            "r-compact-run",
        ))
        .expect("append retained turn");
    let original = engine
        .load_conversation(&session_id("s-compact-run"))
        .expect("original conversation");
    let mut replacement_messages =
        vec![context_summary("summary-compact-run", "older run context")];
    replacement_messages.extend_from_slice(&original.messages[2..]);
    let replacement = ConversationSnapshot::new(replacement_messages);

    let committed = engine
        .replace_context(ContextReplacement {
            target: ContextReplacementTarget::Run {
                session_id: session_id("s-compact-run"),
                run_id: run_id("r-compact-run"),
            },
            conversation: replacement.clone(),
            system_prompt: None,
            changed_at_ms: 3_000,
        })
        .expect("replace active run context");
    assert_eq!(committed.product_message_count, 5);

    let generation: i64 = engine
        .connection
        .query_row(
            "SELECT body_generation FROM sessions WHERE session_id = 's-compact-run'",
            [],
            |row| row.get(0),
        )
        .expect("session generation");
    let status: String = engine
        .connection
        .query_row(
            "SELECT status FROM runs WHERE run_id = 'r-compact-run'",
            [],
            |row| row.get(0),
        )
        .expect("run status");
    assert_eq!(generation, 2);
    assert_eq!(status, "running");
    let mut expected_messages = original.messages[..2].to_vec();
    expected_messages.extend_from_slice(&replacement.messages);
    let expected = ConversationSnapshot::new(expected_messages);
    assert_eq!(
        engine
            .load_conversation(&session_id("s-compact-run"))
            .expect("replacement conversation"),
        expected
    );
    assert_eq!(
        assistant_runtime::execution_context_from_product_history(&expected),
        replacement
    );
    let product_window = engine
        .load_conversation_window(ConversationWindowRequest {
            owner: ConversationOwner::MainSession {
                session_id: session_id("s-compact-run"),
            },
            generation: 2,
            end: assistant_runtime::ConversationWindowEnd::Latest,
            turn_limit: 20,
        })
        .expect("product window after replacement");
    assert_eq!(product_window.total, 5);
    assert_eq!(product_window.conversation, expected);

    engine
        .append_messages(append_request(
            "operation-compact-run-third",
            "s-compact-run",
            "r-compact-run",
        ))
        .expect("append after first compaction");
    let before_second = engine
        .load_conversation(&session_id("s-compact-run"))
        .expect("history before second compaction");
    let mut second_replacement_messages = vec![context_summary(
        "summary-compact-run-second",
        "context through the second turn",
    )];
    second_replacement_messages.extend_from_slice(&before_second.messages[5..]);
    let mut second_replacement = ConversationSnapshot::new(second_replacement_messages);
    let ConversationMessage::ContextSummary(summary) = &mut second_replacement.messages[0] else {
        unreachable!("replacement starts with context summary")
    };
    summary.compacted_usage = Some(TokenUsage {
        input_tokens: 100,
        output_tokens: 20,
        total_tokens: 120,
        cached_input_tokens: Some(40),
        reasoning_tokens: Some(5),
    });
    summary.usage_adjustment = Some(ContextUsageAdjustment::Unavailable);
    summary.programmatic_context = Some(
        r#"{"kind":"pinned_memory_delta","version":1,"upserts":[],"deleted_ids":["memory-old"]}"#
            .to_owned(),
    );
    let second_committed = engine
        .replace_context(ContextReplacement {
            target: ContextReplacementTarget::Run {
                session_id: session_id("s-compact-run"),
                run_id: run_id("r-compact-run"),
            },
            conversation: second_replacement.clone(),
            system_prompt: None,
            changed_at_ms: 4_000,
        })
        .expect("replace active run context a second time");
    assert_eq!(second_committed.result_generation, 3);
    assert_eq!(second_committed.product_message_count, 8);
    let mut final_messages = before_second.messages[..5].to_vec();
    final_messages.extend_from_slice(&second_replacement.messages);
    let final_history = ConversationSnapshot::new(final_messages);
    assert_eq!(
        engine
            .load_conversation(&session_id("s-compact-run"))
            .expect("history after second compaction"),
        final_history
    );
    assert_eq!(
        assistant_runtime::execution_context_from_product_history(&final_history),
        second_replacement
    );

    drop(engine);
    let mut reopened = open_engine(&root);
    let recovered = reopened.load_runtime().expect("recover compacted runtime");
    assert_eq!(recovered.sessions[0].message_count, 8);
    let reopened_history = reopened
        .load_conversation(&session_id("s-compact-run"))
        .expect("conversation after restart");
    assert_eq!(reopened_history, final_history);
    let reopened_context =
        assistant_runtime::execution_context_from_product_history(&reopened_history);
    let ConversationMessage::ContextSummary(reopened_summary) = &reopened_context.messages[0]
    else {
        unreachable!("reopened context starts with summary")
    };
    assert_eq!(
        reopened_summary
            .compacted_usage
            .as_ref()
            .unwrap()
            .total_tokens,
        120
    );
    assert_eq!(
        reopened_summary.usage_adjustment,
        Some(ContextUsageAdjustment::Unavailable)
    );
    assert!(reopened_summary.programmatic_context.is_some());
    let latest_page = reopened
        .load_conversation_window(ConversationWindowRequest {
            owner: ConversationOwner::MainSession {
                session_id: session_id("s-compact-run"),
            },
            generation: 3,
            end: assistant_runtime::ConversationWindowEnd::Latest,
            turn_limit: 3,
        })
        .expect("latest product page after restart");
    assert_eq!(latest_page.total, 8);
    assert_eq!(latest_page.start, 0);
    assert_eq!(latest_page.conversation, final_history);
}

#[test]
fn idle_session_compaction_commits_generation_and_receipt_atomically() {
    let root = tempfile::tempdir().expect("tempdir");
    let mut engine = open_engine(&root);
    seed_session_and_run(&mut engine, "s-idle-compact", "r-idle-compact");
    engine
        .append_messages(append_request(
            "idle-compact-old",
            "s-idle-compact",
            "r-idle-compact",
        ))
        .expect("append old turn");
    engine
        .append_messages(append_request(
            "idle-compact-retained",
            "s-idle-compact",
            "r-idle-compact",
        ))
        .expect("append retained turn");
    finish_fixture_run(
        &mut engine,
        "s-idle-compact",
        "r-idle-compact",
        RunStatus::Completed,
        None,
        1500,
    );
    let original = engine
        .load_conversation(&session_id("s-idle-compact"))
        .expect("original conversation");
    let operation_id = IdempotencyKey::new("idle-compact-operation").expect("operation id");
    let preparation = SessionHistoryCompactionPreparation {
        operation_id: operation_id.clone(),
        session_id: session_id("s-idle-compact"),
        expected_generation: 1,
        created_at_ms: 2_000,
    };
    assert_eq!(
        engine
            .prepare_session_compaction(preparation.clone())
            .expect("prepare compact"),
        SessionHistoryCompactionPreparationResult::Prepared
    );
    let mut replacement_messages = vec![context_summary(
        "idle-compact-summary",
        "older session context",
    )];
    replacement_messages.extend_from_slice(&original.messages[2..]);
    let replacement = ConversationSnapshot::new(replacement_messages);
    let rebuilt = agent_model::SystemPromptSnapshot::new(vec!["rebuilt".to_owned()]);
    let request = |expected_generation| ContextReplacement {
        target: ContextReplacementTarget::IdleSession {
            session_id: session_id("s-idle-compact"),
            expected_generation,
            operation_id: operation_id.clone(),
            compacted_message_count: 4,
            retained_message_count: 1,
        },
        conversation: replacement.clone(),
        system_prompt: Some(rebuilt.clone()),
        changed_at_ms: 3_000,
    };
    let stored_prompt = |engine: &StorageEngine| -> String {
        engine
            .connection
            .query_row(
                "SELECT system_prompt_json FROM sessions WHERE session_id = 's-idle-compact'",
                [],
                |row| row.get(0),
            )
            .expect("stored prompt")
    };
    // 正文没有换成时，提示词也保持原样。
    let previous_prompt = stored_prompt(&engine);
    assert!(engine.replace_context(request(9)).is_err());
    assert_eq!(stored_prompt(&engine), previous_prompt);
    let committed = engine
        .replace_context(request(1))
        .expect("commit idle compact");
    assert_eq!(
        stored_prompt(&engine),
        serde_json::to_string(&rebuilt).expect("rebuilt prompt")
    );
    assert_eq!(committed.source_generation, 1);
    assert_eq!(committed.result_generation, 2);
    assert_eq!(committed.product_message_count, 5);
    let mut expected_messages = original.messages[..2].to_vec();
    expected_messages.extend_from_slice(&replacement.messages);
    let expected = ConversationSnapshot::new(expected_messages);
    assert_eq!(
        engine
            .load_conversation(&session_id("s-idle-compact"))
            .expect("load compacted conversation"),
        expected
    );
    assert_eq!(
        engine
            .prepare_session_compaction(preparation)
            .expect("idempotent compact result"),
        SessionHistoryCompactionPreparationResult::Completed(CompactSessionOutcome::Compacted {
            source_generation: 1,
            result_generation: 2,
            compacted_message_count: 4,
            retained_message_count: 1,
        })
    );
    let receipt: (String, i64, i64, i64) = engine
        .connection
        .query_row(
            "SELECT state, result_generation, compacted_message_count, retained_message_count
             FROM session_history_operations WHERE operation_id = ?1",
            [operation_id.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .expect("compact receipt");
    assert_eq!(receipt, ("completed".to_owned(), 2, 4, 1));

    drop(engine);
    let mut reopened = open_engine(&root);
    let recovered = reopened.load_runtime().expect("recover compacted session");
    assert_eq!(recovered.sessions[0].message_count, 5);
    assert_eq!(
        reopened
            .load_conversation(&session_id("s-idle-compact"))
            .expect("load compacted conversation after restart"),
        expected
    );
}

#[test]
fn preparing_manual_compaction_recovers_as_interrupted_without_switching_generation() {
    let root = tempfile::tempdir().expect("tempdir");
    let mut engine = open_engine(&root);
    let sessions_directory = engine.sessions_directory.clone();
    engine
        .create_session(new_session("s-compact-recovery", &sessions_directory))
        .expect("create session");
    engine
        .prepare_session_compaction(SessionHistoryCompactionPreparation {
            operation_id: IdempotencyKey::new("compact-recovery").expect("operation id"),
            session_id: session_id("s-compact-recovery"),
            expected_generation: 1,
            created_at_ms: 2_000,
        })
        .expect("prepare compact");
    drop(engine);

    let mut reopened = open_engine(&root);
    reopened.load_runtime().expect("recover runtime");
    let (state, generation): (String, i64) = reopened
        .connection
        .query_row(
            "SELECT operation.state, session.body_generation
             FROM session_history_operations operation
             JOIN sessions session ON session.session_id = operation.session_id
             WHERE operation.operation_id = 'compact-recovery'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("recovered compact receipt");
    assert_eq!(state, "interrupted");
    assert_eq!(generation, 1);
}

#[test]
fn running_child_context_replacement_switches_only_child_generation() {
    let root = tempfile::tempdir().expect("tempdir");
    let mut engine = open_engine(&root);
    seed_session_and_run(&mut engine, "s-compact-child", "r-compact-child");
    let child_id = child_task_id("ct-compact-child");
    engine
        .create_child_task(NewStoredChildTask {
            context_management_mode: agent_model::ContextManagementMode::LocalSummary,
            context_window_tokens: 8192,
            child_task_id: child_id.clone(),
            session_id: session_id("s-compact-child"),
            parent_run_id: run_id("r-compact-child"),
            parent_tool_call_id: assistant_protocol::ToolCallId::new("delegate-compact")
                .expect("call id"),
            title: "compact child".to_owned(),
            system_prompt: SystemPromptSnapshot::new(vec!["child prompt".to_owned()]),
            agent_variant: assistant_protocol::AgentVariant::Build,
            created_at_ms: 2_000,
        })
        .expect("create child");
    engine
        .start_child_task(ChildTaskStart {
            operation_id: "start-compact-child".to_owned(),
            child_task_id: child_id.clone(),
            session_id: session_id("s-compact-child"),
            message: raw_user_message("child-original", "long child task"),
            started_at_ms: 2_100,
        })
        .expect("start child");
    let original = engine
        .load_child_conversation(&session_id("s-compact-child"), &child_id)
        .expect("original child conversation");
    let replacement = ConversationSnapshot::new(vec![
        context_summary("child-summary", "earlier child context"),
        original.messages[0].clone(),
    ]);

    let committed = engine
        .replace_context(ContextReplacement {
            target: ContextReplacementTarget::ChildTask {
                session_id: session_id("s-compact-child"),
                child_task_id: child_id.clone(),
            },
            conversation: replacement.clone(),
            system_prompt: None,
            changed_at_ms: 3_000,
        })
        .expect("replace child context");
    assert_eq!(committed.product_message_count, 2);

    let tasks = engine.load_child_tasks().expect("load child tasks");
    assert_eq!(tasks[0].body_generation, 2);
    assert_eq!(tasks[0].status, ChildTaskStatus::Running);
    assert_eq!(
        engine
            .load_child_conversation(&session_id("s-compact-child"), &child_id)
            .expect("child replacement"),
        replacement
    );

    assert_eq!(tasks[0].context_window_tokens, Some(8192));
    let second = ConversationSnapshot::new(vec![
        context_summary("child-summary-2", "second summary"),
        original.messages[0].clone(),
    ]);
    engine
        .replace_context(ContextReplacement {
            target: ContextReplacementTarget::ChildTask {
                session_id: session_id("s-compact-child"),
                child_task_id: child_id.clone(),
            },
            conversation: second.clone(),
            system_prompt: None,
            changed_at_ms: 4_000,
        })
        .expect("second child compaction");
    assert_eq!(engine.load_child_tasks().unwrap()[0].body_generation, 3);
    assert_eq!(
        engine.load_child_tasks().unwrap()[0].context_window_tokens,
        Some(8192)
    );
    assert_eq!(
        engine
            .load_conversation_raw_window(assistant_runtime::ConversationRawWindowRequest {
                owner: assistant_protocol::ConversationOwner::ChildTask {
                    session_id: session_id("s-compact-child"),
                    child_task_id: child_id.clone()
                },
                generation: 2,
                start: 0,
                limit: 30,
            })
            .expect_err("old generation cannot feed usage")
            .kind(),
        StoreErrorKind::Conflict
    );
    let replacement = ConversationSnapshot::new(vec![
        replacement.messages[0].clone(),
        second.messages[0].clone(),
        original.messages[0].clone(),
    ]);

    drop(engine);
    let mut reopened = open_engine(&root);
    let recovered = reopened.load_runtime().expect("recover child context");
    assert!(recovered.child_tasks.is_empty());
    assert_eq!(
        child_file_fact(&mut reopened, &session_id("s-compact-child"), &child_id)
            .context_window_tokens,
        Some(8192)
    );
    assert_eq!(
        reopened
            .load_child_conversation(&session_id("s-compact-child"), &child_id)
            .expect("child replacement after restart"),
        replacement
    );
}

fn switch_generation_without_cleanup(connection: &mut Connection, plan: &ReplacementPlan) {
    connection
        .execute(
            "UPDATE sessions
             SET body_generation = ?1, message_count = ?2
             WHERE session_id = ?3 AND body_generation = ?4",
            params![
                i64::try_from(plan.new_generation).expect("new generation"),
                i64::try_from(plan.message_count).expect("message count"),
                plan.session_id.as_str(),
                i64::try_from(plan.previous_generation).expect("old generation"),
            ],
        )
        .expect("switch generation");
}

#[test]
fn history_rewrite_switches_generation_and_removes_tail_relations_atomically() {
    let root = TempDir::new().expect("tempdir");
    let mut engine = open_engine(&root);
    let session = session_id("s-rewrite");
    let stored_session = new_session(session.as_str(), &engine.sessions_directory);
    engine
        .create_session(stored_session)
        .expect("create session");

    let removed_child_id = child_task_id("ct-rewrite-tail");
    let retained_child_id = child_task_id("ct-rewrite-prefix");
    for (input, run, user, assistant, at) in [
        ("input-one", "run-one", "user-one", "assistant-one", 1_100),
        ("input-two", "run-two", "user-two", "assistant-two", 1_200),
    ] {
        let user_message = raw_user_message(user, user);
        engine
            .accept_and_claim_input(
                NewStoredInput {
                    feedback_answer: None,
                    agent_shell_target: None,
                    agent_variant: assistant_protocol::AgentVariant::Build,
                    origin: assistant_runtime::InputOrigin::User,
                    goal_binding: None,
                    cross_session: None,
                    channel_source: Some(desktop_channel_source()),
                    skill_activation: None,
                    mcp_selection: None,
                    new_goal: None,
                    resumed_goal: None,
                    input_id: InputId::new(input).expect("input id"),
                    session_id: session.clone(),
                    idempotency_key: None,
                    message: user_message.clone(),
                    generated_title: None,
                    accepted_at_ms: at,
                },
                run_id(run),
                assistant_protocol::ApprovalMode::Ask,
            )
            .expect("accept input");
        engine
            .commit_user_message(UserMessageCommit {
                context_management_mode: agent_model::ContextManagementMode::LocalSummary,
                shell: None,
                operation_id: format!("start-{run}"),
                input_id: InputId::new(input).expect("input id"),
                run_id: run_id(run),
                session_id: session.clone(),
                message: Some(user_message),
                reasoning_effort: None,
                created_at_ms: at + 1,
            })
            .expect("commit user");
        {
            let current_child_id = if run == "run-one" {
                retained_child_id.clone()
            } else {
                removed_child_id.clone()
            };
            let call_id = ToolCallId::new(format!("rewrite-call-{run}")).unwrap();
            let mut pending = pending_delegate_exchange(
                session.as_str(),
                run,
                &format!("rewrite-delegate-{run}"),
            );
            pending.created_at_ms = at + 2;
            for part in &mut pending.assistant.parts {
                if let AssistantPart::ToolCall(call) = part {
                    call.id = call_id.clone();
                }
            }
            engine.begin_tool_exchange(pending).unwrap();
            engine
                .mark_tool_execution_started(ToolExecutionStart {
                    receipt: ExchangeReceipt::new(format!("rewrite-delegate-{run}")).unwrap(),
                    session_id: session.clone(),
                    run_id: run_id(run),
                    call_id: assistant_protocol::ToolCallId::new(call_id.as_str()).unwrap(),
                    started_at_ms: at + 3,
                })
                .unwrap();
            engine
                .create_child_task(NewStoredChildTask {
                    context_management_mode: agent_model::ContextManagementMode::LocalSummary,
                    context_window_tokens: 8192,
                    child_task_id: current_child_id.clone(),
                    session_id: session.clone(),
                    parent_run_id: run_id(run),
                    parent_tool_call_id: assistant_protocol::ToolCallId::new(call_id.as_str())
                        .expect("tool call id"),
                    title: format!("child for {run}"),
                    system_prompt: SystemPromptSnapshot::new(vec!["child".to_owned()]),
                    agent_variant: assistant_protocol::AgentVariant::Build,
                    created_at_ms: at + 4,
                })
                .expect("create tail child");

            engine
                .start_child_task(ChildTaskStart {
                    operation_id: "rewrite-child-start".into(),
                    child_task_id: current_child_id.clone(),
                    session_id: session.clone(),
                    message: raw_user_message("rewrite-child-user", "inspect"),
                    started_at_ms: at + 5,
                })
                .unwrap();
            engine
                .settle_child_task(StoredChildTaskSettlement {
                    operation_id: "rewrite-child-end".into(),
                    child_task_id: current_child_id.clone(),
                    session_id: session.clone(),
                    status: ChildTaskStatus::Completed,
                    cancel_requested: false,
                    error: None,
                    messages: vec![assistant_message("rewrite-child-final", "child answer")],
                    final_message_id: Some(MessageId::new("rewrite-child-final").unwrap()),
                    finished_at_ms: at + 6,
                })
                .unwrap();
            let mut results = tool_results();
            results[0].id = MessageId::new(format!("rewrite-tool-{run}")).unwrap();
            results[0].result.call_id = call_id;
            results[0].result.content = ToolResultContent::json(
                serde_json::json!({"task_id":current_child_id.as_str(),"status":"completed","result":"child answer"}),
            );
            engine
                .complete_tool_exchange(CompletedToolExchange {
                    operation_id: format!("rewrite-parent-result-{run}"),
                    receipt: ExchangeReceipt::new(format!("rewrite-delegate-{run}")).unwrap(),
                    session_id: session.clone(),
                    run_id: run_id(run),
                    step: 1,
                    results,
                    activation_message: None,
                    skill_activations: Vec::new(),
                    completed_at_ms: at + 7,
                })
                .unwrap();
        }
        engine
            .settle_run(StoredRunSettlement {
                message_step: None,
                operation_id: format!("settle-{run}"),
                run_id: run_id(run),
                session_id: session.clone(),
                status: RunStatus::Completed,
                cancel_requested: false,
                error: None,
                queued_user_message: None,
                messages: vec![assistant_message(
                    assistant,
                    if run == "run-one" {
                        "**assistant-one**"
                    } else {
                        assistant
                    },
                )],
                goal_effect: None,
                proxy_report: None,
                finished_at_ms: at + 8,
            })
            .expect("settle run");
    }

    let removed_child_directory = child_task_directory(
        &engine
            .session_directory(&session)
            .expect("session directory"),
        &removed_child_id,
    );
    assert!(removed_child_directory.is_dir());
    let retained_directory = child_task_directory(
        &engine.session_directory(&session).unwrap(),
        &retained_child_id,
    );
    let retained_body = super::child_body_path(&retained_directory, 1);
    let retained_bytes = fs::read(&retained_body).unwrap();
    let source = body_path(&engine.session_directory(&session).unwrap(), 1);
    let source_bytes = fs::read(&source).unwrap();
    // 正式父交换已释放 child 控制；裁切必须只依据已可靠保存的文件关系。
    assert_eq!(
        engine
            .connection
            .query_row(
                "SELECT COUNT(*) FROM child_tasks WHERE session_id=?1",
                [session.as_str()],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
    assert_eq!(
        engine
            .connection
            .query_row(
                "SELECT COUNT(*) FROM runs WHERE session_id=?1",
                [session.as_str()],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );

    let mut replacement_user = raw_user_message("user-replacement", "replacement");
    for source in ["user-one", "user-two", "assistant-one"] {
        replacement_user
            .parts
            .push(UserPart::QuotedText(agent_types::QuotedTextPart {
                quote_id: PartId::new(format!("rewrite-quote-{source}")).unwrap(),
                exact: source.to_owned(),
                prefix: String::new(),
                suffix: String::new(),
                source_owner: agent_types::QuotedTextSourceOwner::MainSession {
                    session_id: session.as_str().to_owned(),
                },
                source_generation: 1,
                source_message_id: MessageId::new(source).unwrap(),
                text_start_utf16: 0,
                text_end_utf16: u32::try_from(source.encode_utf16().count()).unwrap(),
                source_role: if source == "assistant-one" {
                    agent_types::QuotedTextSourceRole::Assistant
                } else {
                    agent_types::QuotedTextSourceRole::User
                },
                source_label: "user".to_owned(),
                source_created_at_ms: None,
                source_available: true,
            }));
    }
    let mut replacement_messages: Vec<_> = engine
        .load_conversation(&session)
        .unwrap()
        .messages
        .into_iter()
        .take_while(|message| conversation::message_id(message).as_str() != "user-two")
        .collect();
    replacement_messages.push(ConversationMessage::User(replacement_user.clone()));

    let rewrite = ConversationRewrite {
        run_id: run_id("run-replacement"),
        approval_mode: assistant_protocol::ApprovalMode::Ask,
        session_id: session.clone(),
        target_user_message_id: MessageId::new("user-two").expect("message id"),
        expected_generation: 1,
        expected_message_count: engine.load_conversation(&session).unwrap().messages.len() as u64,
        conversation: ConversationSnapshot::new(replacement_messages.clone()),
        input: NewStoredInput {
            feedback_answer: None,
            agent_shell_target: None,
            agent_variant: assistant_protocol::AgentVariant::Build,
            origin: assistant_runtime::InputOrigin::User,
            goal_binding: None,
            cross_session: None,
            channel_source: Some(desktop_channel_source()),
            skill_activation: None,
            mcp_selection: None,
            new_goal: None,
            resumed_goal: None,
            input_id: InputId::new("input-replacement").expect("input id"),
            session_id: session.clone(),
            idempotency_key: Some(IdempotencyKey::new("rewrite-1").expect("key")),
            message: replacement_user,
            generated_title: None,
            accepted_at_ms: 2_000,
        },
        goal_effect: None,
        changed_at_ms: 2_000,
    };
    let stale = ConversationRewrite {
        expected_message_count: rewrite.expected_message_count - 1,
        ..rewrite.clone()
    };
    assert_eq!(
        engine.rewrite_from_user(stale).unwrap_err().kind(),
        StoreErrorKind::Conflict
    );
    assert_eq!(fs::read(&source).unwrap(), source_bytes);
    engine.connection.execute_batch("CREATE TABLE rewrite_fault(session_id TEXT REFERENCES sessions(session_id) DEFERRABLE INITIALLY DEFERRED); CREATE TRIGGER reject_rewrite AFTER INSERT ON runs WHEN NEW.run_id='run-replacement' BEGIN INSERT INTO rewrite_fault VALUES('missing-fixture-session'); END;").unwrap();
    let error = engine.rewrite_from_user(rewrite.clone()).unwrap_err();
    assert_eq!(
        error.message(),
        "conversation rewrite could not be committed"
    );
    assert!(engine.connection.is_autocommit());
    assert_eq!(
        engine
            .connection
            .query_row("SELECT COUNT(*) FROM rewrite_fault", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(engine.session_generation(&session).unwrap(), 1);
    assert_eq!(fs::read(&source).unwrap(), source_bytes);
    assert!(removed_child_directory.is_dir());
    assert_eq!(
        engine
            .connection
            .query_row("SELECT COUNT(*) FROM inputs", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    engine
        .connection
        .execute_batch("DROP TRIGGER reject_rewrite; DROP TABLE rewrite_fault")
        .unwrap();
    // 孤儿准备件占据下一代。引文必须使用实际发布代次。
    let orphan = body_path(&engine.session_directory(&session).unwrap(), 2);
    fs::write(&orphan, &source_bytes).unwrap();
    let result = engine.rewrite_from_user(rewrite).expect("rewrite history");
    let quotes: Vec<_> = result
        .user_message
        .parts
        .iter()
        .filter_map(|part| match part {
            UserPart::QuotedText(quote) => Some(quote),
            _ => None,
        })
        .collect();
    assert_eq!(quotes.len(), 3);
    assert!(quotes[0].source_available);
    assert_eq!(quotes[0].source_generation, 3);
    assert!(!quotes[1].source_available);
    assert_eq!(quotes[1].exact, "user-two");
    assert!(quotes[2].source_available);
    assert_eq!(quotes[2].source_generation, 3);
    *replacement_messages.last_mut().unwrap() =
        ConversationMessage::User(result.user_message.clone());

    assert_eq!(
        result.input.state,
        assistant_runtime::StoredInputState::Committed
    );
    assert_eq!(result.run.status, RunStatus::Accepted);
    assert_eq!(engine.session_generation(&session).expect("generation"), 3);
    let owner = ConversationOwner::MainSession {
        session_id: session.clone(),
    };
    let published_path = body_path(&engine.session_directory(&session).unwrap(), 3);
    let indexed = engine.load_conversation_history(owner.clone()).unwrap();
    let cold = conversation::ConversationIndexCache::default()
        .read_history(&published_path, &owner, 3)
        .unwrap();
    assert_eq!(indexed.facts, cold.facts);
    assert!(
        indexed
            .facts
            .runs
            .iter()
            .any(|run| run.run_id == result.run.run_id)
    );
    assert_eq!(
        engine.load_conversation(&session).expect("conversation"),
        ConversationSnapshot::new(replacement_messages.clone())
    );
    drop(engine);
    let mut engine = open_engine(&root);
    let recovered = engine.load_runtime().expect("restart recovery");
    assert_eq!(recovered.inputs.len(), 2);
    assert!(
        recovered
            .inputs
            .iter()
            .any(|input| input.input_id.as_str() == "input-replacement")
    );
    assert_eq!(recovered.runs.len(), 1);
    assert_eq!(recovered.runs[0].run_id.as_str(), "run-replacement");
    assert_eq!(recovered.runs[0].status, RunStatus::Accepted);
    let old_body = body_path(
        &engine
            .session_directory(&session)
            .expect("session directory"),
        1,
    );
    assert!(!old_body.exists());
    assert!(!removed_child_directory.exists());
    assert_eq!(
        recovered.runs[0].message_ids,
        [MessageId::new("user-replacement").unwrap()]
    );
    let history = engine
        .load_conversation_history(ConversationOwner::MainSession {
            session_id: session.clone(),
        })
        .unwrap()
        .facts;
    assert_eq!(history.inputs.len(), 2);
    assert_eq!(
        history
            .inputs
            .iter()
            .find(|input| input.input_id == result.input.input_id)
            .unwrap()
            .queue_order,
        result.input.queue_order
    );
    assert_eq!(history.runs.len(), 2);
    let replacement = history
        .runs
        .iter()
        .find(|run| run.run_id == result.run.run_id)
        .unwrap();
    assert_eq!(replacement.status, Some(RunStatus::Accepted));
    assert!(replacement.started_at_ms.is_none());
    assert_eq!(
        history
            .message_origins
            .iter()
            .find(|origin| origin.message_id.as_str() == "user-replacement")
            .unwrap()
            .input_id,
        Some(result.input.input_id.clone())
    );
    assert_eq!(history.child_tasks.len(), 1);
    assert_eq!(history.child_tasks[0].child_task_id, retained_child_id);
    assert_eq!(fs::read(&retained_body).unwrap(), retained_bytes);
    assert_eq!(
        engine
            .connection
            .query_row(
                "SELECT COUNT(*) FROM conversation_recall_documents WHERE child_task_id=?1",
                [removed_child_id.as_str()],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
    assert_eq!(
        engine
            .connection
            .query_row(
                "SELECT COUNT(*) FROM conversation_recall_heads WHERE child_task_id=?1",
                [removed_child_id.as_str()],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
    engine
        .commit_user_message(UserMessageCommit {
            context_management_mode: agent_model::ContextManagementMode::LocalSummary,
            shell: None,
            operation_id: "rewrite-execution-start".into(),
            input_id: result.input.input_id,
            run_id: result.run.run_id,
            session_id: session.clone(),
            message: None,
            reasoning_effort: None,
            created_at_ms: 2500,
        })
        .unwrap();
    let history = engine
        .load_conversation_history(ConversationOwner::MainSession {
            session_id: session.clone(),
        })
        .unwrap()
        .facts;
    let replacement = history
        .runs
        .iter()
        .find(|run| run.run_id.as_str() == "run-replacement")
        .unwrap();
    assert_eq!(replacement.status, Some(RunStatus::Running));
    assert_eq!(replacement.started_at_ms, Some(2500));
    assert_eq!(
        engine.load_conversation(&session).unwrap().messages.len(),
        replacement_messages.len()
    );
}

#[test]
fn archive_and_model_changes_are_persisted_and_recheck_idle_state() {
    let root = TempDir::new().expect("tempdir");
    let mut engine = open_engine(&root);
    let session = session_id("s-lifecycle");
    let stored_session = new_session(session.as_str(), &engine.sessions_directory);
    engine
        .create_session(stored_session)
        .expect("create session");
    engine
        .set_session_archive(ArchiveChange {
            work_owner: None,
            contact_id: None,
            session_id: session.clone(),
            archived: true,
            changed_at_ms: 2_000,
        })
        .expect("archive");
    assert!(matches!(
        engine.set_session_model(ModelChange {
            context_management_mode: None,
            server_history_key: None,
            session_id: session.clone(),
            model_selection: Some(model_selection("other-model")),
            reasoning_effort: None,
            changed_at_ms: 2_001,
        }),
        Err(error) if error.kind() == StoreErrorKind::Conflict
    ));
    engine
        .set_session_archive(ArchiveChange {
            work_owner: None,
            contact_id: None,
            session_id: session.clone(),
            archived: false,
            changed_at_ms: 2_002,
        })
        .expect("restore");
    engine
        .set_session_model(ModelChange {
            context_management_mode: None,
            server_history_key: None,
            session_id: session.clone(),
            model_selection: Some(model_selection("other-model")),
            reasoning_effort: None,
            changed_at_ms: 2_003,
        })
        .expect("model change");

    let queued_message = raw_user_message("queued-user", "queued");
    engine
        .accept_and_claim_input(
            NewStoredInput {
                feedback_answer: None,
                agent_shell_target: None,
                agent_variant: assistant_protocol::AgentVariant::Build,
                origin: assistant_runtime::InputOrigin::User,
                goal_binding: None,
                cross_session: None,
                channel_source: Some(desktop_channel_source()),
                skill_activation: None,
                mcp_selection: None,
                new_goal: None,
                resumed_goal: None,
                input_id: InputId::new("queued-input").expect("input id"),
                session_id: session.clone(),
                idempotency_key: None,
                message: queued_message,
                generated_title: None,
                accepted_at_ms: 2_004,
            },
            run_id("queued-run"),
            assistant_protocol::ApprovalMode::Ask,
        )
        .expect("queued input");
    engine
        .set_session_variant(VariantChange {
            session_id: session.clone(),
            variant: assistant_protocol::AgentVariant::Plan,
            changed_at_ms: 2_005,
        })
        .expect("variant change while run is active");
    engine
        .set_session_approval_mode(ApprovalModeChange {
            session_id: session.clone(),
            approval_mode: assistant_protocol::ApprovalMode::Auto,
            changed_at_ms: 2_006,
        })
        .expect("approval mode change while run is active");
    assert!(matches!(
        engine.set_session_archive(ArchiveChange {
            work_owner: None,
            contact_id: None,
            session_id: session.clone(),
            archived: true,
            changed_at_ms: 2_007,
        }),
        Err(error) if error.kind() == StoreErrorKind::Conflict
    ));
    let recovered = engine.load_runtime().expect("load runtime");
    assert_eq!(
        recovered.sessions[0].lifecycle,
        StoredSessionLifecycle::Active
    );
    assert_eq!(
        recovered.sessions[0].model_selection,
        Some(model_selection("other-model"))
    );
    assert_eq!(
        recovered.sessions[0].current_variant,
        assistant_protocol::AgentVariant::Plan
    );
    assert_eq!(
        recovered.sessions[0].approval_mode,
        assistant_protocol::ApprovalMode::Auto
    );
    assert_eq!(
        recovered.runs[0].agent_variant,
        assistant_protocol::AgentVariant::Build
    );
    assert_eq!(
        recovered.runs[0].approval_mode,
        assistant_protocol::ApprovalMode::Ask
    );
}

#[test]
fn attachment_upload_uses_name_and_bytes_for_blob_identity_and_repairs_known_views() {
    let root = TempDir::new().expect("tempdir");
    let mut engine = open_engine(&root);
    let session = session_id("s-attachment");
    engine
        .create_session(new_session(session.as_str(), &engine.sessions_directory))
        .expect("create session");
    let bytes = b"stable attachment content";
    let original_name = "需求说明.txt";
    let hash = crate::attachment_hash::digest_bytes(original_name, bytes);
    let first_staging = engine.upload_staging_directory.join("first.part");
    fs::write(&first_staging, bytes).expect("write staging");
    let first = engine
        .upload_attachment(NewAttachmentUpload {
            attachment_id: AttachmentId::new("a-first").expect("attachment id"),
            session_id: session.clone(),
            original_name: original_name.to_owned(),
            staging_path: first_staging.to_string_lossy().into_owned(),
            blob_hash: hash.clone(),
            size_bytes: bytes.len() as u64,
            media_type: None,
            created_at_ms: 2_000,
        })
        .expect("upload attachment");
    assert_eq!(first.state, StoredAttachmentState::Ready);
    #[cfg(unix)]
    assert!(
        fs::symlink_metadata(&first.agent_readable_path)
            .expect("stable view")
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        fs::canonicalize(&first.agent_readable_path)
            .expect("canonical attachment blob")
            .extension()
            .and_then(|extension| extension.to_str()),
        Some("txt")
    );

    let duplicate_staging = engine.upload_staging_directory.join("duplicate.part");
    fs::write(&duplicate_staging, bytes).expect("write duplicate staging");
    let duplicate = engine
        .upload_attachment(NewAttachmentUpload {
            attachment_id: AttachmentId::new("a-duplicate").expect("attachment id"),
            session_id: session.clone(),
            original_name: original_name.to_owned(),
            staging_path: duplicate_staging.to_string_lossy().into_owned(),
            blob_hash: hash.clone(),
            size_bytes: bytes.len() as u64,
            media_type: None,
            created_at_ms: 2_001,
        })
        .expect("idempotent retry");
    assert_eq!(duplicate.attachment_id, first.attachment_id);
    assert!(!duplicate_staging.exists());

    let different_name = "different.txt";
    let different_hash = crate::attachment_hash::digest_bytes(different_name, bytes);
    assert_ne!(different_hash, hash);
    let different_staging = engine.upload_staging_directory.join("different.part");
    fs::write(&different_staging, bytes).expect("write differently named staging");
    let differently_named = engine
        .upload_attachment(NewAttachmentUpload {
            attachment_id: AttachmentId::new("a-different").expect("attachment id"),
            session_id: session,
            original_name: different_name.to_owned(),
            staging_path: different_staging.to_string_lossy().into_owned(),
            blob_hash: different_hash.clone(),
            size_bytes: bytes.len() as u64,
            media_type: None,
            created_at_ms: 2_002,
        })
        .expect("upload same bytes under another name");
    assert_ne!(differently_named.attachment_id, first.attachment_id);

    let reused_staging = engine.upload_staging_directory.join("reused.part");
    fs::write(&reused_staging, bytes).expect("write reused staging");
    let other_session = session_id("s-attachment-other");
    engine
        .create_session(new_session(
            other_session.as_str(),
            &engine.sessions_directory,
        ))
        .expect("create other session");
    let reused = engine
        .upload_attachment(NewAttachmentUpload {
            attachment_id: AttachmentId::new("a-reused").expect("attachment id"),
            session_id: other_session,
            original_name: original_name.to_owned(),
            staging_path: reused_staging.to_string_lossy().into_owned(),
            blob_hash: hash.clone(),
            size_bytes: bytes.len() as u64,
            media_type: None,
            created_at_ms: 2_003,
        })
        .expect("reuse attachment blob");
    assert_ne!(reused.attachment_id, first.attachment_id);
    assert_eq!(
        engine
            .connection
            .query_row("SELECT COUNT(*) FROM attachment_blobs", [], |row| {
                row.get::<_, i64>(0)
            })
            .expect("blob count"),
        2
    );

    #[cfg(windows)]
    {
        let mut permissions = fs::metadata(&first.agent_readable_path)
            .expect("view metadata")
            .permissions();
        // 仅清除 Windows 测试文件的只读属性，不改变 Unix 权限。
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        fs::set_permissions(&first.agent_readable_path, permissions).expect("make view removable");
    }
    fs::remove_file(&first.agent_readable_path).expect("remove repairable view");
    drop(engine);
    let mut reopened = open_engine(&root);
    let recovered = reopened.load_runtime().expect("recover attachments");
    assert_eq!(recovered.attachments.len(), 3);
    assert_eq!(recovered.sessions.len(), 2);
    assert!(
        recovered
            .attachments
            .iter()
            .all(|attachment| attachment.state == StoredAttachmentState::Ready)
    );
    #[cfg(unix)]
    assert!(Path::new(&first.agent_readable_path).is_symlink());
    assert_eq!(
        fs::read(&first.agent_readable_path).expect("repaired view bytes"),
        bytes
    );

    let blob = root
        .path()
        .join("data")
        .join(super::attachment_io::blob_relative_path(
            &hash,
            original_name,
        ));
    #[cfg(windows)]
    {
        let mut permissions = fs::metadata(&blob).expect("blob metadata").permissions();
        // 仅清除 Windows 测试文件的只读属性，不改变 Unix 权限。
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        fs::set_permissions(&blob, permissions).expect("make blob removable");
    }
    fs::remove_file(blob).expect("remove blob for unavailable recovery");
    drop(reopened);
    let mut reopened = open_engine(&root);
    let recovered = reopened
        .load_runtime()
        .expect("recover unavailable attachment");
    let unavailable = recovered
        .attachments
        .iter()
        .filter(|attachment| attachment.state == StoredAttachmentState::Unavailable)
        .count();
    let ready = recovered
        .attachments
        .iter()
        .filter(|attachment| attachment.state == StoredAttachmentState::Ready)
        .count();
    assert_eq!(unavailable, 2);
    assert_eq!(ready, 1);
    assert_eq!(
        recovered
            .attachments
            .iter()
            .find(|attachment| attachment.attachment_id == differently_named.attachment_id)
            .expect("differently named attachment")
            .state,
        StoredAttachmentState::Ready
    );
}

#[test]
fn session_materialization_is_atomic_and_response_loss_retry_is_idempotent() {
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    let key = IdempotencyKey::new("materialize-retry-key").expect("materialization key");
    let bytes = b"materialized attachment";
    let original_name = "materialized.txt";

    let build = |engine: &StorageEngine,
                 session_name: &str,
                 input_name: &str,
                 _run_name: &str,
                 attachment_name: &str,
                 staging_name: &str,
                 text: &str| {
        let mut session = new_session(session_name, &engine.sessions_directory);
        session.materialization_key = Some(key.clone());
        session.title = text.to_owned();
        session.automatic_title_pending = true;
        let attachment_id = AttachmentId::new(attachment_name).expect("attachment id");
        let readable_path = assistant_runtime::attachment_stable_view_path(
            Path::new(&session.environment.session_attachment_directory),
            &attachment_id,
            original_name,
        )
        .to_string_lossy()
        .into_owned();
        let staging = engine.upload_staging_directory.join(staging_name);
        fs::write(&staging, bytes).expect("write materialization staging");
        let message = UserMessage {
            origin: UserMessageOrigin::User,
            transcript_visibility: TranscriptVisibility::Visible,
            id: MessageId::new(format!("message-{input_name}")).expect("message id"),
            parts: vec![
                UserPart::Text(TextPart {
                    id: PartId::new(format!("part-{input_name}")).expect("part id"),
                    text: text.to_owned(),
                }),
                UserPart::FileReferences(FileReferencesPart {
                    id: PartId::new(format!("files-{input_name}")).expect("part id"),
                    files: vec![FileReference {
                        original_name: original_name.to_owned(),
                        readable_path,
                    }],
                }),
            ],
        };
        NewStoredSessionMaterialization {
            schedule_execution_id: None,
            session,
            attachments: vec![NewAttachmentUpload {
                attachment_id,
                session_id: session_id(session_name),
                original_name: original_name.to_owned(),
                staging_path: staging.to_string_lossy().into_owned(),
                blob_hash: crate::attachment_hash::digest_bytes(original_name, bytes),
                size_bytes: bytes.len() as u64,
                media_type: Some("text/plain".to_owned()),
                created_at_ms: 2_000,
            }],
            input: NewStoredInput {
                feedback_answer: None,
                agent_shell_target: None,
                input_id: InputId::new(input_name).expect("input id"),
                session_id: session_id(session_name),
                idempotency_key: None,
                agent_variant: assistant_protocol::AgentVariant::Build,
                origin: InputOrigin::User,
                goal_binding: None,
                cross_session: None,
                channel_source: Some(desktop_channel_source()),
                skill_activation: None,
                mcp_selection: None,
                message,
                new_goal: None,
                resumed_goal: None,
                generated_title: None,
                accepted_at_ms: 2_000,
            },
        }
    };

    let mut first = engine
        .materialize_session(build(
            &engine,
            "s-materialized-first",
            "i-materialized-first",
            "r-materialized-first",
            "a-materialized-first",
            "materialized-first.part",
            "materialize this",
        ))
        .expect("materialize session");
    assert!(!first.accepted.is_duplicate());
    assert_eq!(first.attachments.len(), 1);
    assert_eq!(engine.load_sessions().expect("sessions").len(), 1);
    assert_eq!(engine.load_inputs().expect("inputs").len(), 1);
    assert!(engine.load_runs().expect("runs").is_empty());
    let input = accepted_input(&first.accepted).clone();
    claim_stored_fixture(&mut engine, &input, run_id("r-materialized-first"));
    first.accepted = engine.existing_input_acceptance(input).unwrap();
    engine
        .commit_user_message(UserMessageCommit {
            context_management_mode: agent_model::ContextManagementMode::LocalSummary,
            shell: None,
            operation_id: "commit-materialized-first".to_owned(),
            input_id: accepted_input(&first.accepted).input_id.clone(),
            run_id: accepted_control(&first.accepted).1.run_id.clone(),
            session_id: first.session.session_id.clone(),
            message: accepted_input(&first.accepted).queued_message.clone(),
            reasoning_effort: None,
            created_at_ms: 2_001,
        })
        .expect("start materialized run before response-loss retry");

    let retry_staging = engine
        .upload_staging_directory
        .join("materialized-retry.part");
    let retry = engine
        .materialize_session(build(
            &engine,
            "s-materialized-retry",
            "i-materialized-retry",
            "r-materialized-retry",
            "a-materialized-retry",
            "materialized-retry.part",
            "materialize this",
        ))
        .expect("idempotent materialization retry");
    assert!(retry.accepted.is_duplicate());
    assert_eq!(retry.session.session_id, first.session.session_id);
    assert_eq!(
        accepted_input(&retry.accepted).input_id,
        accepted_input(&first.accepted).input_id
    );
    assert_eq!(
        accepted_control(&retry.accepted).1.run_id,
        accepted_control(&first.accepted).1.run_id
    );
    assert_eq!(
        accepted_control(&retry.accepted).1.status,
        RunStatus::Running
    );
    assert!(!retry_staging.exists());
    assert_eq!(
        engine.load_sessions().expect("sessions after retry").len(),
        1
    );

    let conflict = engine.materialize_session(build(
        &engine,
        "s-materialized-conflict",
        "i-materialized-conflict",
        "r-materialized-conflict",
        "a-materialized-conflict",
        "materialized-conflict.part",
        "different content",
    ));
    assert!(matches!(
        conflict,
        Err(error) if error.kind() == StoreErrorKind::Conflict
    ));
    assert_eq!(
        engine
            .load_sessions()
            .expect("sessions after conflict")
            .len(),
        1
    );

    engine
        .connection
        .execute_batch(
            "CREATE TRIGGER fail_materialization_run
             BEFORE INSERT ON inputs
             BEGIN
               SELECT RAISE(ABORT, 'injected materialization failure');
             END;",
        )
        .expect("install materialization failure trigger");
    let mut failed = build(
        &engine,
        "s-materialized-failed",
        "i-materialized-failed",
        "r-materialized-failed",
        "a-materialized-failed",
        "materialized-failed.part",
        "failed materialization",
    );
    failed.session.materialization_key =
        Some(IdempotencyKey::new("materialize-failure-key").expect("failure materialization key"));
    let failed_directory = engine
        .sessions_directory
        .join(failed.session.session_id.as_str());
    assert!(engine.materialize_session(failed).is_err());
    assert!(!failed_directory.exists());
    assert_eq!(
        engine
            .load_sessions()
            .expect("sessions after precommit failure")
            .len(),
        1
    );
    engine
        .connection
        .execute_batch("DROP TRIGGER fail_materialization_run;")
        .expect("remove materialization failure trigger");

    let orphan_session = engine.sessions_directory.join("s-materialization-orphan");
    fs::create_dir(&orphan_session).expect("create orphaned session directory");
    fs::write(orphan_session.join("body-1.jsonl"), b"").expect("write orphaned body");
    let orphan_blob = engine.blobs_directory.join("sha256/ff/orphaned-blob");
    fs::create_dir_all(orphan_blob.parent().expect("orphan blob parent"))
        .expect("create orphan blob bucket");
    fs::write(&orphan_blob, b"orphan").expect("write orphan blob");
    let orphan_staging = engine.upload_staging_directory.join("orphan.part");
    fs::write(&orphan_staging, b"orphan").expect("write orphan staging");
    drop(engine);
    let mut reopened = open_engine(&root);
    assert!(orphan_session.exists());
    assert!(orphan_blob.exists());
    assert!(orphan_staging.exists());
    reopened
        .recover_materialization_orphans()
        .expect("explicit orphan maintenance");
    assert!(!orphan_session.exists());
    assert!(!orphan_blob.exists());
    assert!(!orphan_staging.exists());
    assert_eq!(
        reopened.load_sessions().expect("recovered sessions").len(),
        1
    );
}

#[cfg(unix)]
#[test]
fn attachment_recovery_migrates_extensionless_blobs_and_known_views() {
    let root = TempDir::new().expect("tempdir");
    let mut engine = open_engine(&root);
    let session = session_id("s-legacy-attachment");
    engine
        .create_session(new_session(session.as_str(), &engine.sessions_directory))
        .expect("create session");
    let bytes = b"legacy image bytes";
    let original_name = "legacy-image.png";
    let hash = crate::attachment_hash::digest_bytes(original_name, bytes);
    let staging = engine.upload_staging_directory.join("legacy.part");
    fs::write(&staging, bytes).expect("write staging");
    let attachment = engine
        .upload_attachment(NewAttachmentUpload {
            attachment_id: AttachmentId::new("a-legacy").expect("attachment id"),
            session_id: session,
            original_name: original_name.to_owned(),
            staging_path: staging.to_string_lossy().into_owned(),
            blob_hash: hash.clone(),
            size_bytes: bytes.len() as u64,
            media_type: None,
            created_at_ms: 2_000,
        })
        .expect("upload attachment");

    let data_directory = root.path().join("data");
    let current_relative = super::attachment_io::blob_relative_path(&hash, original_name);
    let legacy_relative = super::attachment_io::legacy_blob_relative_path(&hash);
    fs::rename(
        data_directory.join(&current_relative),
        data_directory.join(&legacy_relative),
    )
    .expect("restore legacy blob path");
    engine
        .connection
        .execute(
            "UPDATE attachment_blobs SET relative_path = ?2 WHERE blob_hash = ?1",
            params![hash, legacy_relative.to_string_lossy().as_ref(),],
        )
        .expect("restore legacy metadata");
    fs::remove_file(&attachment.agent_readable_path).expect("remove current stable view");
    symlink(
        Path::new("../../../../").join(&legacy_relative),
        &attachment.agent_readable_path,
    )
    .expect("restore legacy stable view");
    drop(engine);

    let mut reopened = open_engine(&root);
    assert!(data_directory.join(&legacy_relative).exists());
    reopened
        .prepare_session_execution(&attachment.session_id)
        .expect("explicit attachment maintenance");
    assert!(!data_directory.join(&legacy_relative).exists());
    assert_eq!(
        fs::read(data_directory.join(&current_relative)).expect("read migrated blob"),
        bytes
    );
    assert_eq!(
        fs::read_link(&attachment.agent_readable_path).expect("read migrated stable view"),
        super::attachment_io::relative_blob_link(&hash, original_name)
    );
    assert_eq!(
        reopened
            .connection
            .query_row(
                "SELECT relative_path FROM attachment_blobs WHERE blob_hash = ?1",
                [hash.as_str()],
                |row| row.get::<_, String>(0),
            )
            .expect("migrated blob metadata"),
        current_relative.to_string_lossy()
    );
}

#[test]
fn recall_index_normalizes_queries_and_only_indexes_visible_message_content() {
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    seed_session_and_run(&mut engine, "s-recall-visible", "r-recall-visible");
    assert!(engine.recall_index_available);

    let call_id = ToolCallId::new("call-recall-visible").expect("tool call id");
    let messages = vec![
        ConversationMessage::User(UserMessage {
            origin: Default::default(),
            transcript_visibility: Default::default(),
            id: MessageId::new("recall-user").expect("message id"),
            parts: vec![
                UserPart::Text(TextPart {
                    id: PartId::new("recall-user-text").expect("part id"),
                    text: "  可见   用户正文 AlphaPath /src/runtime_host.rs ErrorCode::Retry  "
                        .to_owned(),
                }),
                UserPart::FileReferences(FileReferencesPart {
                    id: PartId::new("recall-user-files").expect("part id"),
                    files: vec![FileReference {
                        original_name: "架构图-final.png".to_owned(),
                        readable_path: "/fixture/architecture.png".to_owned(),
                    }],
                }),
            ],
        }),
        ConversationMessage::Assistant(AssistantMessage {
            purpose: agent_types::AssistantMessagePurpose::ModelResponse,
            id: MessageId::new("recall-assistant").expect("message id"),
            model: ModelIdentity::new(
                ProviderId::new("fixture").expect("provider id"),
                "fixture-model",
            ),
            parts: vec![
                AssistantPart::Reasoning(ReasoningPart {
                    source: Default::default(),
                    id: PartId::new("recall-reasoning").expect("part id"),
                    text: "hidden-reasoning-token".to_owned(),
                }),
                AssistantPart::Text(TextPart {
                    id: PartId::new("recall-assistant-text").expect("part id"),
                    text: "最终可见 AnswerToken".to_owned(),
                }),
                AssistantPart::ToolCall(ToolCall {
                    id: call_id.clone(),
                    name: ToolName::new("echo_text").expect("tool name"),
                    arguments: serde_json::json!({"secret": "tool-argument-token"}),
                }),
            ],
            finish_reason: FinishReason::ToolCalls,
            usage: None,
        }),
        ConversationMessage::Tool(ToolMessage {
            id: MessageId::new("recall-tool-result").expect("message id"),
            result: ToolResult {
                call_id,
                status: ToolResultStatus::Success,
                content: ToolResultContent::text("tool-result-token".to_owned()),
                metadata: None,
            },
        }),
        ConversationMessage::Assistant(AssistantMessage {
            purpose: agent_types::AssistantMessagePurpose::ModelResponse,
            id: MessageId::new("recall-assistant-final").expect("message id"),
            model: ModelIdentity::new(
                ProviderId::new("fixture").expect("provider id"),
                "fixture-model",
            ),
            parts: vec![AssistantPart::Text(TextPart {
                id: PartId::new("recall-assistant-final-text").expect("part id"),
                text: "tool exchange complete".to_owned(),
            })],
            finish_reason: FinishReason::Stop,
            usage: None,
        }),
        ConversationMessage::User(UserMessage {
            id: MessageId::new("recall-runtime-hidden").expect("message id"),
            origin: UserMessageOrigin::Runtime,
            transcript_visibility: TranscriptVisibility::Hidden,
            parts: vec![UserPart::Text(TextPart {
                id: PartId::new("recall-runtime-hidden-text").expect("part id"),
                text: "runtime-hidden-recall-token".to_owned(),
            })],
        }),
    ];
    engine
        .append_messages(AppendRequest {
            message_step: None,
            operation_id: "append-recall-visible".to_owned(),
            session_id: session_id("s-recall-visible"),
            run_id: run_id("r-recall-visible"),
            messages,
            created_at_ms: 2_000,
        })
        .expect("append searchable messages");

    for query in [
        "用户正文",
        "alphapath",
        "runtime_host.rs",
        "ErrorCode::Retry",
        "架构图",
        "最终可见",
        "answertoken",
    ] {
        let page = engine
            .search_conversations(ConversationSearchRequest {
                query: query.to_owned(),
                scope: ConversationSearchScope::Session {
                    session_id: session_id("s-recall-visible"),
                },
                limit: 20,
            })
            .expect("search visible content");
        assert!(!page.hits.is_empty(), "expected a hit for {query}");
    }
    for query in [
        "hidden-reasoning-token",
        "tool-argument-token",
        "tool-result-token",
        "architecture.png",
        "runtime-hidden-recall-token",
        "' OR 1=1 --",
    ] {
        let page = engine
            .search_conversations(ConversationSearchRequest {
                query: query.to_owned(),
                scope: ConversationSearchScope::Session {
                    session_id: session_id("s-recall-visible"),
                },
                limit: 20,
            })
            .expect("search filtered content");
        assert!(page.hits.is_empty(), "unexpected hit for {query}");
    }
    let error = engine
        .search_conversations(ConversationSearchRequest {
            query: "中文".to_owned(),
            scope: ConversationSearchScope::Global,
            limit: 20,
        })
        .expect_err("two-character query must be rejected");
    assert_eq!(error.kind(), StoreErrorKind::InvalidInput);
    let error = engine
        .search_conversations(ConversationSearchRequest {
            query: " \n\t ".to_owned(),
            scope: ConversationSearchScope::Global,
            limit: 20,
        })
        .expect_err("empty normalized query must be rejected");
    assert_eq!(error.kind(), StoreErrorKind::InvalidInput);
}

#[test]
fn recall_index_applies_session_workspace_and_global_scopes_to_main_and_child_conversations() {
    let root = TempDir::new().expect("runtime home");
    let workspace_directory = TempDir::new().expect("workspace");
    let mut engine = open_engine(&root);
    let workspace = engine
        .register_workspace(NewWorkspaceRegistration {
            workspace_id: workspace_id("w-recall-scope"),
            label: "recall-scope".to_owned(),
            requested_primary_directory: Some(
                workspace_directory.path().to_string_lossy().into_owned(),
            ),
            requested_additional_directories: Vec::new(),
            changed_at_ms: 100,
            created_by: None,
        })
        .expect("register workspace");

    for (session_value, in_workspace) in [("s-recall-one", true), ("s-recall-two", false)] {
        let mut session = new_session(session_value, &engine.sessions_directory);
        if in_workspace {
            session.environment.workspace_id = Some(workspace.workspace_id.clone());
            session.environment.working_directory =
                workspace.effective_working_directory().to_owned();
            session.environment.workspace_private_directory =
                Some(workspace.agent_directory.clone());
        }
        engine
            .create_session(session)
            .expect("create scoped session");
        commit_completed_turn(
            &mut engine,
            &session_id(session_value),
            &format!("scope-marker-{session_value}"),
            2_000,
        );
    }
    engine
        .set_session_archive(ArchiveChange {
            work_owner: None,
            contact_id: None,
            session_id: session_id("s-recall-one"),
            archived: true,
            changed_at_ms: 2_100,
        })
        .expect("archive workspace recall fixture");

    seed_session_and_run(&mut engine, "s-recall-child", "r-recall-child");
    let child_id = child_task_id("ct-recall-child");
    engine
        .create_child_task(NewStoredChildTask {
            context_management_mode: agent_model::ContextManagementMode::LocalSummary,
            context_window_tokens: 8192,
            child_task_id: child_id.clone(),
            session_id: session_id("s-recall-child"),
            parent_run_id: run_id("r-recall-child"),
            parent_tool_call_id: assistant_protocol::ToolCallId::new("delegate-recall-child")
                .expect("tool call id"),
            title: "recall child".to_owned(),
            system_prompt: SystemPromptSnapshot::new(vec!["child".to_owned()]),
            agent_variant: assistant_protocol::AgentVariant::Build,
            created_at_ms: 2_100,
        })
        .expect("create child");
    engine
        .start_child_task(ChildTaskStart {
            operation_id: "start-recall-child".to_owned(),
            child_task_id: child_id.clone(),
            session_id: session_id("s-recall-child"),
            message: raw_user_message("recall-child-user", "child-scope-marker"),
            started_at_ms: 2_200,
        })
        .expect("start child");

    let session_page = engine
        .search_conversations(ConversationSearchRequest {
            query: "child-scope-marker".to_owned(),
            scope: ConversationSearchScope::Session {
                session_id: session_id("s-recall-child"),
            },
            limit: 20,
        })
        .expect("search child in session scope");
    assert_eq!(session_page.hits.len(), 1);
    assert!(matches!(
        &session_page.hits[0].owner,
        ConversationOwner::ChildTask { child_task_id, .. } if child_task_id == &child_id
    ));

    let title_page = engine
        .search_conversation_titles(ConversationSearchRequest {
            query: "Session".into(),
            scope: ConversationSearchScope::Workspace {
                workspace_id: workspace.workspace_id.clone(),
            },
            limit: 20,
        })
        .unwrap();
    assert!(!title_page.partial);
    assert_eq!(title_page.hits.len(), 1);
    assert_eq!(
        title_page.hits[0].lifecycle,
        assistant_protocol::SessionLifecycle::Archived
    );
    let child_titles = engine
        .search_conversation_titles(ConversationSearchRequest {
            query: "recall child".into(),
            scope: ConversationSearchScope::Session {
                session_id: session_id("s-recall-child"),
            },
            limit: 20,
        })
        .unwrap();
    assert_eq!(child_titles.hits.len(), 1);

    let workspace_page = engine
        .search_conversations(ConversationSearchRequest {
            query: "scope-marker".to_owned(),
            scope: ConversationSearchScope::Workspace {
                workspace_id: workspace.workspace_id,
            },
            limit: 20,
        })
        .expect("search workspace scope");
    assert_eq!(workspace_page.hits.len(), 2);
    assert!(workspace_page.hits.iter().all(|hit| matches!(
        &hit.owner,
        ConversationOwner::MainSession { session_id } if session_id.as_str() == "s-recall-one"
    )));

    let global_page = engine
        .search_conversations(ConversationSearchRequest {
            query: "scope-marker".to_owned(),
            scope: ConversationSearchScope::Global,
            limit: 20,
        })
        .expect("search global scope");
    assert_eq!(global_page.hits.len(), 5);
}

#[test]
fn recall_index_filters_old_generations_and_cascades_session_deletion() {
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    let session = session_id("s-recall-generation");
    engine
        .create_session(new_session(session.as_str(), &engine.sessions_directory))
        .unwrap();
    // 纯文件 generation 场景，用已构建的旧 Recall 条目验证指针切换后的失效与删除。
    let initial = engine
        .begin_replacement(
            session.clone(),
            ConversationSnapshot::new(vec![user_message("recall-old", "legacy-generation-token")]),
            1,
        )
        .unwrap();
    engine.commit_replacement(&initial).unwrap();
    assert_eq!(
        engine
            .search_conversations(ConversationSearchRequest {
                query: "legacy-generation-token".into(),
                scope: ConversationSearchScope::Global,
                limit: 20
            })
            .unwrap()
            .hits
            .len(),
        1
    );
    let replacement =
        ConversationSnapshot::new(vec![user_message("recall-new", "current-generation-token")]);
    let plan = engine
        .begin_replacement(session_id("s-recall-generation"), replacement, 2)
        .expect("begin replacement");
    engine
        .commit_replacement(&plan)
        .expect("commit replacement");
    let old = engine
        .search_conversations(ConversationSearchRequest {
            query: "legacy-generation-token".to_owned(),
            scope: ConversationSearchScope::Global,
            limit: 20,
        })
        .expect("search old generation");
    assert!(old.hits.is_empty());
    let current = engine
        .search_conversations(ConversationSearchRequest {
            query: "current-generation-token".to_owned(),
            scope: ConversationSearchScope::Global,
            limit: 20,
        })
        .expect("search current generation");
    assert_eq!(current.hits.len(), 1);
    assert_eq!(current.hits[0].generation, plan.new_generation);

    let impact = engine
        .inspect_session_deletion(&session_id("s-recall-generation"))
        .expect("inspect deletion");
    engine
        .delete_session(SessionDeletion {
            session_id: session_id("s-recall-generation"),
            operation_id: "delete-recall-generation".to_owned(),
            expected_impact: impact,
        })
        .expect("delete indexed session");
    assert_eq!(
        engine
            .connection
            .query_row(
                "SELECT COUNT(*) FROM conversation_recall_documents",
                [],
                |row| row.get::<_, i64>(0),
            )
            .expect("count recall documents"),
        0
    );
    assert_eq!(
        engine
            .connection
            .query_row(
                "SELECT COUNT(*) FROM conversation_recall_heads",
                [],
                |row| { row.get::<_, i64>(0) }
            )
            .expect("count recall heads"),
        0
    );
}

#[test]
fn recall_index_rebuilds_dirty_owners_in_bounded_batches_after_reopen() {
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    seed_session_and_run(&mut engine, "s-recall-rebuild", "r-recall-rebuild");
    let messages = (0..300)
        .map(|index| {
            user_message(
                &format!("recall-rebuild-{index}"),
                &format!("batch-rebuild-token-{index}"),
            )
        })
        .collect();
    engine
        .append_messages(AppendRequest {
            message_step: None,
            operation_id: "append-recall-rebuild".to_owned(),
            session_id: session_id("s-recall-rebuild"),
            run_id: run_id("r-recall-rebuild"),
            messages,
            created_at_ms: 2_000,
        })
        .expect("append rebuild fixture");
    engine
        .connection
        .execute("DELETE FROM conversation_recall_documents", [])
        .expect("delete derived documents");
    engine
        .connection
        .execute(
            "UPDATE conversation_recall_heads
             SET indexed_message_count = 0, state = 'dirty'",
            [],
        )
        .expect("mark derived index dirty");
    drop(engine);

    let mut reopened = open_engine(&root);
    let untouched: (i64, String) = reopened
        .connection
        .query_row(
            "SELECT indexed_message_count, state FROM conversation_recall_heads",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read dirty head after startup");
    assert_eq!(untouched, (0, "dirty".to_owned()));

    let first = reopened
        .search_conversations(ConversationSearchRequest {
            query: "batch-rebuild-token-0".to_owned(),
            scope: ConversationSearchScope::Global,
            limit: 20,
        })
        .expect("run first rebuild batch");
    assert!(first.partial);
    assert!(first.hits.is_empty());
    let rebuilding: (i64, String) = reopened
        .connection
        .query_row(
            "SELECT indexed_message_count, state FROM conversation_recall_heads",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read rebuilding head");
    assert_eq!(rebuilding, (256, "rebuilding".to_owned()));

    let second = reopened
        .search_conversations(ConversationSearchRequest {
            query: "batch-rebuild-token-0".to_owned(),
            scope: ConversationSearchScope::Global,
            limit: 20,
        })
        .expect("finish rebuild");
    assert!(!second.partial);
    assert_eq!(second.hits.len(), 1);
    let ready: (i64, String) = reopened
        .connection
        .query_row(
            "SELECT indexed_message_count, state FROM conversation_recall_heads",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read ready head");
    assert_eq!(ready, (300, "ready".to_owned()));
}

#[test]
fn recall_index_recovers_interrupted_rebuild_without_scanning_at_startup() {
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    seed_session_and_run(&mut engine, "s-recall-interrupted", "r-recall-interrupted");
    engine
        .append_messages(AppendRequest {
            message_step: None,
            operation_id: "append-recall-interrupted".to_owned(),
            session_id: session_id("s-recall-interrupted"),
            run_id: run_id("r-recall-interrupted"),
            messages: vec![user_message(
                "recall-interrupted",
                "interrupted-rebuild-token",
            )],
            created_at_ms: 2_000,
        })
        .expect("append interrupted rebuild fixture");
    engine
        .connection
        .execute(
            "UPDATE conversation_recall_heads
             SET indexed_message_count = 1, state = 'rebuilding'",
            [],
        )
        .expect("stage interrupted rebuild");
    drop(engine);

    let mut reopened = open_engine(&root);
    let head: (i64, String) = reopened
        .connection
        .query_row(
            "SELECT indexed_message_count, state FROM conversation_recall_heads",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read recovered recall head");
    assert_eq!(head, (1, "dirty".to_owned()));
    let page = reopened
        .search_conversations(ConversationSearchRequest {
            query: "interrupted-rebuild-token".to_owned(),
            scope: ConversationSearchScope::Global,
            limit: 20,
        })
        .expect("rebuild interrupted owner lazily");
    assert!(!page.partial);
    assert_eq!(page.hits.len(), 1);
}

#[test]
fn recall_index_returns_ready_results_when_another_owner_cannot_be_rebuilt() {
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    for (session, suffix) in [
        ("s-recall-healthy", "partial-recall-token-healthy"),
        ("s-recall-broken", "partial-recall-token-broken"),
    ] {
        let session_id = session_id(session);
        engine
            .create_session(new_session(session, &engine.sessions_directory))
            .expect("create partial recall fixture");
        commit_completed_turn(&mut engine, &session_id, suffix, 2_000);
    }
    let broken_owner = ConversationOwner::MainSession {
        session_id: session_id("s-recall-broken"),
    };
    let broken_body = body_path(
        &engine
            .session_directory(&session_id("s-recall-broken"))
            .expect("broken session directory"),
        1,
    );
    OpenOptions::new()
        .append(true)
        .open(broken_body)
        .expect("open broken conversation")
        .write_all(b"not-json\n")
        .expect("corrupt derived rebuild source");
    engine.mark_recall_owner_dirty_now(&broken_owner, 1);

    let page = engine
        .search_conversations(ConversationSearchRequest {
            query: "partial-recall-token".to_owned(),
            scope: ConversationSearchScope::Global,
            limit: 20,
        })
        .expect("return partial recall page");
    assert!(page.partial);
    assert_eq!(page.failed_owners, vec![broken_owner.clone()]);
    assert_eq!(page.hits.len(), 2);
    assert!(page.hits.iter().all(|hit| matches!(
        &hit.owner,
        ConversationOwner::MainSession { session_id }
            if session_id.as_str() == "s-recall-healthy"
    )));

    let error = engine
        .search_conversations(ConversationSearchRequest {
            query: "partial-recall-token".to_owned(),
            scope: ConversationSearchScope::Session {
                session_id: session_id("s-recall-broken"),
            },
            limit: 20,
        })
        .expect_err("all unavailable owners must fail explicitly");
    assert_eq!(error.kind(), StoreErrorKind::Unavailable);
}

#[test]
fn missing_fts_is_recreated_as_dirty_without_eager_history_rebuild() {
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    seed_session_and_run(&mut engine, "s-recall-missing-fts", "r-recall-missing-fts");
    engine
        .append_messages(AppendRequest {
            message_step: None,
            operation_id: "append-recall-missing-fts".to_owned(),
            session_id: session_id("s-recall-missing-fts"),
            run_id: run_id("r-recall-missing-fts"),
            messages: vec![user_message("recall-missing-fts", "missing-fts-token")],
            created_at_ms: 2_000,
        })
        .expect("append missing FTS fixture");
    engine
        .connection
        .execute("DROP TABLE conversation_recall_fts", [])
        .expect("drop derived FTS table");
    drop(engine);

    let mut reopened = open_engine(&root);
    assert!(reopened.recall_index_available);
    let derived_count: i64 = reopened
        .connection
        .query_row(
            "SELECT COUNT(*) FROM conversation_recall_documents",
            [],
            |row| row.get(0),
        )
        .expect("count derived documents after startup");
    assert_eq!(derived_count, 0);
    let state: String = reopened
        .connection
        .query_row("SELECT state FROM conversation_recall_heads", [], |row| {
            row.get(0)
        })
        .expect("read missing FTS head");
    assert_eq!(state, "dirty");

    let page = reopened
        .search_conversations(ConversationSearchRequest {
            query: "missing-fts-token".to_owned(),
            scope: ConversationSearchScope::Global,
            limit: 20,
        })
        .expect("lazily rebuild missing FTS");
    assert!(!page.partial);
    assert_eq!(page.hits.len(), 1);
}

#[test]
fn recall_index_failure_never_blocks_authoritative_conversation_commit() {
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    seed_session_and_run(
        &mut engine,
        "s-recall-index-failure",
        "r-recall-index-failure",
    );
    engine
        .connection
        .execute("DROP TABLE conversation_recall_fts", [])
        .expect("break derived FTS index");

    engine
        .append_messages(AppendRequest {
            message_step: None,
            operation_id: "append-recall-index-failure".to_owned(),
            session_id: session_id("s-recall-index-failure"),
            run_id: run_id("r-recall-index-failure"),
            messages: vec![user_message(
                "recall-index-failure",
                "authority-survives-index-failure",
            )],
            created_at_ms: 2_000,
        })
        .expect("commit conversation despite derived index failure");
    let conversation = engine
        .load_conversation(&session_id("s-recall-index-failure"))
        .expect("load authoritative conversation");
    assert_eq!(conversation.messages.len(), 1);
    let head: (i64, String) = engine
        .connection
        .query_row(
            "SELECT indexed_message_count, state FROM conversation_recall_heads",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read degraded recall head");
    assert_eq!(head, (0, "dirty".to_owned()));
}

#[test]
fn recall_index_enforces_result_limit_and_deterministic_order() {
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    seed_session_and_run(&mut engine, "s-recall-limit", "r-recall-limit");
    let messages = (0..120)
        .map(|index| {
            user_message(
                &format!("recall-limit-{index:03}"),
                &format!("shared-limit-token item-{index:03}"),
            )
        })
        .collect();
    engine
        .append_messages(AppendRequest {
            message_step: None,
            operation_id: "append-recall-limit".to_owned(),
            session_id: session_id("s-recall-limit"),
            run_id: run_id("r-recall-limit"),
            messages,
            created_at_ms: 2_000,
        })
        .expect("append recall limit fixture");
    let request = ConversationSearchRequest {
        query: "shared-limit-token".to_owned(),
        scope: ConversationSearchScope::Global,
        limit: 500,
    };

    let first = engine
        .search_conversations(request.clone())
        .expect("first bounded recall query");
    let second = engine
        .search_conversations(request)
        .expect("second bounded recall query");
    assert_eq!(first.hits.len(), 100);
    assert_eq!(first.hits, second.hits);
}

#[test]
fn runtime_startup_does_not_scan_committed_conversation_bodies() {
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    let session = session_id("s-startup-no-body-scan");
    engine
        .create_session(new_session(session.as_str(), &engine.sessions_directory))
        .expect("create startup fixture");
    commit_completed_turn(&mut engine, &session, "startup-no-body-scan", 2_000);

    let body = body_path(
        &engine
            .session_directory(&session)
            .expect("session directory"),
        1,
    );
    OpenOptions::new()
        .append(true)
        .open(body)
        .expect("open conversation body")
        .write_all(b"not-json\n")
        .expect("append invalid body line");
    engine
        .connection
        .execute("DELETE FROM conversation_recall_documents", [])
        .expect("clear derived recall documents");
    engine
        .connection
        .execute(
            "UPDATE conversation_recall_heads
             SET indexed_message_count = 0, state = 'dirty'",
            [],
        )
        .expect("mark recall owner dirty");
    drop(engine);

    // 已提交正文不属于启动投影；只有用户真正检索该 owner 时才会读取并诊断损坏。
    let mut reopened = open_engine(&root);
    let recovered = reopened.load_runtime().expect("load metadata projection");
    assert_eq!(recovered.sessions.len(), 1);
    assert_eq!(recovered.sessions[0].session_id, session);
    assert_eq!(
        reopened
            .search_conversations(ConversationSearchRequest {
                query: "startup-no-body-scan".to_owned(),
                scope: ConversationSearchScope::Session {
                    session_id: session_id("s-startup-no-body-scan"),
                },
                limit: 20,
            })
            .expect_err("corrupt body must be diagnosed on demand")
            .kind(),
        StoreErrorKind::Unavailable
    );
}

#[test]
#[ignore = "manual v0.15 storage performance baseline"]
fn v015_storage_performance_baseline_reports_reproducible_cases() {
    const SESSION_COUNT: usize = 24;
    const TURNS_PER_SESSION: usize = 12;
    const BATCH_SEARCH_COUNT: usize = 100;

    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    for session_index in 0..SESSION_COUNT {
        let session = session_id(&format!("s-performance-{session_index:02}"));
        engine
            .create_session(new_session(session.as_str(), &engine.sessions_directory))
            .expect("create performance session");
        for turn_index in 0..TURNS_PER_SESSION {
            let suffix =
                format!("performance-{session_index:02}-{turn_index:02}-shared-baseline-token");
            commit_completed_turn(
                &mut engine,
                &session,
                &suffix,
                2_000 + (session_index * TURNS_PER_SESSION + turn_index) as i64 * 10,
            );
        }
    }
    engine
        .connection
        .execute("DELETE FROM conversation_recall_documents", [])
        .expect("clear derived recall documents");
    engine
        .connection
        .execute(
            "UPDATE conversation_recall_heads
             SET indexed_message_count = 0, state = 'dirty'",
            [],
        )
        .expect("mark recall owners dirty");
    drop(engine);

    let startup_started = Instant::now();
    let mut reopened = open_engine(&root);
    let recovered = reopened.load_runtime().expect("load baseline runtime");
    let startup_elapsed = startup_started.elapsed();
    assert_eq!(recovered.sessions.len(), SESSION_COUNT);

    let first_search_started = Instant::now();
    let first_page = reopened
        .search_conversations(ConversationSearchRequest {
            query: "shared-baseline-token".to_owned(),
            scope: ConversationSearchScope::Session {
                session_id: session_id("s-performance-00"),
            },
            limit: 20,
        })
        .expect("first lazy recall search");
    let first_search_elapsed = first_search_started.elapsed();
    assert!(!first_page.partial);
    assert_eq!(first_page.hits.len(), 20);

    let incremental_started = Instant::now();
    commit_completed_turn(
        &mut reopened,
        &session_id("s-performance-00"),
        "incremental-baseline-token",
        50_000,
    );
    let incremental_elapsed = incremental_started.elapsed();
    let incremental_page = reopened
        .search_conversations(ConversationSearchRequest {
            query: "incremental-baseline-token".to_owned(),
            scope: ConversationSearchScope::Session {
                session_id: session_id("s-performance-00"),
            },
            limit: 20,
        })
        .expect("search incrementally indexed turn");
    assert_eq!(incremental_page.hits.len(), 2);

    // 先完成其余 owner 的懒重建，批量检索只衡量稳定索引查询，不混入重建成本。
    for _ in 0..64 {
        let page = reopened
            .search_conversations(ConversationSearchRequest {
                query: "shared-baseline-token".to_owned(),
                scope: ConversationSearchScope::Global,
                limit: 20,
            })
            .expect("warm global recall index");
        if !page.partial {
            break;
        }
    }
    let ready_count: i64 = reopened
        .connection
        .query_row(
            "SELECT COUNT(*) FROM conversation_recall_heads WHERE state = 'ready'",
            [],
            |row| row.get(0),
        )
        .expect("count ready recall owners");
    assert_eq!(ready_count as usize, SESSION_COUNT);

    let batch_started = Instant::now();
    for _ in 0..BATCH_SEARCH_COUNT {
        let page = reopened
            .search_conversations(ConversationSearchRequest {
                query: "shared-baseline-token".to_owned(),
                scope: ConversationSearchScope::Global,
                limit: 20,
            })
            .expect("run stable batch search");
        black_box(page);
    }
    let batch_elapsed = batch_started.elapsed();

    println!(
        "{}",
        serde_json::json!({
            "baseline": "v0.15-storage",
            "sessions": SESSION_COUNT,
            "turns_per_session": TURNS_PER_SESSION,
            "messages": SESSION_COUNT * TURNS_PER_SESSION * 2,
            "batch_search_count": BATCH_SEARCH_COUNT,
            "runtime_startup_us": startup_elapsed.as_micros(),
            "first_session_search_us": first_search_elapsed.as_micros(),
            "incremental_turn_commit_us": incremental_elapsed.as_micros(),
            "batch_search_total_us": batch_elapsed.as_micros(),
            "batch_search_average_us": batch_elapsed.as_micros() / BATCH_SEARCH_COUNT as u128,
        })
    );
}

#[test]
fn recall_index_never_exposes_old_generation_while_rebuild_budget_is_exhausted() {
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    for index in 0..9 {
        let session = format!("s-recall-stale-{index}");
        let run = format!("r-recall-stale-{index}");
        seed_session_and_run(&mut engine, &session, &run);
        engine
            .append_messages(AppendRequest {
                message_step: None,
                operation_id: format!("append-recall-stale-{index}"),
                session_id: session_id(&session),
                run_id: run_id(&run),
                messages: vec![user_message(
                    &format!("recall-stale-{index}"),
                    "stale-generation-budget-token",
                )],
                created_at_ms: 2_000 + index,
            })
            .expect("append stale generation fixture");
        // 准备真实可读的新代次，只让派生索引停留在旧代次；缺失正文属于另一种失败场景。
        conversation::create_empty(
            &body_path(&engine.session_directory(&session_id(&session)).unwrap(), 2),
            &ConversationOwner::MainSession {
                session_id: session_id(&session),
            },
            2,
        )
        .expect("prepare current generation");
    }
    let changed = engine
        .connection
        .execute(
            "UPDATE sessions SET body_generation = 2, message_count = 0",
            [],
        )
        .expect("switch authoritative generations without derived maintenance");
    assert_eq!(changed, 9);

    let page = engine
        .search_conversations(ConversationSearchRequest {
            query: "stale-generation-budget-token".to_owned(),
            scope: ConversationSearchScope::Global,
            limit: 100,
        })
        .expect("search while rebuild owner budget is exhausted");
    assert!(page.partial);
    assert!(page.hits.is_empty());
}

#[test]
fn clear_session_atomically_replaces_history_and_preserves_stable_resources() {
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    let mut controller = new_session("s-clear-controller", &engine.sessions_directory);
    controller.role = SessionRole::Controller;
    engine
        .create_session(controller)
        .expect("create clear controller");
    let target_session_id = session_id("s-clear-target");
    let stored = engine
        .create_session(new_session(
            target_session_id.as_str(),
            &engine.sessions_directory,
        ))
        .expect("create clear target");
    let source_input_id = InputId::new("input-clear-target").expect("input id");
    let source_run_id = run_id("r-clear-target");
    let source_message = raw_user_message("user-clear-target", "clear target");
    engine
        .accept_and_claim_input(
            NewStoredInput {
                feedback_answer: None,
                agent_shell_target: None,
                input_id: source_input_id.clone(),
                session_id: target_session_id.clone(),
                idempotency_key: None,
                agent_variant: assistant_protocol::AgentVariant::Build,
                origin: InputOrigin::User,
                goal_binding: None,
                cross_session: None,
                channel_source: Some(desktop_channel_source()),
                skill_activation: None,
                mcp_selection: None,
                message: source_message.clone(),
                new_goal: None,
                resumed_goal: None,
                generated_title: None,
                accepted_at_ms: 2_000,
            },
            source_run_id.clone(),
            assistant_protocol::ApprovalMode::Ask,
        )
        .expect("accept clear source input");
    engine
        .commit_user_message(UserMessageCommit {
            context_management_mode: agent_model::ContextManagementMode::LocalSummary,
            shell: None,
            operation_id: "commit-clear-target".to_owned(),
            input_id: source_input_id,
            run_id: source_run_id.clone(),
            session_id: target_session_id.clone(),
            message: Some(source_message),
            reasoning_effort: None,
            created_at_ms: 2_001,
        })
        .expect("start clear source run");
    engine
        .set_session_proxy(SessionProxyChange {
            target_session_id: target_session_id.clone(),
            controller_session_id: session_id("s-clear-controller"),
            enabled: true,
            changed_at_ms: 2_001,
        })
        .expect("enable clear proxy");
    let report_input_id = InputId::new("i-clear-cross-session-report").expect("input id");
    let mut report_message = raw_user_message("m-clear-cross-session-report", "report");
    report_message.origin = UserMessageOrigin::Runtime;
    report_message.parts.push(UserPart::InternalContext(
        InternalContextPart::new(
            PartId::new("p-clear-cross-session-report").expect("part id"),
            "b-clear-cross-session-report",
            "proxy_report",
            "stable source report",
        )
        .expect("report source"),
    ));
    let report_binding = CrossSessionInputEnvelope {
        chain_id: None,
        binding: CrossSessionInputBinding::ProxyReport {
            source_session_id: target_session_id.clone(),
            source_run_id: source_run_id.clone(),
            source_goal_id: None,
            source_run_status: RunStatus::Completed,
            has_delivery: false,
        },
        reply_route: assistant_runtime::ReplyRoute::SessionDefault,
    };
    let report_input = NewStoredInput {
        feedback_answer: None,
        agent_shell_target: None,
        input_id: report_input_id.clone(),
        session_id: session_id("s-clear-controller"),
        idempotency_key: Some(IdempotencyKey::new("clear-cross-session-report").expect("key")),
        agent_variant: assistant_protocol::AgentVariant::Build,
        origin: InputOrigin::Runtime,
        goal_binding: None,
        cross_session: Some(report_binding.clone()),
        channel_source: None,
        skill_activation: None,
        mcp_selection: None,
        message: report_message,
        new_goal: None,
        resumed_goal: None,
        generated_title: None,
        accepted_at_ms: 2_002,
    };
    engine
        .settle_run(StoredRunSettlement {
            operation_id: "settle-clear-target".to_owned(),
            run_id: source_run_id,
            session_id: target_session_id.clone(),
            status: RunStatus::Completed,
            cancel_requested: false,
            error: None,
            queued_user_message: None,
            messages: vec![assistant_message("assistant-clear-target", "done")],
            message_step: Some(1),
            goal_effect: None,
            proxy_report: Some(Box::new(report_input)),
            finished_at_ms: 2_002,
        })
        .expect("settle source and accept cross-session report");

    let private_marker = Path::new(&stored.environment.session_private_directory).join("keep.txt");
    fs::write(&private_marker, b"private survives").expect("write private marker");
    let attachment_marker =
        Path::new(&stored.environment.session_attachment_directory).join("keep.bin");
    fs::write(&attachment_marker, b"attachment survives").expect("write attachment marker");
    let old_body = body_path(
        &engine
            .session_directory(&target_session_id)
            .expect("session dir"),
        1,
    );
    assert!(old_body.exists());

    let operation_id = IdempotencyKey::new("clear-operation-1").expect("operation id");
    let result = engine
        .clear_session_history(SessionHistoryClear {
            operation_id: operation_id.clone(),
            session_id: target_session_id.clone(),
            expected_generation: 1,
            system_prompt: SystemPromptSnapshot::new(vec!["rebuilt prompt".to_owned()]),

            environment: stored.environment.clone(),
            expected_role: SessionRole::Standard,
            changed_at_ms: 4_000,
        })
        .expect("clear target history");

    assert_eq!(result.source_generation, 1);
    assert_eq!(result.result_generation, 2);
    assert_eq!(
        result.cleanup_status,
        SessionHistoryCleanupStatus::Completed
    );
    assert_eq!(result.session.title, "Session s-clear-target");
    assert_eq!(result.session.message_count, 0);
    assert_eq!(result.session.body_generation, 2);
    assert_eq!(result.session.proxy, None);
    assert_eq!(
        result.session.system_prompt,
        SystemPromptSnapshot::new(vec!["rebuilt prompt".to_owned()])
    );
    assert!(
        engine
            .load_conversation(&target_session_id)
            .expect("empty body")
            .messages
            .is_empty()
    );
    assert!(!old_body.exists());
    assert!(body_path(&engine.session_directory(&target_session_id).unwrap(), 2).exists());
    assert_eq!(
        fs::read(private_marker).expect("private marker"),
        b"private survives"
    );
    assert_eq!(
        fs::read(attachment_marker).expect("attachment marker"),
        b"attachment survives"
    );
    assert!(
        engine
            .load_inputs()
            .expect("load inputs")
            .iter()
            .all(|input| input.session_id != target_session_id)
    );
    assert!(
        engine
            .load_inputs()
            .expect("load cross-session report")
            .iter()
            .any(|input| input.input_id == report_input_id
                && input.cross_session == Some(report_binding.clone()))
    );

    let replay = engine
        .clear_session_history(SessionHistoryClear {
            operation_id,
            session_id: target_session_id.clone(),
            expected_generation: 1,
            system_prompt: SystemPromptSnapshot::new(vec!["ignored retry prompt".to_owned()]),

            environment: stored.environment,
            expected_role: SessionRole::Standard,
            changed_at_ms: 5_000,
        })
        .expect("replay clear operation");
    assert_eq!(replay, result);
}

#[test]
fn clear_session_keeps_user_title_and_rejects_a_busy_snapshot() {
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    let session_id = session_id("s-clear-busy");
    let stored = engine
        .create_session(new_session(session_id.as_str(), &engine.sessions_directory))
        .expect("create busy clear target");
    engine
        .rename_session(SessionTitleChange {
            session_id: session_id.clone(),
            title: "Keep my title".to_owned(),
            changed_at_ms: 1_100,
        })
        .expect("rename clear target");
    let queued = raw_user_message("m-clear-busy", "queued");
    let queued_input_id = InputId::new("i-clear-busy").expect("input id");
    engine
        .accept_input(NewStoredInput {
            feedback_answer: None,
            agent_shell_target: None,
            input_id: queued_input_id.clone(),
            session_id: session_id.clone(),
            idempotency_key: None,
            agent_variant: assistant_protocol::AgentVariant::Build,
            origin: InputOrigin::User,
            goal_binding: None,
            cross_session: None,
            channel_source: Some(desktop_channel_source()),
            skill_activation: None,
            mcp_selection: None,
            message: queued,
            new_goal: None,
            resumed_goal: None,
            generated_title: None,
            accepted_at_ms: 2_000,
        })
        .expect("accept queued clear input");
    let error = engine
        .clear_session_history(SessionHistoryClear {
            operation_id: IdempotencyKey::new("clear-busy-operation").expect("operation id"),
            session_id: session_id.clone(),
            expected_generation: 1,
            system_prompt: SystemPromptSnapshot::new(vec!["new prompt".to_owned()]),

            environment: stored.environment,
            expected_role: SessionRole::Standard,
            changed_at_ms: 3_000,
        })
        .expect_err("busy clear must fail");
    assert_eq!(error.kind(), StoreErrorKind::Conflict);
    let session = engine
        .load_sessions()
        .expect("load unchanged session")
        .into_iter()
        .find(|session| session.session_id == session_id)
        .expect("busy session");
    assert_eq!(session.body_generation, 1);
    assert_eq!(session.title, "Keep my title");

    engine
        .cancel_queued_input(&session_id, &queued_input_id)
        .expect("remove busy input");
    let environment = engine
        .load_session_environment(&session_id)
        .expect("stable clear environment");
    let cleared = engine
        .clear_session_history(SessionHistoryClear {
            operation_id: IdempotencyKey::new("clear-user-title-operation").expect("operation id"),
            session_id: session_id.clone(),
            expected_generation: 1,
            system_prompt: SystemPromptSnapshot::new(vec!["new prompt".to_owned()]),

            environment,
            expected_role: SessionRole::Standard,
            changed_at_ms: 4_000,
        })
        .expect("clear user titled session");
    assert_eq!(cleared.session.title, "Keep my title");
    assert_eq!(cleared.session.title_origin, SessionTitleOrigin::User);
}

#[test]
fn clear_cleanup_pending_keeps_new_history_authoritative_and_recovers() {
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    let session_id = session_id("s-clear-recovery");
    let stored = engine
        .create_session(new_session(session_id.as_str(), &engine.sessions_directory))
        .expect("create clear recovery target");
    commit_completed_turn(&mut engine, &session_id, "clear-recovery", 2_000);
    let unexpected =
        Path::new(&stored.environment.session_tool_image_directory).join("unexpected.txt");
    fs::write(&unexpected, b"blocks exact cleanup").expect("write unexpected image entry");

    let result = engine
        .clear_session_history(SessionHistoryClear {
            operation_id: IdempotencyKey::new("clear-recovery-operation").expect("operation id"),
            session_id: session_id.clone(),
            expected_generation: 1,
            system_prompt: SystemPromptSnapshot::new(vec!["recovered prompt".to_owned()]),

            environment: stored.environment,
            expected_role: SessionRole::Standard,
            changed_at_ms: 3_000,
        })
        .expect("clear with pending cleanup");
    assert_eq!(result.cleanup_status, SessionHistoryCleanupStatus::Pending);
    assert_eq!(engine.session_generation(&session_id).unwrap(), 2);
    assert!(
        engine
            .load_conversation(&session_id)
            .unwrap()
            .messages
            .is_empty()
    );
    assert!(body_path(&engine.session_directory(&session_id).unwrap(), 1).exists());
    assert_eq!(
        engine
            .connection
            .query_row(
                "SELECT state FROM session_history_operations
                 WHERE operation_id = 'clear-recovery-operation'",
                [],
                |row| row.get::<_, String>(0),
            )
            .expect("pending receipt"),
        "cleanup_pending"
    );

    drop(engine);
    let mut engine = open_engine(&root);
    let recovered = engine.load_runtime().expect("load pending clear runtime");
    let recovered_session = recovered
        .sessions
        .iter()
        .find(|session| session.session_id == session_id)
        .expect("recovered clear session");
    assert_eq!(recovered_session.body_generation, 2);
    assert_eq!(
        recovered_session.conversation_state,
        StoredConversationState::Available
    );

    fs::remove_file(unexpected).expect("remove cleanup blocker");
    engine
        .recover_session_history_operations()
        .expect("recover pending cleanup");
    assert!(!body_path(&engine.session_directory(&session_id).unwrap(), 1).exists());
    assert_eq!(
        engine
            .connection
            .query_row(
                "SELECT state FROM session_history_operations
                 WHERE operation_id = 'clear-recovery-operation'",
                [],
                |row| row.get::<_, String>(0),
            )
            .expect("completed receipt"),
        "completed"
    );
}

#[test]
fn interrupted_clear_preparation_removes_only_the_unpublished_generation() {
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    let session_id = session_id("s-clear-preparing-recovery");
    engine
        .create_session(new_session(session_id.as_str(), &engine.sessions_directory))
        .expect("create preparing clear fixture");
    commit_completed_turn(&mut engine, &session_id, "clear-preparing-recovery", 2_000);
    engine
        .connection
        .execute(
            "INSERT INTO session_history_operations (
                operation_id, session_id, kind, state, source_generation,
                result_generation, created_at_ms, finished_at_ms
             ) VALUES ('clear-preparing-crash', ?1, 'clear', 'preparing', 1, 2, 3_000, NULL)",
            [session_id.as_str()],
        )
        .expect("insert preparing receipt");
    let session_directory = engine.session_directory(&session_id).expect("session dir");
    super::create_new_private_file(&body_path(&session_directory, 2))
        .expect("create unpublished body");
    drop(engine);

    let mut engine = open_engine(&root);
    let recovered = engine.load_runtime().expect("recover preparing clear");
    let session = recovered
        .sessions
        .iter()
        .find(|session| session.session_id == session_id)
        .expect("recovered session");
    assert_eq!(session.body_generation, 1);
    assert_eq!(session.message_count, 2);
    assert!(!body_path(&session_directory, 2).exists());
    assert_eq!(
        engine
            .load_conversation(&session_id)
            .unwrap()
            .messages
            .len(),
        2
    );
    assert_eq!(
        engine
            .connection
            .query_row(
                "SELECT state FROM session_history_operations
                 WHERE operation_id = 'clear-preparing-crash'",
                [],
                |row| row.get::<_, String>(0),
            )
            .expect("interrupted receipt"),
        "interrupted"
    );
}

#[test]
fn clear_switch_transaction_failure_keeps_old_history_and_removes_new_file() {
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    let session_id = session_id("s-clear-switch-failure");
    let stored = engine
        .create_session(new_session(session_id.as_str(), &engine.sessions_directory))
        .expect("create switch failure fixture");
    commit_completed_turn(&mut engine, &session_id, "clear-switch-failure", 2_000);
    engine
        .connection
        .execute_batch(
            "CREATE TEMP TRIGGER fail_clear_switch
             BEFORE UPDATE OF body_generation ON sessions
             BEGIN SELECT RAISE(FAIL, 'injected clear switch failure'); END;",
        )
        .expect("install clear switch failure");

    let error = engine
        .clear_session_history(SessionHistoryClear {
            operation_id: IdempotencyKey::new("clear-switch-failure").expect("operation id"),
            session_id: session_id.clone(),
            expected_generation: 1,
            system_prompt: SystemPromptSnapshot::new(vec!["must not commit".to_owned()]),

            environment: stored.environment,
            expected_role: SessionRole::Standard,
            changed_at_ms: 3_000,
        })
        .expect_err("clear switch transaction must fail");
    assert_eq!(error.kind(), StoreErrorKind::Conflict);
    assert_eq!(engine.session_generation(&session_id).unwrap(), 1);
    assert_eq!(
        engine
            .load_conversation(&session_id)
            .unwrap()
            .messages
            .len(),
        2
    );
    assert!(!body_path(&engine.session_directory(&session_id).unwrap(), 2).exists());
    assert!(
        engine
            .load_session_state(&session_id)
            .expect("old input remains")
            .state
            .inputs
            .iter()
            .any(|input| input.session_id == session_id)
    );
    assert_eq!(
        engine
            .connection
            .query_row(
                "SELECT state FROM session_history_operations
                 WHERE operation_id = 'clear-switch-failure'",
                [],
                |row| row.get::<_, String>(0),
            )
            .expect("interrupted transaction receipt"),
        "interrupted"
    );
}

#[tokio::test]
async fn recall_queries_share_the_bounded_store_worker() {
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    let session = session_id("s-recall-worker");
    engine
        .create_session(new_session(session.as_str(), &engine.sessions_directory))
        .expect("create worker recall fixture");
    commit_completed_turn(&mut engine, &session, "worker-recall-token", 2_000);
    drop(engine);

    let store = LocalRuntimeStore::open(root.path(), 2)
        .await
        .expect("open recall store worker");
    let request = ConversationSearchRequest {
        query: "worker-recall-token".to_owned(),
        scope: ConversationSearchScope::Global,
        limit: 20,
    };
    let (first, second) = tokio::join!(
        store.search_conversations(request.clone()),
        store.search_conversations(request),
    );
    assert_eq!(first.expect("first worker search").hits.len(), 2);
    assert_eq!(second.expect("second worker search").hits.len(), 2);
    store.shutdown().await.expect("shutdown recall worker");
}

#[test]
fn mcp_command_rows_are_not_recovered_as_message_inputs() {
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    let session = session_id("s-mcp-command-baseline");
    engine
        .create_session(new_session(session.as_str(), &engine.sessions_directory))
        .expect("create session");
    engine
        .connection
        .execute(
            "INSERT INTO inputs (
                input_id, session_id, user_message_id, state, input_kind, command_json,
                accepted_at_ms, origin
             ) VALUES (
                'command-mcp-refresh', ?1, 'message-mcp-refresh', 'queued', 'command',
                '{\"type\":\"mcp_refresh\",\"payload\":{}}', 2_000, 'runtime'
             )",
            [session.as_str()],
        )
        .expect("insert command fixture");
    drop(engine);

    let mut engine = open_engine(&root);
    assert!(
        engine
            .load_inputs()
            .expect("load message inputs")
            .is_empty(),
        "a Command must never be projected as a message Input with a Run"
    );
    assert_eq!(
        engine
            .connection
            .query_row(
                "SELECT COUNT(*) FROM runs WHERE input_id = 'command-mcp-refresh'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .expect("command Run count"),
        0
    );
}

#[test]
fn mcp_selection_and_goal_identity_recover_without_a_catalog_copy() {
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    let session = session_id("s-mcp-selection-baseline");
    engine
        .create_session(new_session(session.as_str(), &engine.sessions_directory))
        .expect("create session");
    let mut selected = input_selections::selected_input(&session, "mcp-selection", false);
    selected.message.id = MessageId::new("message-mcp-selection").unwrap();
    selected.mcp_selection.as_mut().unwrap().message_id = selected.message.id.clone();
    engine.accept_input(selected.clone()).unwrap();
    input_selections::complete_selected_turn(&mut engine, &selected);

    let objective_part = StoredGoalObjectivePart::Text(TextPart {
        id: PartId::new("goal-mcp-text").expect("part id"),
        text: "use selected server".to_owned(),
    });
    let objective_hash = format!(
        "sha256-v1:{:x}",
        Sha256::digest(
            serde_json::to_vec(&vec![objective_part.clone()]).expect("encode objective")
        )
    );
    let goal = StoredGoal {
        goal_id: GoalId::new("goal-mcp-selection").expect("goal id"),
        session_id: session.clone(),
        objective: StoredGoalObjective {
            source_message_id: MessageId::new("message-mcp-selection").expect("message id"),
            payload: vec![objective_part],
            payload_hash: objective_hash,
        },
        mcp_server_key: Some(McpServerKey::new("github").expect("server key")),
        state: StoredGoalState::Running,
        pause_reason: None,
        generation: 1,
        turn: 1,
        budget: StoredGoalBudget {
            max_runs: 20,
            max_total_tokens: 500_000,
            max_consecutive_failures: 3,
            used_runs: 0,
            used_total_tokens: 0,
            usage_complete: true,
        },
        consecutive_failures: 0,
        created_at_ms: 2_000,
        updated_at_ms: 2_000,
        completed_at_ms: None,
    };
    let transaction = engine.connection.transaction().expect("goal transaction");
    super::goal::insert_new_goal(&transaction, &goal).expect("insert goal");
    transaction.commit().expect("commit goal");
    drop(engine);

    let mut engine = open_engine(&root);
    let selections = engine
        .load_conversation_history(ConversationOwner::MainSession {
            session_id: session.clone(),
        })
        .unwrap()
        .facts
        .mcp_selections;
    assert_eq!(selections.len(), 1);
    assert_eq!(selections[0].server_key.as_str(), "github");
    let encoded = serde_json::to_string(&selections[0]).expect("encode selection");
    assert!(!encoded.contains("tools"));
    assert!(!encoded.contains("catalog"));
    assert_eq!(
        engine.load_all_goals().expect("recover goals")[0]
            .mcp_server_key
            .as_ref()
            .map(McpServerKey::as_str),
        Some("github")
    );
}

#[test]
fn controller_refresh_leaves_prompt_unchanged_and_survives_reopen() {
    use assistant_protocol::{McpRefreshControlResultSnapshot, McpRefreshOutcome, SessionCommand};
    use assistant_runtime::{
        NewStoredSessionCommand, SessionCommandCommit, StoredSessionCommandResult,
    };
    let root = TempDir::new().expect("isolated controller refresh store");
    let mut engine = open_engine(&root);
    let mut session = new_session("refresh-controller", &engine.sessions_directory);
    session.role = assistant_runtime::SessionRole::Controller;
    let session_id = session.session_id.clone();
    let prompt = session.system_prompt.clone();
    engine.create_session(session).expect("controller");
    for (index, command) in [
        SessionCommand::McpRefresh { server: None },
        SessionCommand::SkillRefresh,
        SessionCommand::AgentShellSwitch {
            shell: assistant_protocol::ShellKind::Cmd,
        },
    ]
    .into_iter()
    .enumerate()
    {
        let input_id = InputId::new(format!("controller-refresh-{index}")).expect("id");
        let message_id = format!("controller-refresh-message-{index}");
        engine
            .accept_session_command(NewStoredSessionCommand {
                input_id: input_id.clone(),
                session_id: session_id.clone(),
                idempotency_key: None,
                user_message_id: MessageId::new(&message_id).expect("message"),
                agent_variant: assistant_protocol::AgentVariant::Build,
                command,
                accepted_at_ms: 2000,
            })
            .expect("controller command accepted");
        let ConversationMessage::User(mut message) = user_message(&message_id, "refresh result")
        else {
            panic!("user message")
        };
        message.origin = UserMessageOrigin::Runtime;
        let result = if index == 0 {
            StoredSessionCommandResult::Mcp(McpRefreshControlResultSnapshot {
                outcome: McpRefreshOutcome::Success,
                servers: vec![assistant_protocol::McpServerRefreshResultSnapshot {
                    server_key: McpServerKey::new("legacy-lazy-server").unwrap(),
                    outcome: assistant_protocol::McpServerRefreshOutcome::Deferred,
                    tool_count: 0,
                    diagnostic: None,
                }],
            })
        } else if index == 1 {
            StoredSessionCommandResult::SkillRefresh {
                success: true,
                skill_count: 0,
            }
        } else {
            StoredSessionCommandResult::ShellSwitch {
                shell: assistant_protocol::ShellKind::Cmd,
                previous_shell: None,
                environment: Some(Box::new(assistant_runtime::FrozenShellEnvironment {
                    kind: assistant_protocol::ShellKind::Cmd,
                    operating_system: "windows".to_owned(),
                    program: "fixture-cmd.exe".to_owned(),
                    fixed_args: vec!["/c".to_owned()],
                    command_prefix: String::new(),
                    dialect: "cmd".to_owned(),
                })),
                error: None,
            }
        };
        let commit = SessionCommandCommit {
            operation_id: format!("controller-commit-{index}"),
            input_id,
            session_id: session_id.clone(),
            result,
            message,
            committed_at_ms: 3000,
        };
        engine
            .commit_session_command(commit.clone())
            .expect("commit");
        engine
            .commit_session_command(commit)
            .expect("idempotent commit");
    }
    drop(engine);
    let mut engine = open_engine(&root);
    let recovered = engine.load_runtime().expect("reopen");
    assert_eq!(recovered.sessions[0].system_prompt, prompt);
    assert_eq!(recovered.sessions[0].body_generation, 4);
    assert_eq!(recovered.session_commands.len(), 3);
    assert_eq!(
        recovered.sessions[0].agent_shell_kind,
        Some(assistant_protocol::ShellKind::Cmd)
    );
    assert_eq!(
        recovered.sessions[0]
            .agent_shell_environment
            .as_ref()
            .unwrap()
            .program,
        "fixture-cmd.exe"
    );
    assert!(recovered.runs.is_empty());
    assert_eq!(
        engine
            .load_conversation(&session_id)
            .expect("conversation")
            .messages
            .len(),
        3
    );
}

#[tokio::test]
async fn duplicate_call_in_ready_exchange_does_not_prevent_runtime_startup() {
    use std::sync::Arc;
    let root = tempfile::tempdir().expect("isolated runtime");
    let mut engine = open_engine(&root);
    seed_session_and_run(&mut engine, "s-isolated", "r-isolated");
    engine
        .create_session(new_session("s-healthy", &engine.sessions_directory))
        .expect("healthy session");
    engine
        .append_messages(AppendRequest {
            operation_id: "existing-exchange".to_owned(),
            session_id: session_id("s-isolated"),
            run_id: run_id("r-isolated"),
            messages: tool_exchange_with_ids("prior-assistant", "call-1", "prior-result"),
            message_step: Some(1),
            created_at_ms: 1_400,
        })
        .expect("valid original body");
    engine
        .connection
        .execute(
            "UPDATE runs SET status = 'running', started_at_ms = 1500 WHERE run_id = 'r-isolated'",
            [],
        )
        .expect("running fixture");
    let pending = pending_tool_exchange("s-isolated", "r-isolated", "receipt-isolated");
    // 直接构造旧版本留下的 ready 记录；本测试不执行工具、不修改真实 Runtime Home。
    engine.connection.execute("INSERT INTO pending_tool_exchanges (receipt_id, session_id, run_id, step, assistant_json, results_json, state, created_at_ms) VALUES ('receipt-isolated', 's-isolated', 'r-isolated', 2, ?1, ?2, 'ready', 2000)", params![serde_json::to_string(&pending.assistant).unwrap(), serde_json::to_string(&tool_results()).unwrap()]).expect("legacy ready fixture");
    let body = body_path(
        &engine.session_directory(&session_id("s-isolated")).unwrap(),
        1,
    );
    let before = fs::read(&body).expect("body before startup");
    drop(engine);

    let store = Arc::new(
        LocalRuntimeStore::open(root.path(), 32)
            .await
            .expect("open store"),
    );
    let resources = crate::resources::HostResources::new(root.path()).expect("host resources");
    let runtime = assistant_runtime::AssistantRuntime::open_with_recall_key(
        assistant_runtime::RuntimeConfig::new(std::num::NonZeroUsize::new(32).unwrap()),
        Arc::new(crate::config_source::LocalConfigSource::new(
            root.path().join("config.toml"),
        )),
        resources.model_factory,
        resources.session_environment_factory,
        resources.skill_package_source,
        resources.run_tool_factory,
        resources.child_task_workspace_factory,
        store.clone(),
        store.clone(),
        [17; 32],
    )
    .await
    .expect("one unavailable session must not prevent startup");
    let snapshot = runtime
        .get_application_snapshot(Default::default())
        .await
        .expect("application snapshot remains available");
    assert_eq!(
        runtime
            .list_sessions(Default::default())
            .await
            .unwrap()
            .sessions
            .len(),
        2
    );
    drop(snapshot);
    assert!(
        runtime
            .get_session(assistant_protocol::GetSessionRequest {
                session_id: session_id("s-healthy")
            })
            .await
            .is_ok()
    );
    assert!(
        runtime
            .resume_session(assistant_protocol::ResumeSessionRequest {
                session_id: session_id("s-isolated")
            })
            .await
            .is_err()
    );
    runtime
        .shutdown(Default::default())
        .await
        .expect("shutdown");
    assert_eq!(fs::read(body).expect("body after startup"), before);
    let connection = Connection::open_with_flags(
        root.path().join(DATA_DIRECTORY).join(DATABASE_FILE),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM pending_tool_exchanges", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        connection
            .query_row(
                "SELECT status FROM runs WHERE run_id = 'r-isolated'",
                [],
                |row| row.get::<_, String>(0)
            )
            .unwrap(),
        "running"
    );
}

#[test]
fn session_summary_refresh_reads_one_large_prefix_without_loading_bodies() {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(".runtime-test");
    fs::create_dir_all(&base).unwrap();
    let root = tempfile::Builder::new()
        .prefix("f02-list-prefix-")
        .tempdir_in(base)
        .unwrap();
    let mut engine = open_engine(&root);
    for index in 0..501 {
        let id = format!("s-prefix-{index:03}");
        engine
            .create_session(new_session(&id, &engine.sessions_directory))
            .unwrap();
    }
    // 实际摘要入口只读取 sessions/inputs/devices/session_resources；正文损坏不应影响列表。
    let body = body_path(
        &engine
            .session_directory(&session_id("s-prefix-000"))
            .unwrap(),
        1,
    );
    fs::write(&body, b"invalid historical body\n").unwrap();
    let query = |offset, limit| assistant_runtime::SessionSummaryQuery {
        assistant_id: None,
        contact_id: None,
        group: None,
        pinned_only: false,
        filter: assistant_protocol::SessionListFilter::Active,
        session_id: None,
        role: None,
        query: None,
        offset,
        limit,
    };
    let page = engine.query_session_summaries(query(0, 500)).unwrap();
    assert_eq!(page.len(), 500);
    assert_eq!(page[0].session_id, session_id("s-prefix-000"));
    assert_eq!(page[499].session_id, session_id("s-prefix-499"));
    let tail = engine.query_session_summaries(query(500, 100)).unwrap();
    assert_eq!(tail.len(), 1);
    assert_eq!(tail[0].session_id, session_id("s-prefix-500"));
    for table in ["sessions", "session_usage", "conversation_recall_heads"] {
        assert_eq!(
            engine
                .connection
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| row
                    .get::<_, u32>(0))
                .unwrap(),
            501,
            "fixture count in {table}"
        );
    }
    assert_eq!(fs::read(body).unwrap(), b"invalid historical body\n");
    println!(
        "isolated SQLite: {}; sessions/session_usage/conversation_recall_heads=501 each; prefix=500, tail=1; disposable fixture",
        root.path()
            .join(DATA_DIRECTORY)
            .join(DATABASE_FILE)
            .display()
    );
}

#[test]
fn lazy_startup_and_summary_pages_ignore_unrelated_corrupt_details() {
    let root = TempDir::new().expect("isolated lazy fixture");
    let mut engine = open_engine(&root);
    for index in 0..23 {
        let id = format!("s-lazy-{index:03}");
        engine
            .create_session(new_session(&id, &engine.sessions_directory))
            .unwrap();
    }
    engine.connection.execute("UPDATE sessions SET system_prompt_json = 'invalid-json' WHERE session_id = 's-lazy-022'", []).unwrap();
    let healthy_id = session_id("s-lazy-000");
    let body = body_path(&engine.session_directory(&healthy_id).unwrap(), 1);
    fs::write(&body, b"invalid historical body\n").unwrap();
    let orphan = engine
        .session_directory(&healthy_id)
        .unwrap()
        .join("tool-images/keep-me.part");
    fs::write(&orphan, b"preserve until explicit maintenance").unwrap();
    drop(engine);
    let mut reopened = open_engine(&root);
    let globals = reopened.load_runtime_globals().unwrap();
    assert!(globals.sessions.is_empty() && globals.inputs.is_empty() && globals.runs.is_empty());
    let mut ids = Vec::new();
    for offset in [0, 7, 14, 21] {
        let page = reopened
            .query_session_summaries(assistant_runtime::SessionSummaryQuery {
                assistant_id: None,
                contact_id: None,
                group: None,
                pinned_only: false,
                filter: assistant_protocol::SessionListFilter::All,
                session_id: None,
                role: None,
                query: None,
                offset,
                limit: 7,
            })
            .unwrap();
        ids.extend(page.into_iter().map(|s| s.session_id));
    }
    assert_eq!(ids.len(), 23);
    assert_eq!(
        ids.iter().collect::<std::collections::BTreeSet<_>>().len(),
        23
    );
    // 全局／摘要仍不扫描正文；首次读取本会话历史时必须明确拒绝损坏，不能退回 SQL。
    assert!(reopened.load_session_state(&healthy_id).is_err());
    assert!(
        reopened
            .load_session_state(&session_id("s-lazy-022"))
            .is_err()
    );
    assert_eq!(fs::read(&body).unwrap(), b"invalid historical body\n");
    assert!(orphan.exists());
}

#[test]
fn native_compaction_appends_in_place_and_recovers_ready_state_without_duplicate_usage() {
    let root = tempfile::tempdir().unwrap();
    let mut engine = open_engine(&root);
    seed_session_and_run(&mut engine, "s-native-state", "r-native-state");
    engine.connection.execute("UPDATE sessions SET context_management_mode = 'server_compaction' WHERE session_id = 's-native-state'", []).unwrap();
    engine
        .connection
        .execute(
            "UPDATE runs SET status = 'running' WHERE run_id = 'r-native-state'",
            [],
        )
        .unwrap();
    engine
        .append_messages(append_request(
            "native-original",
            "s-native-state",
            "r-native-state",
        ))
        .unwrap();
    let original = engine
        .load_conversation(&session_id("s-native-state"))
        .unwrap();
    let native_message = |id: &str| {
        let mut message = match assistant_message(id, "") {
            ConversationMessage::Assistant(message) => message,
            _ => unreachable!(),
        };
        message.purpose = agent_types::AssistantMessagePurpose::ContextCompaction;
        message.usage = Some(TokenUsage {
            input_tokens: 20,
            output_tokens: 10,
            total_tokens: 30,
            cached_input_tokens: None,
            reasoning_tokens: None,
        });
        message.parts = vec![AssistantPart::ProviderState(
            OpaqueProviderState::new_routed(
                ProviderId::new("synthetic").unwrap(),
                ProtocolId::new("responses").unwrap(),
                "responses.compacted_window",
                "application/json",
                1,
                None,
                "a".repeat(64),
                b"{}".to_vec(),
            )
            .unwrap()
            .with_context_effect(agent_types::ProviderContextEffect::ReplacePriorContext)
            .unwrap(),
        )];
        ConversationMessage::Assistant(message)
    };
    let first = native_message("compact-first");
    let committed = engine
        .replace_context(ContextReplacement {
            target: ContextReplacementTarget::Run {
                session_id: session_id("s-native-state"),
                run_id: run_id("r-native-state"),
            },
            conversation: ConversationSnapshot::new(vec![first.clone()]),
            system_prompt: None,
            changed_at_ms: 2001,
        })
        .unwrap();
    assert_eq!(committed.source_generation, committed.result_generation);
    assert_eq!(
        committed.product_message_count,
        original.messages.len() as u64 + 1
    );
    let mut expected = original.messages;
    expected.push(first);
    assert_eq!(
        engine
            .load_conversation(&session_id("s-native-state"))
            .unwrap()
            .messages,
        expected
    );
    // 模拟完整写入但 SQLite 业务提交前退出；现有 staged append 负责唯一收口。
    let second = native_message("compact-second");
    engine
        .stage_append(AppendRequest {
            operation_id: "native-ready".into(),
            session_id: session_id("s-native-state"),
            run_id: run_id("r-native-state"),
            messages: vec![second.clone()],
            message_step: None,
            created_at_ms: 2002,
        })
        .unwrap();
    engine.write_staged_append("native-ready").unwrap();
    drop(engine);
    let mut reopened = open_engine(&root);
    reopened.load_runtime().unwrap();
    expected.push(second);
    assert_eq!(
        reopened
            .load_conversation(&session_id("s-native-state"))
            .unwrap()
            .messages,
        expected
    );
    assert_eq!(
        reopened
            .session_generation(&session_id("s-native-state"))
            .unwrap(),
        committed.result_generation
    );
    for _ in 0..2 {
        reopened.load_runtime().unwrap();
        let count: i64 = reopened.connection.query_row("SELECT COUNT(*) FROM model_request_records WHERE session_id = 's-native-state' AND request_kind = 'context_compaction'", [], |row| row.get(0)).unwrap();
        assert_eq!(count, 2);
        let total: i64 = reopened.connection.query_row("SELECT SUM(total_tokens) FROM model_request_records WHERE session_id = 's-native-state' AND request_kind = 'context_compaction'", [], |row| row.get(0)).unwrap();
        assert_eq!(total, 60);
    }
    let page = reopened
        .load_conversation_window(ConversationWindowRequest {
            owner: ConversationOwner::MainSession {
                session_id: session_id("s-native-state"),
            },
            generation: committed.result_generation,
            end: assistant_runtime::ConversationWindowEnd::Latest,
            turn_limit: 10,
        })
        .unwrap();
    assert_eq!(
        page.total, 2,
        "native states remain outside transcript pagination"
    );
}

#[test]
fn accepted_run_adopts_refreshed_context_mode_atomically_for_new_and_committed_inputs() {
    use agent_model::ContextManagementMode::{LocalSummary, ServerCompaction};
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.runtime-test");
    fs::create_dir_all(&base).unwrap();
    // 新建一次性 SQLite：仅 sessions、inputs、runs 与正文追加流水，由本测试独占。
    let root = tempfile::Builder::new()
        .prefix("f01-mode-refresh-")
        .tempdir_in(base)
        .unwrap();
    let mut engine = open_engine(&root);
    for (name, has_message) in [("queued", true), ("committed", false)] {
        seed_session_and_run(&mut engine, name, name);
        engine
            .connection
            .execute(
                "UPDATE sessions SET context_management_mode='local_summary' WHERE session_id=?1",
                [name],
            )
            .unwrap();
        let message = raw_user_message(&format!("user-{name}"), "continue history");
        if has_message {
            engine
                .connection
                .execute(
                    "UPDATE inputs SET state='queued', queued_message_json=?1 WHERE input_id=?2",
                    params![
                        serde_json::to_string(&message).unwrap(),
                        format!("input-{name}")
                    ],
                )
                .unwrap();
        }
        let commit = |mode| UserMessageCommit {
            context_management_mode: mode,
            shell: None,
            operation_id: format!("claim-{name}"),
            input_id: InputId::new(format!("input-{name}")).unwrap(),
            run_id: run_id(name),
            session_id: session_id(name),
            message: has_message.then(|| message.clone()),
            reasoning_effort: None,
            created_at_ms: 2000,
        };
        engine
            .commit_user_message(commit(ServerCompaction))
            .unwrap();
        let started = engine.load_session_state(&session_id(name)).unwrap();
        assert_eq!(
            started.state.sessions[0].context_management_mode,
            Some(ServerCompaction)
        );
        assert_eq!(
            started.state.inputs[0].state,
            assistant_runtime::StoredInputState::Committed
        );
        assert_eq!(started.state.runs[0].status, RunStatus::Running);
        assert_eq!(
            started.state.sessions[0].message_count,
            u64::from(has_message)
        );
        // 活动 Run 不可重新领取或换机制；失败的准入事务不能留下模式改动。
        assert!(engine.commit_user_message(commit(LocalSummary)).is_err());
        assert_eq!(
            engine
                .load_session_state(&session_id(name))
                .unwrap()
                .state
                .sessions[0]
                .context_management_mode,
            Some(ServerCompaction)
        );
        assert_eq!(engine.staged_append_count().unwrap(), 0);
    }
    drop(engine);
    let mut engine = open_engine(&root);
    for name in ["queued", "committed"] {
        let restored = engine.load_session_state(&session_id(name)).unwrap();
        assert_eq!(
            restored.state.sessions[0].context_management_mode,
            Some(ServerCompaction)
        );
        assert_eq!(restored.state.runs[0].status, RunStatus::Running);
    }
    for table in ["sessions", "inputs", "runs"] {
        let count: i64 = engine
            .connection
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, 2);
    }
}

/// 执行夹具明确越过队列领取边界；暂存/撤销测试不得调用此入口。
impl StorageEngine {
    fn accept_and_claim_input(
        &mut self,
        mut input: NewStoredInput,
        run_id: RunId,
        approval_mode: assistant_protocol::ApprovalMode,
    ) -> super::StorageResult<assistant_runtime::AcceptedInput> {
        if let Some(activation) = input.skill_activation.as_mut() {
            activation.run_id = None;
        }
        let accepted = self.accept_input(input.clone())?;
        if accepted.is_duplicate() {
            return Ok(accepted);
        }
        self.claim_input(
            assistant_runtime::StoredRun {
                shell: None,
                run_id,
                session_id: input.session_id.clone(),
                input_id: input.input_id.clone(),
                attempt: 1,
                status: RunStatus::Accepted,
                agent_variant: input.agent_variant,
                approval_mode,
                reasoning_effort: None,
                cancel_requested: false,
                error: None,
                message_ids: Vec::new(),
                message_steps: Default::default(),
                created_at_ms: input.accepted_at_ms,
                started_at_ms: None,
                finished_at_ms: None,
            },
            None,
        )?;
        let input = self
            .load_input_for_id(&input.session_id, &input.input_id)?
            .expect("accepted fixture input");
        self.existing_input_acceptance(input)
    }
}

fn fixture_run_id(input: &NewStoredInput) -> RunId {
    let id = input.input_id.as_str();
    run_id(&if let Some(suffix) = id.strip_prefix("i-") {
        format!("r-{suffix}")
    } else {
        id.replace("input", "run")
    })
}

fn claim_fixture(engine: &mut StorageEngine, input: &NewStoredInput) {
    engine
        .claim_input(
            assistant_runtime::StoredRun {
                shell: None,
                run_id: fixture_run_id(input),
                session_id: input.session_id.clone(),
                input_id: input.input_id.clone(),
                attempt: 1,
                status: RunStatus::Accepted,
                agent_variant: input.agent_variant,
                approval_mode: assistant_protocol::ApprovalMode::Ask,
                reasoning_effort: None,
                cancel_requested: false,
                error: None,
                message_ids: Vec::new(),
                message_steps: Default::default(),
                created_at_ms: input.accepted_at_ms,
                started_at_ms: None,
                finished_at_ms: None,
            },
            None,
        )
        .unwrap();
}

fn accepted_input(value: &assistant_runtime::AcceptedInput) -> &assistant_runtime::StoredInput {
    match value {
        assistant_runtime::AcceptedInput::Control { input, .. } => input,
        _ => panic!("expected Input control"),
    }
}
fn claim_stored_fixture(
    engine: &mut StorageEngine,
    input: &assistant_runtime::StoredInput,
    run_id: RunId,
) {
    engine
        .claim_input(stored_claim_fixture(input, run_id), None)
        .unwrap();
}

fn stored_claim_fixture(
    input: &assistant_runtime::StoredInput,
    run_id: RunId,
) -> assistant_runtime::StoredRun {
    assistant_runtime::StoredRun {
        shell: None,
        run_id,
        session_id: input.session_id.clone(),
        input_id: input.input_id.clone(),
        attempt: 1,
        status: RunStatus::Accepted,
        agent_variant: input.agent_variant,
        approval_mode: assistant_protocol::ApprovalMode::Ask,
        reasoning_effort: None,
        cancel_requested: false,
        error: None,
        message_ids: Vec::new(),
        message_steps: Default::default(),
        created_at_ms: input.accepted_at_ms,
        started_at_ms: None,
        finished_at_ms: None,
    }
}

/// 事项按人或按群过滤、按修订号更新；汇总只记活动助理，删除助理一并清理。
#[test]
fn matters_filter_by_person_and_group_and_digest_progress_is_recorded() {
    use assistant_protocol::{AssistantContactId, AssistantId};
    use assistant_runtime::{
        MatterChange, MatterDigestCommit, MatterFilter, MatterQuery, MatterStatus, StoreErrorKind,
        StoredMatter,
    };
    let root = TempDir::new().expect("runtime home");
    let mut engine = open_engine(&root);
    engine
        .connection
        .execute_batch(
            "INSERT INTO assistants(assistant_id,name,specialist_agents_json,capabilities_json,created_at_ms,updated_at_ms)
                VALUES('a','甲','[]','{}',1,1);
             INSERT INTO sessions(session_id,title,system_prompt_json,skill_catalog_json,lifecycle,body_generation,message_count,created_at_ms,updated_at_ms,role,assistant_id)
                VALUES('ctl','甲','[]','[]','active',1,0,1,1,'controller','a');",
        )
        .expect("assistant with owner chat");
    let a = AssistantId::new("a").unwrap();
    let contact = |id: &str| AssistantContactId::new(id).unwrap();
    let matter = |id: &str, requester: Option<&str>, place: &str, at: i64| StoredMatter {
        matter_id: id.into(),
        assistant_id: a.clone(),
        requester_contact_id: requester.map(contact),
        place_contact_id: contact(place),
        summary: id.into(),
        status: MatterStatus::Open,
        progress: String::new(),
        promises: String::new(),
        created_at_ms: at,
        updated_at_ms: at,
        revision: 1,
    };
    for created in [
        matter("zhang-private", Some("zhang"), "zhang", 1),
        matter("zhang-group", Some("zhang"), "group", 2),
        matter("li-group", Some("li"), "group", 3),
        matter("owner-group", None, "group", 4),
    ] {
        engine
            .save_matter(MatterChange::Create { matter: created })
            .expect("create matter");
    }
    let ids = |engine: &StorageEngine, filter: MatterFilter, after: Option<i64>| {
        engine
            .assistant_matters(MatterQuery {
                assistant_id: a.clone(),
                filter,
                updated_after_ms: after,
                limit: 10,
            })
            .expect("matters")
            .into_iter()
            .map(|m| m.matter_id)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        ids(&engine, MatterFilter::Requester(contact("zhang")), None),
        ["zhang-group", "zhang-private"]
    );
    assert_eq!(
        ids(&engine, MatterFilter::Place(contact("group")), None),
        ["owner-group", "li-group", "zhang-group"]
    );
    assert_eq!(ids(&engine, MatterFilter::All, Some(3)), ["owner-group"]);

    let update = |filter: MatterFilter, revision: u64| MatterChange::Update {
        assistant_id: a.clone(),
        matter_id: "li-group".into(),
        filter,
        expected_revision: revision,
        summary: "li-group".into(),
        status: MatterStatus::Done,
        progress: "办完了".into(),
        promises: String::new(),
        updated_at_ms: 9,
    };
    let hidden = engine
        .save_matter(update(MatterFilter::Requester(contact("zhang")), 1))
        .expect_err("Zhang cannot update Li's matter");
    assert_eq!(hidden.message(), assistant_runtime::MATTER_MISSING);
    let saved = engine
        .save_matter(update(MatterFilter::Place(contact("group")), 1))
        .expect("group updates its matter");
    assert_eq!((saved.revision, saved.status), (2, MatterStatus::Done));
    let stale = engine
        .save_matter(update(MatterFilter::Place(contact("group")), 1))
        .expect_err("stale revision");
    assert_eq!(stale.kind(), StoreErrorKind::Conflict);

    let states = engine.matter_digest_states().expect("digest states");
    assert_eq!(states.len(), 1);
    assert_eq!(states[0].controller_session_id.as_str(), "ctl");
    assert_eq!(
        (
            states[0].interval_minutes,
            states[0].watermark_ms,
            states[0].last_run_ms
        ),
        (60, 0, None)
    );
    let recorded = engine
        .commit_matter_digest(MatterDigestCommit {
            assistant_id: a.clone(),
            watermark_ms: 9,
            ran_at_ms: 10,
            input: None,
        })
        .expect("record digest");
    assert!(recorded.is_none());
    let states = engine.matter_digest_states().expect("digest states");
    assert_eq!(
        (states[0].watermark_ms, states[0].last_run_ms),
        (9, Some(10))
    );

    std::fs::create_dir_all(engine.session_directory(&session_id("ctl")).unwrap())
        .expect("owner chat directory");
    engine
        .mark_assistant_deleting(a.clone(), 11)
        .expect("mark deleting");
    assert!(engine.matter_digest_states().expect("states").is_empty());
    engine
        .finish_assistant_deletion(a.clone())
        .expect("delete assistant");
    let left: i64 = engine
        .connection
        .query_row("SELECT COUNT(*) FROM assistant_matters", [], |r| r.get(0))
        .unwrap();
    assert_eq!(left, 0);
}

/// 内置群：待转交由成员已读序号与 @ 推出（未 @ 的主人消息或 @ 了它的消息）；转交推进已读，
/// 失败记下失败序号、主人重试清除；重开后待转交仍在；移出成员不再待转交，删除助理移出群但保留发言，解散一并删除。
#[test]
fn group_messages_hand_off_per_member_and_survive_reopen() {
    use assistant_protocol::{
        AssistantGroupId, AssistantId, AssistantMessageId, AssistantOwnerStatus, IdempotencyKey,
        InputId,
    };
    use assistant_runtime::{
        ChatPartLayout, GroupChange, GroupHandoff, GroupLookup, GroupRead, GroupReceipt,
        NewGroupMessage,
    };
    let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.runtime-test");
    std::fs::create_dir_all(&base).unwrap();
    let root = tempfile::Builder::new()
        .prefix("v036-groups-")
        .tempdir_in(base)
        .unwrap();
    let mut engine = StorageEngine::open(root.path()).expect("open storage engine");
    engine
        .connection
        .execute_batch(
            "INSERT INTO assistants(assistant_id,name,specialist_agents_json,capabilities_json,created_at_ms,updated_at_ms)
                VALUES('a','甲','[]','{}',1,1),('b','乙','[]','{}',1,1);
             INSERT INTO sessions(session_id,title,system_prompt_json,skill_catalog_json,lifecycle,body_generation,message_count,created_at_ms,updated_at_ms,role,assistant_id)
                VALUES('ctl-a','甲','[]','[]','active',1,0,1,1,'controller','a');",
        )
        .expect("assistants");
    let a = AssistantId::new("a").unwrap();
    let b = AssistantId::new("b").unwrap();
    let g = AssistantGroupId::new("grp_1").unwrap();
    let key = |k: &str| IdempotencyKey::new(k).unwrap();
    let mid = |m: &str| AssistantMessageId::new(m).unwrap();
    let created = engine
        .save_assistant_group(GroupChange::Create {
            group_id: g.clone(),
            name: "项目".into(),
            members: vec![a.clone(), b.clone()],
            idempotency_key: key("create"),
            created_at_ms: 1,
        })
        .unwrap()
        .unwrap();
    assert_eq!(created.members.len(), 2);
    let again = engine
        .save_assistant_group(GroupChange::Create {
            group_id: AssistantGroupId::new("grp_2").unwrap(),
            name: "别的".into(),
            members: vec![a.clone(), b.clone()],
            idempotency_key: key("create"),
            created_at_ms: 2,
        })
        .unwrap()
        .unwrap();
    assert_eq!(
        again.group_id, g,
        "same request key returns the first group"
    );

    // 未随消息发出的群文件与私聊上传同规则过期。
    engine
        .connection
        .execute_batch(
            "INSERT INTO attachment_blobs(blob_hash,size_bytes,relative_path,media_type,created_at_ms)
                VALUES('h1',1,'blobs/h1',NULL,1);
             INSERT INTO assistant_group_files(file_id,group_id,original_name,blob_hash,created_at_ms)
                VALUES('gf_old','grp_1','a.txt','h1',1),('gf_new','grp_1','b.txt','h1',10);",
        )
        .unwrap();
    engine.expire_chat_files(5).unwrap();
    let files: Vec<String> = engine
        .connection
        .prepare("SELECT file_id FROM assistant_group_files")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(files, ["gf_new"], "only stale unbound group files expire");

    let owner = |id: &str, k: &str, mentions: Option<Vec<AssistantId>>| NewGroupMessage {
        group_id: g.clone(),
        message_id: mid(id),
        receipt: GroupReceipt::Owner(key(k)),
        parts: vec![ChatPartLayout::Text { text: id.into() }],
        files: vec![],
        mentions,
        reply_to: None,
        created_at_ms: 3,
    };
    let first = engine
        .append_group_message(owner("gim_1", "k1", None))
        .unwrap();
    assert_eq!(first.owner_status, None, "both handoffs pending");
    engine
        .append_group_message(owner("gim_2", "k2", Some(vec![b.clone()])))
        .unwrap();
    let pending = |engine: &StorageEngine, who: &AssistantId| {
        engine
            .pending_group_handoffs(who.clone())
            .unwrap()
            .into_iter()
            .map(|p| (p.message.message_id.to_string(), p.failed))
            .collect::<Vec<_>>()
    };
    assert_eq!(pending(&engine, &a), [("gim_1".to_owned(), false)]);
    assert_eq!(
        pending(&engine, &b),
        [("gim_1".to_owned(), false), ("gim_2".to_owned(), false)]
    );

    // 甲转交成功：推进已读；乙转交失败，重发同一条让它重新待转交。
    engine
        .record_group_handoff(GroupHandoff {
            assistant_id: a.clone(),
            message_id: mid("gim_1"),
            input_id: Some(InputId::new("in_1").unwrap()),
        })
        .unwrap();
    engine
        .record_group_handoff(GroupHandoff {
            assistant_id: b.clone(),
            message_id: mid("gim_1"),
            input_id: None,
        })
        .unwrap();
    let read = |engine: &StorageEngine, id: &str| {
        engine
            .group_messages(GroupRead::Message(mid(id)))
            .unwrap()
            .pop()
            .unwrap()
    };
    assert_eq!(
        read(&engine, "gim_1").owner_status,
        Some(AssistantOwnerStatus::Failed)
    );
    assert_eq!(
        engine
            .append_group_message(owner("gim_x", "k1", None))
            .unwrap()
            .message_id,
        mid("gim_1")
    );
    assert_eq!(pending(&engine, &b)[0], ("gim_1".to_owned(), false));

    // 甲发言：未 @ 时不交给任何人，不是成员时拒绝。
    let speak_at = |who: &AssistantId, id: &str, call: &str, mentions: Option<Vec<AssistantId>>| {
        NewGroupMessage {
            group_id: g.clone(),
            message_id: mid(id),
            receipt: GroupReceipt::Assistant {
                assistant_id: who.clone(),
                tool_call_id: call.into(),
            },
            parts: vec![ChatPartLayout::Text { text: id.into() }],
            files: vec![],
            mentions,
            reply_to: None,
            created_at_ms: 4,
        }
    };
    let speak = |who: &AssistantId, id: &str, call: &str| speak_at(who, id, call, None);
    engine
        .append_group_message(speak(&a, "gim_3", "call-1"))
        .unwrap();
    assert_eq!(
        engine
            .append_group_message(speak(&a, "gim_y", "call-1"))
            .unwrap()
            .message_id,
        mid("gim_3")
    );
    let unseen = engine
        .group_messages(GroupRead::Unseen {
            group_id: g.clone(),
            assistant_id: a.clone(),
            before: 100,
            limit: 20,
        })
        .unwrap()
        .into_iter()
        .map(|m| m.message_id.to_string())
        .collect::<Vec<_>>();
    assert_eq!(unseen, ["gim_2", "gim_3"], "after the handed-off message");

    // 重开后待转交仍在。
    drop(engine);
    let mut engine = StorageEngine::open(root.path()).expect("reopen storage engine");
    assert_eq!(pending(&engine, &b).len(), 2);

    // 甲 @ 乙：只交给乙，发言人自己不收。
    engine
        .append_group_message(speak_at(&a, "gim_m", "call-m", Some(vec![b.clone()])))
        .unwrap();
    assert_eq!(pending(&engine, &b).last().unwrap().0, "gim_m");
    assert!(pending(&engine, &a).is_empty());

    // 移出乙：删除其待转交；之后乙发言被拒绝。
    engine
        .save_assistant_group(GroupChange::Update {
            group_id: g.clone(),
            name: None,
            add: vec![],
            remove: vec![b.clone()],
            updated_at_ms: 5,
        })
        .unwrap();
    assert!(pending(&engine, &b).is_empty());
    let rejected = engine
        .append_group_message(speak(&b, "gim_4", "call-2"))
        .expect_err("not a member");
    assert_eq!(rejected.message(), assistant_runtime::GROUP_MEMBER_MISSING);

    // 删除甲：移出群，发言保留。
    std::fs::create_dir_all(engine.session_directory(&session_id("ctl-a")).unwrap())
        .expect("owner chat directory");
    engine.mark_assistant_deleting(a.clone(), 6).unwrap();
    engine.finish_assistant_deletion(a.clone()).unwrap();
    let group = engine
        .assistant_groups(GroupLookup::Id(g.clone()))
        .unwrap()
        .pop()
        .unwrap();
    assert!(group.members.is_empty());
    assert_eq!(group.last_message.unwrap().message_id, mid("gim_m"));

    // 解散：消息与成员一起删除。
    engine
        .save_assistant_group(GroupChange::Delete {
            group_id: g.clone(),
        })
        .unwrap();
    let left: i64 = engine
        .connection
        .query_row(
            "SELECT (SELECT COUNT(*) FROM assistant_group_messages)
                  + (SELECT COUNT(*) FROM assistant_group_members)
                  + (SELECT COUNT(*) FROM assistant_groups)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(left, 0);
}

/// v0.37.0：终端归属随重启保留；移出、撤销与删除助理都让终端回到未归属。
#[test]
fn device_assignment_survives_restart_and_clears_on_revoke_and_deletion() {
    let root = tempfile::tempdir().expect("tempdir");
    let device_id = DeviceId::new("device-owned").expect("device id");
    let owner = assistant_protocol::AssistantId::new("a-terminal").expect("assistant id");
    let mut engine = open_engine(&root);
    engine
        .connection
        .execute_batch(
            "INSERT INTO assistants(assistant_id,name,specialist_agents_json,capabilities_json,created_at_ms,updated_at_ms)
             VALUES('a-terminal','家务','[]','{}',1,1)",
        )
        .expect("insert assistant");
    engine
        .register_paired_device(NewPairedDevice {
            device_id: device_id.clone(),
            display_name: "客厅".to_owned(),
            public_key: DevicePublicKey::new([5; 32]),
            paired_at_ms: 2_000,
            assistant_id: Some(owner.clone()),
        })
        .expect("pair into assistant");
    drop(engine);
    let mut engine = open_engine(&root);
    let owned = |engine: &StorageEngine| {
        engine
            .load_devices()
            .expect("load devices")
            .into_iter()
            .find(|device| device.device_id == device_id)
            .expect("device")
            .assistant_id
    };
    assert_eq!(owned(&engine).as_ref(), Some(&owner));
    let removed = engine
        .assign_device(assistant_runtime::DeviceAssignment {
            device_id: device_id.clone(),
            assistant_id: None,
            changed_at_ms: 3_000,
        })
        .expect("remove");
    assert_eq!((removed.assistant_id, removed.updated_at_ms), (None, 3_000));
    engine
        .assign_device(assistant_runtime::DeviceAssignment {
            device_id: device_id.clone(),
            assistant_id: Some(owner.clone()),
            changed_at_ms: 4_000,
        })
        .expect("join again");
    engine
        .connection
        .execute(
            "UPDATE assistants SET deleting_at_ms=5 WHERE assistant_id='a-terminal'",
            [],
        )
        .expect("mark deleting");
    engine
        .finish_assistant_deletion(owner.clone())
        .expect("delete assistant");
    assert_eq!(
        owned(&engine),
        None,
        "deleting the assistant unassigns its terminal"
    );
    engine
        .connection
        .execute_batch(
            "INSERT INTO assistants(assistant_id,name,specialist_agents_json,capabilities_json,created_at_ms,updated_at_ms)
             VALUES('a-terminal','家务','[]','{}',1,1)",
        )
        .expect("insert assistant again");
    engine
        .assign_device(assistant_runtime::DeviceAssignment {
            device_id: device_id.clone(),
            assistant_id: Some(owner),
            changed_at_ms: 6_000,
        })
        .expect("join after recreate");
    engine
        .revoke_device(DeviceRevocation {
            device_id: device_id.clone(),
            revoked_at_ms: 7_000,
        })
        .expect("revoke");
    assert_eq!(owned(&engine), None, "revoking unassigns the terminal");
    assert_eq!(
        engine
            .assign_device(assistant_runtime::DeviceAssignment {
                device_id,
                assistant_id: None,
                changed_at_ms: 8_000,
            })
            .expect_err("revoked terminal cannot be assigned")
            .kind(),
        StoreErrorKind::Conflict
    );
}
