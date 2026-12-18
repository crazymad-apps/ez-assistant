use super::*;
use crate::{SessionRole, storage::VolatileRuntimeStore};
use agent_tools::{
    AbsolutePath, FileAuthorizationFacts, FileOperation, Tool, ToolContext, ToolError,
    ToolExecuteFuture, ToolResolution,
};
use agent_types::UserMessage;
use assistant_protocol::{
    AssistantCapabilities, AssistantChannelPlatform, AssistantChannelReception, AssistantContactId,
    AssistantReceptionMode, CreateAssistantRequest, CreatePermissionGrantRequest, IdempotencyKey,
    InputId, ListPermissionGrantsRequest, PermissionFileMatcher, PermissionFileOperationDefinition,
    PermissionPathMatch, PermissionRuleMatcher, PermissionScope, RunStatus, SecretValue,
    SessionRoleSnapshot, UpdateAssistantRequest,
};

type SeenModelRequests = Arc<Mutex<Vec<(Vec<String>, String)>>>;
type DynamicResponder =
    Arc<dyn Fn(usize, &[String], &str) -> Vec<agent_model::ModelEvent> + Send + Sync + 'static>;

struct DynamicModel {
    capabilities: ModelCapabilities,
    seen: SeenModelRequests,
    responder: DynamicResponder,
}

impl ModelService for DynamicModel {
    fn capabilities(&self) -> &ModelCapabilities {
        &self.capabilities
    }

    fn context_window_tokens(&self) -> u64 {
        8_192
    }

    fn stream(&self, request: ModelRequest, _context: ModelCallContext) -> ModelStreamFuture<'_> {
        let tools: Vec<String> = {
            let mut names: Vec<_> = request
                .tools
                .iter()
                .map(|t| t.name.as_str().to_owned())
                .collect();
            names.sort();
            names
        };
        let last_text = request
            .conversation
            .messages
            .last()
            .map(|msg| format!("{msg:?}"))
            .unwrap_or_default();
        let index = {
            let mut seen = self.seen.lock().expect("seen lock");
            let idx = seen.len();
            seen.push((tools.clone(), last_text.clone()));
            idx
        };
        let events = (self.responder)(index, &tools, &last_text);
        Box::pin(async move { Ok(Box::pin(futures_util::stream::iter(events)) as _) })
    }
}

fn tool_call_events(id: &str, name: &str, args: serde_json::Value) -> Vec<agent_model::ModelEvent> {
    message_events(&AssistantMessage {
        purpose: agent_types::AssistantMessagePurpose::ModelResponse,
        id: MessageId::new(format!("msg-{id}")).expect("msg id"),
        model: ModelIdentity::new(
            ProviderId::new("fixture").expect("provider id"),
            "fixture-model",
        ),
        parts: vec![AssistantPart::ToolCall(ToolCall {
            id: ToolCallId::new(format!("call-{id}")).expect("call id"),
            name: ToolName::new(name).expect("tool name"),
            arguments: args,
        })],
        finish_reason: FinishReason::ToolCalls,
        usage: None,
    })
}

fn no_reply_events(id: &str) -> Vec<agent_model::ModelEvent> {
    message_events(&assistant_text(&format!("msg-{id}"), "NO_REPLY"))
}

fn rich_base_tools() -> ToolSetSnapshot {
    let mut registry = ToolRegistry::new();
    for name in [
        "read_file",
        "list_directory",
        "find_files",
        "search_content",
        "write_file",
        "edit_file",
        "delete_file",
        "shell",
        "list_pinned_memories",
        "pin_memory",
        "update_pinned_memory",
        "unpin_memory",
        "recall_memory",
        "submit_feedback",
        "future_unlisted_tool",
    ] {
        registry
            .register(ScriptedTool::succeed(
                name,
                json!({"ok": true}),
                OrderLog::new(),
            ))
            .expect(name);
    }
    registry.snapshot()
}

struct MemoryMcpSource(Mutex<(String, String)>);

impl MemoryMcpSource {
    fn empty() -> Self {
        Self(Mutex::new((
            "r1".into(),
            json!({"mcpServers": {}}).to_string(),
        )))
    }
}

impl crate::McpConfigSource for MemoryMcpSource {
    fn load(&self) -> ConfigSourceFuture<'_> {
        Box::pin(async {
            let state = self.0.lock().unwrap();
            ConfigSourceLoad::Document(ConfigDocument::new(state.1.clone(), state.0.clone()))
        })
    }

    fn replace(&self, expected: Option<String>, contents: String) -> ConfigSourceReplaceFuture<'_> {
        Box::pin(async move {
            let mut state = self.0.lock().unwrap();
            if expected.as_ref() != Some(&state.0) {
                return ConfigSourceReplace::Conflict(ConfigSourceLoad::Document(
                    ConfigDocument::new(state.1.clone(), state.0.clone()),
                ));
            }
            state.0.push('n');
            state.1 = contents.clone();
            ConfigSourceReplace::Applied(ConfigDocument::new(contents, state.0.clone()))
        })
    }
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct GrantReadInput {
    path: String,
}

struct GrantReadTool;

impl Tool for GrantReadTool {
    type Input = GrantReadInput;
    type ResolvedInput = AbsolutePath;
    type Output = serde_json::Value;

    fn name(&self) -> ToolName {
        ToolName::new("read_file").expect("tool name")
    }

    fn description(&self) -> String {
        "Read file in pre-authorization test".into()
    }

    fn resolve(
        &self,
        input: Self::Input,
    ) -> Result<ToolResolution<Self::ResolvedInput>, ToolError> {
        let path = AbsolutePath::new(std::path::PathBuf::from(&input.path))
            .map_err(|error| ToolError::invalid_input(error.to_string()))?;
        Ok(ToolResolution::with_facts(
            path.clone(),
            FileAuthorizationFacts {
                operation: FileOperation::Read,
                path: path.clone(),
            },
            json!({ "path": path }),
        ))
    }

    fn execute<'a>(
        &'a self,
        _input: Self::ResolvedInput,
        _context: ToolContext,
    ) -> ToolExecuteFuture<'a, Self::Output> {
        Box::pin(std::future::ready(Ok(json!({ "content": "secret" }))))
    }
}

fn build_runtime(
    model: Arc<dyn ModelService>,
    tools: ToolSetSnapshot,
    with_mcp_management: bool,
) -> Arc<AssistantRuntime> {
    let mut runtime = AssistantRuntime::new(
        RuntimeConfig::new(NonZeroUsize::new(64).expect("non-zero")),
        Arc::new(MissingConfigSource),
        Arc::new(StaticModelFactory::new(model)),
        Arc::new(StaticSystemPromptFactory),
        Arc::new(StaticRunToolFactory { tools }),
        Arc::new(TestChildWorkspaceFactory::default()),
    );
    if with_mcp_management {
        runtime = runtime.with_mcp_services(
            Arc::new(MemoryMcpSource::empty()),
            Arc::new(crate::mcp::UnavailableMcpConnectionFactory),
            Arc::new(crate::mcp::UnavailableMcpImageMaterializer),
        );
    }
    let runtime = Arc::new(runtime);
    runtime
        .config_registry
        .replace_document_for_test(TEST_CONFIG);
    model_fixture::seed_immediate(&runtime);
    runtime
}

async fn wait_for<F, T>(what: &str, mut probe: F) -> T
where
    F: FnMut() -> Option<T>,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(value) = probe() {
            return value;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn test_user_message(id: &str, text: &str) -> UserMessage {
    UserMessage {
        id: MessageId::new(id).expect("msg id"),
        origin: agent_types::UserMessageOrigin::User,
        transcript_visibility: agent_types::TranscriptVisibility::Visible,
        parts: vec![UserPart::Text(TextPart {
            id: PartId::new(format!("{id}-p")).expect("part id"),
            text: text.to_owned(),
        })],
    }
}

struct NoopScheduleExecutor;

impl crate::ScheduleScriptExecutor for NoopScheduleExecutor {
    fn execute<'a>(
        &'a self,
        _: &'a assistant_protocol::ScheduleId,
        _: &'a assistant_protocol::ScheduleExecutionId,
        _: Option<&'a crate::StoredWorkspace>,
        _: String,
        _: tokio_util::sync::CancellationToken,
    ) -> crate::ScheduleScriptFuture<'a> {
        panic!("test schedule script should never run")
    }
}

#[test]
fn capability_intersection_tightens_flags_and_intersects_all_three_allowlists() {
    let assistant = AssistantCapabilities {
        deny_shell: false,
        deny_file_access: true,
        mcp_allowlist: vec!["a".into(), "b".into()],
        skill_allowlist: vec!["s1".into(), "s2".into()],
        plugin_allowlist: vec!["p1".into(), "p2".into()],
    };
    let reception = AssistantCapabilities {
        deny_shell: true,
        deny_file_access: false,
        mcp_allowlist: vec!["b".into(), "c".into()],
        skill_allowlist: vec!["s2".into(), "s3".into()],
        plugin_allowlist: vec!["p2".into(), "p3".into()],
    };
    let effective =
        super::super::assistant_capability::intersect_capabilities(&assistant, &reception);
    assert!(effective.deny_shell);
    assert!(effective.deny_file_access);
    assert_eq!(effective.mcp_allowlist, vec!["b".to_owned()]);
    assert_eq!(effective.skill_allowlist, vec!["s2".to_owned()]);
    assert_eq!(effective.plugin_allowlist, vec!["p2".to_owned()]);
}

#[tokio::test]
async fn reception_modes_enforce_tool_whitelists_intersection_and_mcp_management_absence() {
    let seen: SeenModelRequests = Arc::new(Mutex::new(Vec::new()));
    let model = Arc::new(DynamicModel {
        capabilities: model_capabilities(true),
        seen: seen.clone(),
        responder: Arc::new(|idx, _tools, last| {
            if last.contains("publish_message") && last.contains("Tool") {
                return no_reply_events(&format!("done-{idx}"));
            }
            tool_call_events(
                &format!("pub-{idx}"),
                "publish_message",
                json!({"parts": [{"type": "text", "text": format!("reply-{idx}")}]}),
            )
        }),
    });
    let runtime = build_runtime(model, rich_base_tools(), true);
    runtime.start_assistant_chat().await.expect("start chat");
    runtime
        .start_schedules(Arc::new(NoopScheduleExecutor))
        .await
        .expect("start schedules");

    let assistant = runtime
        .create_assistant(CreateAssistantRequest {
            work_model_selection: None,
            reasoning_effort: None,
            work_reasoning_effort: None,
            work_instructions: String::new(),
            digest_interval_minutes: None,
            name: "客服".into(),
            model_selection: None,
            specialist_agents: vec![],
            capabilities: AssistantCapabilities {
                deny_shell: false,
                deny_file_access: false,
                mcp_allowlist: vec!["alpha".into()],
                skill_allowlist: vec![],
                plugin_allowlist: vec![],
            },
            idempotency_key: IdempotencyKey::new("asst-self-service").unwrap(),
        })
        .await
        .expect("create assistant");
    let channel = runtime
        .add_assistant_channel(
            assistant.assistant_id.clone(),
            AssistantChannelPlatform::DingTalk,
            "ding-ss".into(),
            SecretValue::new("secret".into()),
        )
        .await
        .expect("add channel");
    runtime
        .bind_channel_owner(channel.channel_id.clone(), "owner-1".into(), "主人".into())
        .await
        .expect("bind owner");

    let send_contact = |msg_id: &str, text: &str| {
        let rt = runtime.clone();
        let cid = channel.channel_id.clone();
        let msg_id = msg_id.to_owned();
        let text = text.to_owned();
        async move {
            rt.accept_channel_message(crate::ChannelInbound {
                channel_id: cid,
                remote_message_id: msg_id,
                sender_account: "zhang-1".into(),
                sender_name: "张三".into(),
                group_account: None,
                parts: vec![assistant_protocol::AssistantChatInputPart::Text { text }],
                quote: None,
            })
            .await
            .expect("accept contact message")
        }
    };

    // 1. 自行办理（禁止 Shell、允许文件）：验证白名单工具、交集裁剪、管理/全局记忆/未列出工具全部缺席。
    runtime
        .update_channel_reception(
            channel.channel_id.clone(),
            AssistantChannelReception {
                enabled: true,
                mode: AssistantReceptionMode::SelfService,
                confirm_delegation: true,
                confirm_delivery: true,
                permissions: AssistantCapabilities {
                    deny_shell: true,
                    deny_file_access: false,
                    mcp_allowlist: vec!["alpha".into()],
                    skill_allowlist: vec![],
                    plugin_allowlist: vec![],
                },
            },
        )
        .await
        .expect("set self_service");
    send_contact("m-1", "第一问").await;
    let first_tools = wait_for("self_service run 1", || {
        seen.lock()
            .expect("seen")
            .iter()
            .find(|(_, text)| text.contains("第一问"))
            .map(|(tools, _)| tools.clone())
    })
    .await;
    for expected in [
        "publish_message",
        "read_file",
        "write_file",
        "list_directory",
        "create_work_session",
        "list_work_sessions",
        "send_to_work_session",
        "archive_work_session",
        "answer_work_session_question",
        // v0.37.2 F01：分身记忆与助理记忆变更申请。
        "list_pinned_memories",
        "pin_memory",
        "update_pinned_memory",
        "unpin_memory",
        "request_assistant_memory_change",
    ] {
        assert!(
            first_tools.iter().any(|t| t == expected),
            "expected {expected} in self_service tools: {first_tools:?}"
        );
    }
    // 分身随时会被新消息打断，不在本轮内委派子任务（v0.37.1 F02）。
    assert!(!first_tools.iter().any(|t| t == "delegate_task"));
    for forbidden in [
        "shell",
        "delegate_to_owner_assistant",
        "deliver_to_contact",
        "list_assistant_contacts",
        "list_assistants",
        "send_to_assistant",
        "manage_schedules",
        "get_mcp_configuration",
        "configure_mcp",
        "refresh_mcp",
        "ask_user",
        "speak",
        "recall_memory",
        "submit_feedback",
        "future_unlisted_tool",
    ] {
        assert!(
            !first_tools.iter().any(|t| t == forbidden),
            "forbidden tool {forbidden} leaked into self_service: {first_tools:?}"
        );
    }

    // 2. 助理收紧 deny_file_access=true（接待仍为 false）→ 下一轮立刻生效，文件写工具消失。
    runtime
        .update_assistant(UpdateAssistantRequest {
            work_model_selection: None,
            reasoning_effort: None,
            work_reasoning_effort: None,
            work_instructions: None,
            digest_interval_minutes: None,
            assistant_id: assistant.assistant_id.clone(),
            name: None,
            model_selection: None,
            specialist_agents: None,
            capabilities: Some(AssistantCapabilities {
                deny_shell: false,
                deny_file_access: true,
                mcp_allowlist: vec![],
                skill_allowlist: vec![],
                plugin_allowlist: vec![],
            }),
            clear_avatar: false,
            notifications_muted: None,
            default_channel: None,
        })
        .await
        .expect("tighten assistant");
    send_contact("m-2", "第二问").await;
    let tightened_tools = wait_for("tightened run 2", || {
        seen.lock()
            .expect("seen")
            .iter()
            .find(|(_, text)| text.contains("第二问"))
            .map(|(tools, _)| tools.clone())
    })
    .await;
    assert!(!tightened_tools.iter().any(|t| t == "write_file"));
    assert!(!tightened_tools.iter().any(|t| t == "list_directory"));
    assert!(tightened_tools.iter().any(|t| t == "read_file"));

    // 3. 切换为转交主控 → 只剩 RECEPTION_DELEGATE_TOOLS。
    runtime
        .update_channel_reception(
            channel.channel_id.clone(),
            AssistantChannelReception {
                enabled: true,
                mode: AssistantReceptionMode::Delegate,
                confirm_delegation: true,
                confirm_delivery: true,
                permissions: AssistantCapabilities::default(),
            },
        )
        .await
        .expect("switch to delegate");
    send_contact("m-3", "第三问").await;
    let delegate_tools = wait_for("delegate run 3", || {
        seen.lock()
            .expect("seen")
            .iter()
            .find(|(_, text)| text.contains("第三问"))
            .map(|(tools, _)| tools.clone())
    })
    .await;
    assert_eq!(
        delegate_tools,
        vec![
            "answer_work_session_question".to_owned(),
            "archive_work_session".to_owned(),
            "continue_in_chat".to_owned(),
            "create_work_session".to_owned(),
            "delegate_to_owner_assistant".to_owned(),
            "list_matters".to_owned(),
            "list_pinned_memories".to_owned(),
            "list_work_sessions".to_owned(),
            "manage_contact_schedules".to_owned(),
            "manage_subscriptions".to_owned(),
            "pin_memory".to_owned(),
            "publish_message".to_owned(),
            "read_file".to_owned(),
            "record_matter".to_owned(),
            "request_assistant_memory_change".to_owned(),
            "send_to_work_session".to_owned(),
            "unpin_memory".to_owned(),
            "update_pinned_memory".to_owned(),
        ]
    );

    // 4. 切换为仅答复 → 只剩 RECEPTION_REPLY_TOOLS。
    runtime
        .update_channel_reception(
            channel.channel_id.clone(),
            AssistantChannelReception {
                enabled: true,
                mode: AssistantReceptionMode::ReplyOnly,
                confirm_delegation: true,
                confirm_delivery: true,
                permissions: AssistantCapabilities::default(),
            },
        )
        .await
        .expect("switch to reply_only");
    send_contact("m-4", "第四问").await;
    let reply_tools = wait_for("reply_only run 4", || {
        seen.lock()
            .expect("seen")
            .iter()
            .find(|(_, text)| text.contains("第四问"))
            .map(|(tools, _)| tools.clone())
    })
    .await;
    assert_eq!(
        reply_tools,
        vec![
            "continue_in_chat".to_owned(),
            "list_matters".to_owned(),
            "publish_message".to_owned(),
            "read_file".to_owned(),
            "record_matter".to_owned(),
        ]
    );
}

#[tokio::test]
async fn controller_permission_grants_are_never_consumed_by_reception_sessions() {
    let seen: SeenModelRequests = Arc::new(Mutex::new(Vec::new()));
    let target_file = test_absolute_path("/owner-secret-dir/secret.txt");
    let target_arg = target_file.clone();
    let model = Arc::new(DynamicModel {
        capabilities: model_capabilities(true),
        seen: seen.clone(),
        responder: Arc::new(move |idx, _tools, last| {
            if last.contains("Tool") {
                return no_reply_events(&format!("after-tool-{idx}"));
            }
            tool_call_events(
                &format!("read-{idx}"),
                "read_file",
                json!({"path": target_arg}),
            )
        }),
    });
    let mut registry = ToolRegistry::new();
    registry.register(GrantReadTool).expect("read_file");
    let permission_store = Arc::new(permission::MutablePermissionStore::writable());
    let ask_doc = crate::PermissionDocument {
        schema_version: 2,
        rules: vec![crate::PermissionRule {
            id: "ask-owner-secret".to_owned(),
            effect: crate::PermissionEffect::Ask,
            variants: vec![AgentVariant::Build],
            matcher: crate::PermissionMatcher::File(crate::FilePermissionMatcher {
                operation: crate::PermissionFileOperation::Read,
                path: test_absolute_path("/owner-secret-dir"),
                path_match: crate::PathMatch::Recursive,
                excluded_paths: vec![],
            }),
        }],
    };
    permission_store.put(
        crate::PermissionFileScope::Global,
        serde_json::to_vec(&ask_doc).expect("serialize permission doc"),
    );
    let runtime = Arc::new(
        permission::runtime_with_permission_components(
            permission_store,
            model,
            registry.snapshot(),
        )
        .await,
    );
    runtime.start_assistant_chat().await.expect("start chat");

    let assistant = runtime
        .create_assistant(CreateAssistantRequest {
            work_model_selection: None,
            reasoning_effort: None,
            work_reasoning_effort: None,
            work_instructions: String::new(),
            digest_interval_minutes: None,
            name: "有授权".into(),
            model_selection: None,
            specialist_agents: vec![],
            capabilities: AssistantCapabilities {
                deny_shell: false,
                deny_file_access: false,
                ..Default::default()
            },
            idempotency_key: IdempotencyKey::new("asst-grant").unwrap(),
        })
        .await
        .expect("create assistant");
    let channel = runtime
        .add_assistant_channel(
            assistant.assistant_id.clone(),
            AssistantChannelPlatform::DingTalk,
            "ding-grant".into(),
            SecretValue::new("secret".into()),
        )
        .await
        .expect("add channel");
    runtime
        .bind_channel_owner(channel.channel_id.clone(), "owner-1".into(), "主人".into())
        .await
        .expect("bind owner");
    runtime
        .update_channel_reception(
            channel.channel_id.clone(),
            AssistantChannelReception {
                enabled: true,
                mode: AssistantReceptionMode::SelfService,
                confirm_delegation: true,
                confirm_delivery: true,
                permissions: AssistantCapabilities {
                    deny_shell: true,
                    deny_file_access: false,
                    ..Default::default()
                },
            },
        )
        .await
        .expect("set self_service");

    // 登记一条主控一次性预授权；接待会话绝不能消费它。
    let grant = runtime
        .create_permission_grant(CreatePermissionGrantRequest {
            scope: PermissionScope::Controller,
            variants: vec![AgentVariant::Build],
            matcher: PermissionRuleMatcher::File(PermissionFileMatcher {
                operation: PermissionFileOperationDefinition::Read,
                path: test_absolute_path("/owner-secret-dir"),
                path_match: PermissionPathMatch::Recursive,
            }),
            max_uses: 1,
            ttl_seconds: Some(3_600),
            note: "owner controller only".to_owned(),
        })
        .await
        .expect("create controller grant")
        .grant;

    runtime
        .accept_channel_message(crate::ChannelInbound {
            channel_id: channel.channel_id.clone(),
            remote_message_id: "grant-msg-1".into(),
            sender_account: "zhang-1".into(),
            sender_name: "张三".into(),
            group_account: None,
            parts: vec![assistant_protocol::AssistantChatInputPart::Text {
                text: "请读取主人目录".into(),
            }],
            quote: None,
        })
        .await
        .expect("accept contact message");

    let tool_reply = wait_for("denied tool result", || {
        seen.lock()
            .expect("seen")
            .iter()
            .find(|(_, text)| text.contains("Tool"))
            .map(|(_, text)| text.clone())
    })
    .await;
    assert!(
        tool_reply.contains("Error")
            || tool_reply.contains("denied")
            || tool_reply.contains("Denied")
            || tool_reply.contains("not"),
        "reception read_file outside private dir must be denied: {tool_reply}"
    );

    let remaining = runtime
        .list_permission_grants(ListPermissionGrantsRequest {
            include_exhausted: false,
        })
        .await
        .expect("list grants")
        .grants;
    assert!(
        remaining
            .iter()
            .any(|g| g.grant_id == grant.grant_id && g.remaining_uses == 1),
        "controller pre-authorization grant must remain unconsumed: {remaining:?}"
    );

    // 对照：主人的主控（contact_id 为空）命中同一条 Ask 规则时可以消费该主控预授权。
    let before_owner = seen.lock().expect("seen").len();
    runtime
        .send_assistant_message(assistant_protocol::SendAssistantMessageRequest {
            assistant_id: assistant.assistant_id.clone(),
            idempotency_key: IdempotencyKey::new("owner-grant-check").unwrap(),
            parts: vec![assistant_protocol::AssistantChatInputPart::Text {
                text: "主人请求读取目录".into(),
            }],
            reply_to_message_id: None,
        })
        .await
        .expect("send owner chat");
    let owner_tool_reply = wait_for("owner tool result", || {
        seen.lock().expect("seen")[before_owner..]
            .iter()
            .find(|(_, text)| text.contains("Tool"))
            .map(|(_, text)| text.clone())
    })
    .await;
    assert!(
        owner_tool_reply.contains("Success") && owner_tool_reply.contains("secret"),
        "owner controller should consume the controller grant: {owner_tool_reply}"
    );
    assert!(
        !runtime
            .list_permission_grants(ListPermissionGrantsRequest {
                include_exhausted: false,
            })
            .await
            .expect("list grants after owner")
            .grants
            .iter()
            .any(|g| g.grant_id == grant.grant_id),
        "owner controller must have consumed the one-shot grant"
    );
}

#[tokio::test]
async fn volatile_store_isolates_contact_work_sessions_and_enforces_independent_quotas() {
    let store = Arc::new(VolatileRuntimeStore::default());
    let assistant_id = assistant_protocol::AssistantId::new("asst-vol").unwrap();
    let owner_ctrl = SessionId::new("asst_owner_ctrl").unwrap();
    let contact_a = AssistantContactId::new("contact-a").unwrap();
    let contact_b = AssistantContactId::new("contact-b").unwrap();
    let ctrl_a = SessionId::new("reception_a").unwrap();
    let ctrl_b = SessionId::new("reception_b").unwrap();

    let make_session = |session_id: SessionId,
                        assistant: Option<crate::NewAssistant>,
                        work_owner: Option<assistant_protocol::AssistantId>,
                        contact_id: Option<AssistantContactId>,
                        role: SessionRole| crate::NewStoredSession {
        assistant,
        work_owner,
        contact_id,
        custom_agent: None,
        agent_shell_kind: None,
        agent_shell_environment: None,
        session_id,
        title: "session".into(),
        title_origin: assistant_protocol::SessionTitleOrigin::User,
        model_selection: None,
        reasoning_effort: None,
        system_prompt: SystemPromptSnapshot::new(vec!["prompt".into()]),
        environment: SessionExecutionEnvironment {
            workspace_id: None,
            working_directory: "/tmp/work".into(),
            additional_workspace_directories: vec![],
            session_private_directory: "/tmp/priv".into(),
            session_attachment_directory: "/tmp/att".into(),
            session_tool_image_directory: "/tmp/img".into(),
            workspace_private_directory: None,
        },
        current_variant: AgentVariant::Build,
        approval_mode: ApprovalMode::Auto,
        role,
        materialization_key: None,
        automatic_title_pending: false,
        created_at_ms: 1_000,
    };

    // 创建助理主控与两位联系人的接待会话。
    store
        .create_session(make_session(
            owner_ctrl.clone(),
            Some(crate::NewAssistant {
                snapshot: assistant_protocol::AssistantSnapshot {
                    work_model_selection: None,
                    reasoning_effort: None,
                    work_reasoning_effort: None,
                    work_instructions: String::new(),
                    digest_interval_minutes: 60,
                    default_channel: Default::default(),
                    assistant_id: assistant_id.clone(),
                    name: "测试".into(),
                    avatar_hash: None,
                    notifications_muted: false,
                    model_selection: None,
                    specialist_agents: vec![],
                    capabilities: AssistantCapabilities::default(),
                    created_at_ms: 1_000,
                    updated_at_ms: 1_000,
                },
                idempotency_key: IdempotencyKey::new("vol-asst").unwrap(),
            }),
            None,
            None,
            SessionRole::Controller,
        ))
        .await
        .expect("create owner controller");
    for (sid, cid) in [
        (ctrl_a.clone(), contact_a.clone()),
        (ctrl_b.clone(), contact_b.clone()),
    ] {
        store
            .create_session(make_session(
                sid,
                None,
                Some(assistant_id.clone()),
                Some(cid),
                SessionRole::Controller,
            ))
            .await
            .expect("create reception controller");
    }

    // 联系人 A 建满 100 个活动工作会话；第 101 个被配额拦截，但主人与联系人 B 仍可正常创建。
    for index in 0..crate::MAX_ASSISTANT_WORK_SESSIONS {
        let wid = SessionId::new(format!("work_a_{index}")).unwrap();
        store
            .create_session(make_session(
                wid,
                None,
                Some(assistant_id.clone()),
                Some(contact_a.clone()),
                SessionRole::Standard,
            ))
            .await
            .expect("contact A work session within quota");
    }
    let overflow = store
        .create_session(make_session(
            SessionId::new("work_a_overflow").unwrap(),
            None,
            Some(assistant_id.clone()),
            Some(contact_a.clone()),
            SessionRole::Standard,
        ))
        .await;
    assert!(
        overflow.is_err(),
        "contact A must hit 100 work session quota"
    );

    let work_owner_id = SessionId::new("work_owner_0").unwrap();
    store
        .create_session(make_session(
            work_owner_id.clone(),
            None,
            Some(assistant_id.clone()),
            None,
            SessionRole::Standard,
        ))
        .await
        .expect("owner quota is independent of contact A");
    let work_b_id = SessionId::new("work_b_0").unwrap();
    store
        .create_session(make_session(
            work_b_id.clone(),
            None,
            Some(assistant_id.clone()),
            Some(contact_b.clone()),
            SessionRole::Standard,
        ))
        .await
        .expect("contact B quota is independent of contact A");

    // 按 (assistant_id, contact_id) 查询工作会话，互不可见。
    let query_for = |cid: Option<AssistantContactId>| crate::SessionSummaryQuery {
        assistant_id: Some(assistant_id.clone()),
        contact_id: cid,
        role: Some(SessionRoleSnapshot::Standard),
        filter: assistant_protocol::SessionListFilter::Active,
        limit: 200,
        ..Default::default()
    };
    assert_eq!(
        store
            .query_session_summaries(query_for(None))
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        store
            .query_session_summaries(query_for(Some(contact_a.clone())))
            .await
            .unwrap()
            .len(),
        crate::MAX_ASSISTANT_WORK_SESSIONS
    );
    assert_eq!(
        store
            .query_session_summaries(query_for(Some(contact_b.clone())))
            .await
            .unwrap()
            .len(),
        1
    );

    // 跨联系人／跨主控归档工作会话必须拒绝。
    let work_a_0 = SessionId::new("work_a_0").unwrap();
    assert!(
        store
            .set_session_archive(crate::ArchiveChange {
                work_owner: Some(assistant_id.clone()),
                contact_id: None,
                session_id: work_a_0.clone(),
                archived: true,
                changed_at_ms: 2_000,
            })
            .await
            .is_err(),
        "owner must not archive contact A work session"
    );
    assert!(
        store
            .set_session_archive(crate::ArchiveChange {
                work_owner: Some(assistant_id.clone()),
                contact_id: Some(contact_b.clone()),
                session_id: work_a_0.clone(),
                archived: true,
                changed_at_ms: 2_000,
            })
            .await
            .is_err(),
        "contact B must not archive contact A work session"
    );
    store
        .set_session_archive(crate::ArchiveChange {
            work_owner: Some(assistant_id.clone()),
            contact_id: Some(contact_a.clone()),
            session_id: work_a_0.clone(),
            archived: true,
            changed_at_ms: 2_000,
        })
        .await
        .expect("contact A can archive its own work session");

    // 跨联系人 ControllerDelivery 必须拒绝（先给 owner_ctrl 建立一个 Running Run 模拟投递源）。
    let owner_input = InputId::new("in-owner-1").unwrap();
    let owner_run = RunId::new("run-owner-1").unwrap();
    let owner_msg = test_user_message("m-owner-1", "hi");
    store
        .accept_input(crate::NewStoredInput {
            input_id: owner_input.clone(),
            session_id: owner_ctrl.clone(),
            idempotency_key: None,
            agent_variant: AgentVariant::Build,
            origin: crate::InputOrigin::User,
            goal_binding: None,
            cross_session: None,
            channel_source: Some(crate::InputChannelSource::Desktop(
                crate::DesktopInputSource {
                    modality: crate::InputModality::Text,
                    requested_output: crate::OutputPreference::Text,
                },
            )),
            skill_activation: None,
            mcp_selection: None,
            message: owner_msg.clone(),
            feedback_answer: None,
            agent_shell_target: None,
            new_goal: None,
            resumed_goal: None,
            generated_title: None,
            accepted_at_ms: 2_001,
        })
        .await
        .expect("accept owner input");
    store
        .claim_input(
            crate::StoredRun {
                run_id: owner_run.clone(),
                session_id: owner_ctrl.clone(),
                input_id: owner_input.clone(),
                attempt: 1,
                agent_variant: AgentVariant::Build,
                approval_mode: ApprovalMode::Auto,
                reasoning_effort: None,
                shell: None,
                status: RunStatus::Accepted,
                cancel_requested: false,
                error: None,
                message_ids: vec![],
                message_steps: std::collections::HashMap::new(),
                created_at_ms: 2_001,
                started_at_ms: None,
                finished_at_ms: None,
            },
            None,
        )
        .await
        .expect("claim owner run");
    store
        .commit_user_message(crate::UserMessageCommit {
            context_management_mode: agent_model::ContextManagementMode::default(),
            shell: None,
            operation_id: "op-owner-start".into(),
            session_id: owner_ctrl.clone(),
            run_id: owner_run.clone(),
            input_id: owner_input.clone(),
            message: Some(owner_msg),
            reasoning_effort: None,
            created_at_ms: 2_002,
        })
        .await
        .expect("mark owner running");

    let cross_delivery = store
        .accept_input(crate::NewStoredInput {
            input_id: InputId::new("in-cross-1").unwrap(),
            session_id: work_b_id.clone(),
            idempotency_key: Some(IdempotencyKey::new("cross-deliv").unwrap()),
            agent_variant: AgentVariant::Build,
            origin: crate::InputOrigin::Runtime,
            goal_binding: None,
            cross_session: Some(crate::CrossSessionInputEnvelope {
                binding: crate::CrossSessionInputBinding::ControllerDelivery {
                    controller_session_id: owner_ctrl.clone(),
                    controller_run_id: owner_run.clone(),
                    controller_tool_call_id: assistant_protocol::ToolCallId::new("tc-1").unwrap(),
                },
                chain_id: None,
                reply_route: Default::default(),
            }),
            channel_source: None,
            skill_activation: None,
            mcp_selection: None,
            message: test_user_message("m-cross-1", "hijack"),
            feedback_answer: None,
            agent_shell_target: None,
            new_goal: None,
            resumed_goal: None,
            generated_title: None,
            accepted_at_ms: 2_003,
        })
        .await;
    assert!(
        cross_delivery.is_err(),
        "owner controller must not deliver to contact B work session"
    );
}

/// v0.37.2 F01：委托办理的分身经工具登记助理记忆变更申请，重复提交不重复登记。
#[tokio::test]
async fn delegate_reception_submits_assistant_memory_requests() {
    let seen: SeenModelRequests = Arc::new(Mutex::new(Vec::new()));
    let model = Arc::new(DynamicModel {
        capabilities: model_capabilities(true),
        seen: seen.clone(),
        responder: Arc::new(|idx, _tools, last| {
            if last.contains("Tool") {
                return no_reply_events(&format!("done-{idx}"));
            }
            tool_call_events(
                &format!("req-{idx}"),
                "request_assistant_memory_change",
                json!({
                    "action": "create",
                    "category": "fact",
                    "content": "Invoices go to finance@example.com",
                    "reason": "Colleagues keep asking where invoices go",
                }),
            )
        }),
    });
    let runtime = build_runtime(model, rich_base_tools(), false);
    runtime.start_assistant_chat().await.expect("start chat");
    let assistant = runtime
        .create_assistant(CreateAssistantRequest {
            work_model_selection: None,
            reasoning_effort: None,
            work_reasoning_effort: None,
            work_instructions: String::new(),
            digest_interval_minutes: None,
            name: "客服".into(),
            model_selection: None,
            specialist_agents: vec![],
            capabilities: AssistantCapabilities::default(),
            idempotency_key: IdempotencyKey::new("asst-memory-request").unwrap(),
        })
        .await
        .expect("create assistant");
    let channel = runtime
        .add_assistant_channel(
            assistant.assistant_id.clone(),
            AssistantChannelPlatform::DingTalk,
            "ding-memory".into(),
            SecretValue::new("secret".into()),
        )
        .await
        .expect("add channel");
    runtime
        .bind_channel_owner(channel.channel_id.clone(), "owner-1".into(), "主人".into())
        .await
        .expect("bind owner");
    runtime
        .update_channel_reception(
            channel.channel_id.clone(),
            AssistantChannelReception {
                enabled: true,
                mode: AssistantReceptionMode::Delegate,
                confirm_delegation: true,
                confirm_delivery: true,
                permissions: AssistantCapabilities::default(),
            },
        )
        .await
        .expect("set delegate");
    let mut events = runtime.subscribe_events();
    for (id, text) in [("m-1", "发票寄哪"), ("m-2", "再问一次发票")] {
        runtime
            .accept_channel_message(crate::ChannelInbound {
                channel_id: channel.channel_id.clone(),
                remote_message_id: id.into(),
                sender_account: "zhang-1".into(),
                sender_name: "张三".into(),
                group_account: None,
                parts: vec![assistant_protocol::AssistantChatInputPart::Text { text: text.into() }],
                quote: None,
            })
            .await
            .expect("accept contact message");
        wait_for("request tool result", || {
            seen.lock()
                .expect("seen")
                .iter()
                .filter(|(_, last)| last.contains("Tool"))
                .count()
                .checked_sub(if id == "m-1" { 1 } else { 2 })
        })
        .await;
    }
    let requests = runtime
        .list_assistant_memory_requests(assistant_protocol::ListAssistantMemoryRequestsRequest {
            assistant_id: assistant.assistant_id.clone(),
        })
        .await
        .expect("list requests")
        .requests;
    assert_eq!(requests.len(), 1, "duplicate submissions are merged");
    assert_eq!(requests[0].contact_name, "张三");
    assert_eq!(
        requests[0].proposed_content.as_deref(),
        Some("Invoices go to finance@example.com")
    );
    let mut changed = false;
    while let Ok(event) = events.try_recv() {
        if matches!(
            event,
            assistant_protocol::RuntimeEvent::AssistantMemoryRequestsChanged { .. }
        ) {
            changed = true;
        }
    }
    assert!(changed, "submission notifies clients");
    // 申请未经主人处理，助理记忆不变。
    let owned = runtime
        .list_pinned_memories(assistant_protocol::ListPinnedMemoriesRequest {
            assistant_id: Some(assistant.assistant_id),
            contact_id: None,
        })
        .await
        .unwrap()
        .collection;
    assert!(owned.items.is_empty());
}
