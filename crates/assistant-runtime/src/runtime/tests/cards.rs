use super::*;
use crate::{
    CommittedPluginChange, PluginAudit, PluginFileError, PluginFilePort, PluginOperationKind,
    PluginOperationPhase, PluginOperationUpdate, PluginRecordChange, PluginSource,
    PreparedPluginPackage, StoredPlugin, StoredPluginOperation,
};
use assistant_protocol::*;
use futures_util::future::BoxFuture;

struct UiFiles;

impl PluginFilePort for UiFiles {
    fn read_ui_html(
        &self,
        _name: String,
        _sha: String,
        _path: String,
    ) -> BoxFuture<'_, Result<String, PluginFileError>> {
        Box::pin(async { Ok("<!doctype html><p>Generic UI</p>".into()) })
    }
    fn prepare(
        &self,
        _key: IdempotencyKey,
        _selection: PluginPackageSelection,
        _cancel: tokio_util::sync::CancellationToken,
        _progress: Arc<dyn Fn(u64) + Send + Sync>,
    ) -> BoxFuture<'_, Result<PreparedPluginPackage, PluginFileError>> {
        Box::pin(async { Err(PluginFileError::Unavailable) })
    }
    fn publish(
        &self,
        _key: IdempotencyKey,
        _selection: PluginPackageSelection,
    ) -> BoxFuture<'_, Result<(), PluginFileError>> {
        Box::pin(async { Err(PluginFileError::Unavailable) })
    }
    fn discard(
        &self,
        _key: IdempotencyKey,
        _selection: Option<PluginPackageSelection>,
    ) -> BoxFuture<'_, Result<(), PluginFileError>> {
        Box::pin(async { Ok(()) })
    }
    fn finish(
        &self,
        _key: IdempotencyKey,
        _change: CommittedPluginChange,
    ) -> BoxFuture<'_, Result<(), PluginFileError>> {
        Box::pin(async { Ok(()) })
    }
    fn audit(
        &self,
        _plugins: Vec<StoredPlugin>,
        _ops: Vec<StoredPluginOperation>,
    ) -> BoxFuture<'_, Result<PluginAudit, PluginFileError>> {
        Box::pin(async { Ok(PluginAudit::default()) })
    }
}

async fn install(runtime: &AssistantRuntime) {
    let mut fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../packages/assistant-protocol/fixtures/plugin-ui.json"
    ))
    .unwrap();
    fixture["base"]["configuration"] = json!([
        {"name":"accent","label":"Accent","required":false,"secret":false}
    ]);
    let mut app = fixture["base"]["ui"]["entries"][0].clone();
    app["id"] = json!("counter-app");
    app["title"] = json!("Counter app");
    app["kind"] = json!("app");
    app.as_object_mut().unwrap().remove("snapshot_schema");
    app.as_object_mut()
        .unwrap()
        .remove("readable_snapshot_schemas");
    app["capabilities"] = json!(["post-message", "set-composer-draft"]);
    fixture["base"]["ui"]["entries"]
        .as_array_mut()
        .unwrap()
        .push(app);
    let mut op = StoredPluginOperation {
        key: IdempotencyKey::new("ui-fixture-install").unwrap(),
        kind: PluginOperationKind::Install,
        intent_json: "{}".into(),
        phase: PluginOperationPhase::Accepted,
        committed_json: "[]".into(),
        cancel_requested: false,
        error_code: None,
        created_at_ms: 1,
        updated_at_ms: 1,
    };
    runtime
        .store
        .accept_plugin_operation(op.clone())
        .await
        .unwrap();
    for phase in [
        PluginOperationPhase::Preparing,
        PluginOperationPhase::Committing,
        PluginOperationPhase::Cleaning,
    ] {
        let expected_phase = op.phase;
        op.phase = phase;
        let plugin = if phase == PluginOperationPhase::Cleaning {
            PluginRecordChange::Upsert(Box::new(StoredPlugin {
                name: "ui-fixture".into(),
                source: PluginSource::Upload,
                active_version: Some("1.0.0".into()),
                active_sha256: Some("a".repeat(64)),
                active_manifest_json: Some(fixture["base"].to_string()),
                enabled: true,
                parameters_json: "{}".into(),
                software_paths_json: "{}".into(),
                market_status: None,
                created_at_ms: 1,
                updated_at_ms: 1,
            }))
        } else {
            PluginRecordChange::Keep
        };
        runtime
            .store
            .advance_plugin_operation(PluginOperationUpdate {
                expected_phase,
                next: op.clone(),
                plugin,
            })
            .await
            .unwrap();
    }
}

fn publish_message() -> AssistantMessage {
    let mut message = assistant_tool_call("card-call-message", "publish_card");
    if let AssistantPart::ToolCall(call) = &mut message.parts[0] {
        call.arguments = json!({"plugin":"ui-fixture","entry":"counter","arguments":{"count":1}});
    }
    message
}

#[tokio::test]
async fn child_cards_keep_the_real_child_owner() {
    let mut delegate = assistant_tool_call("delegate-card", "delegate_task");
    if let AssistantPart::ToolCall(call) = &mut delegate.parts[0] {
        call.arguments = json!({"title":"Show card","task":"Publish the declared counter card"});
    }
    let model = Arc::new(ScriptedModelService::new(
        model_capabilities(true),
        8192,
        [
            ModelScript::Events(message_events(&delegate)),
            ModelScript::Events(message_events(&publish_message())),
            ModelScript::Events(message_events(&assistant_text(
                "child-card-done",
                "child done",
            ))),
            ModelScript::Events(message_events(&assistant_text(
                "parent-card-done",
                "parent done",
            ))),
        ],
    ));
    let runtime = runtime(model).with_plugin_files(Arc::new(UiFiles));
    install(&runtime).await;
    runtime.config_registry.replace_document_for_test(&format!("{TEST_CONFIG}\n[agent.defaults.delegation]\nmax_tasks_per_run=1\nmax_concurrent_tasks=1\ntask_timeout_ms=2000\nmax_steps=16\nmax_tool_calls=16\nmax_output_tokens=4096\n"));
    let session = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .unwrap()
        .session
        .session_id;
    set_auto_approval(&runtime, &session).await;
    let run = runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            session_id: session.clone(),
            message: "delegate".into(),
            variant: AgentVariant::Build,
            mode: SubmitInputMode::Normal,
            attachment_ids: vec![],
            quotes: vec![],
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .unwrap()
        .run;
    assert_eq!(
        wait_for_terminal(&runtime, &session, &run.run_id)
            .await
            .status,
        RunStatus::Completed
    );
    let history = runtime
        .store
        .load_conversation_history(ConversationOwner::MainSession {
            session_id: session.clone(),
        })
        .await
        .unwrap();
    assert_eq!(history.facts.child_tasks.len(), 1);
    let owner = ConversationOwner::ChildTask {
        session_id: session.clone(),
        child_task_id: history.facts.child_tasks[0].child_task_id.clone(),
    };
    let child = runtime
        .list_message_cards(ListMessageCardsRequest {
            owner: owner.clone(),
            run_ids: vec![],
            message_ids: vec![],
            after: None,
            limit: 10,
        })
        .await
        .unwrap();
    assert_eq!(child.cards.len(), 1);
    assert_eq!(child.cards[0].owner, owner);
    let parent = runtime
        .list_message_cards(ListMessageCardsRequest {
            owner: ConversationOwner::MainSession {
                session_id: session,
            },
            run_ids: vec![run.run_id],
            message_ids: vec![],
            after: None,
            limit: 10,
        })
        .await
        .unwrap();
    assert!(parent.cards.is_empty());
}

#[derive(Default)]
struct HoldUiTool {
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

struct UiMcp(
    Arc<super::product::WorkingMcpTestConnection>,
    bool,
    Option<Arc<HoldUiTool>>,
);

impl crate::McpConnection for UiMcp {
    fn list_tools_page(
        &self,
        cursor: Option<String>,
        cancel: tokio_util::sync::CancellationToken,
    ) -> crate::McpConnectionFuture<'_, crate::McpToolPage> {
        Box::pin(async move {
            let mut page = self.0.list_tools_page(cursor, cancel).await?;
            for tool in &mut page.tools {
                tool.meta = Some(json!({"ui":{"resourceUri":"ui://test/card"}}));
            }
            Ok(page)
        })
    }
    fn call_tool_once(
        &self,
        name: String,
        args: serde_json::Map<String, serde_json::Value>,
        cancel: tokio_util::sync::CancellationToken,
    ) -> crate::McpConnectionFuture<'_, crate::McpRawCallResult> {
        Box::pin(async move {
            if let Some(hold) = &self.2 {
                hold.entered.notify_one();
                // 模拟不及时响应取消的外部服务，严格换域必须报告本地收尾尚未完成。
                hold.release.notified().await;
            }
            let mut result = self.0.call_tool_once(name, args, cancel).await?;
            result.meta = Some(
                json!({"private": if self.1 { "MCP_UI_PRIVATE_RESULT".repeat(20_000) } else { "MCP_UI_PRIVATE_RESULT".into() }}),
            );
            Ok(result)
        })
    }
    fn read_ui_resource(
        &self,
        uri: String,
        _cancel: tokio_util::sync::CancellationToken,
    ) -> crate::McpConnectionFuture<'_, McpUiResource> {
        Box::pin(async move {
            Ok(McpUiResource {
                uri,
                html: "<p>Generic UI</p>".into(),
                ui: None,
            })
        })
    }
    fn close(
        &self,
        cancel: tokio_util::sync::CancellationToken,
    ) -> crate::McpConnectionFuture<'_, ()> {
        self.0.close(cancel)
    }
}

struct UiMcpFactory(Arc<UiMcp>);
impl crate::McpConnectionFactory for UiMcpFactory {
    fn connect(
        &self,
        _server: crate::McpServerConfig,
        _options: crate::McpConnectionOptions,
        _cancel: tokio_util::sync::CancellationToken,
    ) -> crate::McpConnectionFuture<'_, Arc<dyn crate::McpConnection>> {
        Box::pin(async move { Ok(self.0.clone() as Arc<dyn crate::McpConnection>) })
    }
}

#[tokio::test]
async fn mcp_results_publish_once_without_disclosing_private_ui_data_to_model() {
    mcp_card_case(false).await;
}

#[tokio::test]
async fn oversized_ui_copy_keeps_business_result_and_does_not_retry_the_tool() {
    mcp_card_case(true).await;
}

async fn mcp_card_case(oversized: bool) {
    let mut call = assistant_tool_call("mcp-ui-call", "call_mcp_tool");
    if let AssistantPart::ToolCall(call) = &mut call.parts[0] {
        call.arguments = json!({"server":"github","tool":"list_issues","arguments":{}});
    }
    let model = Arc::new(ScriptedModelService::new(
        model_capabilities(true),
        8192,
        [
            ModelScript::Events(message_events(&call)),
            ModelScript::Events(message_events(&assistant_text("mcp-card-done", "done"))),
        ],
    ));
    let connection = Arc::new(UiMcp(
        Arc::new(super::product::WorkingMcpTestConnection {
            calls: AtomicUsize::new(0),
        }),
        oversized,
        None,
    ));
    let runtime = runtime(model.clone()).with_mcp_services(
        Arc::new(super::product::StaticMcpTestSource),
        Arc::new(UiMcpFactory(connection.clone())),
        Arc::new(crate::mcp::UnavailableMcpImageMaterializer),
    );
    runtime.bootstrap_mcp().await.unwrap();
    let session = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .unwrap()
        .session
        .session_id;
    let run = runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            session_id: session.clone(),
            message: "MCP card".into(),
            variant: AgentVariant::Build,
            mode: SubmitInputMode::Normal,
            attachment_ids: vec![],
            quotes: vec![],
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .unwrap()
        .run;
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let approvals = runtime
                .list_pending_approvals(ListPendingApprovalsRequest {
                    session_id: session.clone(),
                })
                .await
                .unwrap()
                .approvals;
            for approval in approvals {
                runtime
                    .decide_approval(DecideApprovalRequest {
                        session_id: session.clone(),
                        approval_id: approval.approval_id,
                        decision: ApprovalDecision::AllowOnce,
                    })
                    .await
                    .unwrap();
            }
            if runtime
                .get_run(GetRunRequest {
                    session_id: session.clone(),
                    run_id: run.run_id.clone(),
                })
                .await
                .unwrap()
                .run
                .status
                == RunStatus::Completed
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let owner = ConversationOwner::MainSession {
        session_id: session,
    };
    let listed = runtime
        .list_message_cards(ListMessageCardsRequest {
            owner: owner.clone(),
            run_ids: vec![run.run_id],
            message_ids: vec![],
            after: None,
            limit: 10,
        })
        .await
        .unwrap();
    let requests = serde_json::to_string(&model.take_requests()).unwrap();
    assert!(!requests.contains("MCP_UI_PRIVATE_RESULT"));
    if oversized {
        assert!(listed.cards.is_empty());
        assert!(requests.contains("业务结果已返回，卡片未保存"));
        assert_eq!(connection.0.calls.load(Ordering::SeqCst), 1);
        return;
    }
    assert_eq!(listed.cards.len(), 1);
    let page = runtime
        .mount_message_card(MountMessageCardRequest {
            owner,
            card_id: listed.cards[0].card_id.clone(),
            client_instance_id: "mcp-client".into(),
        })
        .await
        .unwrap();
    assert_eq!(
        page.tool_result["_meta"]["private"],
        "MCP_UI_PRIVATE_RESULT"
    );

    assert_eq!(
        connection.0.calls.load(Ordering::SeqCst),
        1,
        "mount must not rerun MCP business call"
    );
}

#[tokio::test]
async fn cards_publish_without_client_and_snapshot_cas_rejects_old_instances() {
    let model = Arc::new(ScriptedModelService::new(
        model_capabilities(true),
        8192,
        [
            ModelScript::Events(message_events(&publish_message())),
            ModelScript::Events(message_events(&assistant_text("card-done", "done"))),
        ],
    ));
    let runtime = runtime(model.clone()).with_plugin_files(Arc::new(UiFiles));
    install(&runtime).await;
    let plugins = runtime.list_plugins().await.unwrap();
    assert_eq!(
        plugins.plugins[0].ui.as_ref().unwrap().entries[0].id,
        "counter"
    );
    let session = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .unwrap()
        .session
        .session_id;
    let input = SubmitInputRequest {
        delivery: Default::default(),
        session_id: session.clone(),
        message: "publish".into(),
        variant: AgentVariant::Build,
        mode: SubmitInputMode::Normal,
        attachment_ids: vec![],
        quotes: vec![],
        skill_name: None,
        mcp_server_key: None,
        idempotency_key: None,
    };
    let run = runtime.submit_started_input(input).await.unwrap().run;
    assert_eq!(
        wait_for_terminal(&runtime, &session, &run.run_id)
            .await
            .status,
        RunStatus::Completed
    );
    let owner = ConversationOwner::MainSession {
        session_id: session.clone(),
    };
    let list = runtime
        .list_message_cards(ListMessageCardsRequest {
            owner: owner.clone(),
            run_ids: vec![run.run_id.clone()],
            message_ids: vec![],
            after: None,
            limit: 10,
        })
        .await
        .unwrap();
    assert_eq!(
        list.cards.len(),
        1,
        "tool must publish without a mounted client"
    );
    let card = &list.cards[0];
    let mount = |client: &str| MountMessageCardRequest {
        owner: owner.clone(),
        card_id: card.card_id.clone(),
        client_instance_id: client.into(),
    };
    let first = runtime.mount_message_card(mount("client-a")).await.unwrap();
    let second = runtime.mount_message_card(mount("client-b")).await.unwrap();
    let write = |instance: &str, revision| SaveMessageCardSnapshotRequest {
        owner: owner.clone(),
        card_id: card.card_id.clone(),
        instance_id: instance.into(),
        expected_revision: revision,
        snapshot: MessageCardSnapshot {
            schema: "v1".into(),
            value: json!({"private":"PRIVATE_UI_SNAPSHOT"}),
        },
    };
    assert!(
        runtime
            .save_message_card_snapshot(write(&first.instance_id, 0))
            .await
            .unwrap()
            .saved
    );
    let conflict = runtime
        .save_message_card_snapshot(write(&second.instance_id, 0))
        .await
        .unwrap();
    assert!(!conflict.saved);
    assert_eq!(conflict.revision, 1);
    let third = runtime.mount_message_card(mount("client-a")).await.unwrap();
    assert_eq!(
        third.snapshot.unwrap().value["private"],
        "PRIVATE_UI_SNAPSHOT"
    );
    assert!(
        runtime
            .save_message_card_snapshot(write(&first.instance_id, 1))
            .await
            .is_err()
    );
    runtime
        .release_message_card(ReleaseMessageCardRequest {
            owner: owner.clone(),
            card_id: card.card_id.clone(),
            instance_id: third.instance_id.clone(),
        })
        .await
        .unwrap();
    assert!(
        runtime
            .save_message_card_snapshot(write(&third.instance_id, 1))
            .await
            .is_err()
    );
    let other = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .unwrap()
        .session
        .session_id;
    let mut wrong = mount("client-other");
    wrong.owner = ConversationOwner::MainSession { session_id: other };
    assert!(runtime.mount_message_card(wrong).await.is_err());
    let forked = runtime
        .fork_session(ForkSessionRequest {
            session_id: session.clone(),
            fork_point: assistant_protocol::MessageId::new("card-done").unwrap(),
            expected_generation: 1,
        })
        .await
        .unwrap();
    let copied = runtime
        .list_message_cards(ListMessageCardsRequest {
            owner: ConversationOwner::MainSession {
                session_id: forked.session.session_id,
            },
            run_ids: vec![run.run_id.clone()],
            message_ids: vec![assistant_protocol::MessageId::new("card-call-message").unwrap()],
            after: None,
            limit: 10,
        })
        .await
        .unwrap();
    assert_eq!(copied.cards.len(), 1);
    assert_ne!(copied.cards[0].card_id, card.card_id);
    assert!(copied.cards[0].inherited);
    let before = runtime.store.list_plugins().await.unwrap().remove(0);
    let mut next = before.clone();
    next.parameters_json = json!({"accent":"updated"}).to_string();
    next.updated_at_ms += 1;
    runtime
        .store
        .change_plugin_settings(crate::PluginSettingsChange {
            expected: before,
            next,
        })
        .await
        .unwrap();
    assert!(
        runtime
            .save_message_card_snapshot(write(&second.instance_id, 1))
            .await
            .is_err(),
        "changed configuration retires an old page even before its client observes the event"
    );
    let current = runtime.mount_message_card(mount("client-b")).await.unwrap();
    assert!(
        runtime
            .save_message_card_snapshot(write(&current.instance_id, 1))
            .await
            .unwrap()
            .saved
    );
    let before = runtime.store.list_plugins().await.unwrap().remove(0);
    let mut next = before.clone();
    next.enabled = false;
    next.updated_at_ms += 1;
    runtime
        .store
        .change_plugin_settings(crate::PluginSettingsChange {
            expected: before,
            next,
        })
        .await
        .unwrap();
    assert!(
        runtime
            .save_message_card_snapshot(write(&current.instance_id, 1))
            .await
            .is_err()
    );
    assert!(
        !serde_json::to_string(&runtime.conversation_snapshot(&session).await.unwrap())
            .unwrap()
            .contains("PRIVATE_UI_SNAPSHOT")
    );
    assert!(!format!("{list:?}").contains("PRIVATE_UI_SNAPSHOT"));
    assert_eq!(
        model.take_requests().len(),
        2,
        "mount/save must not invoke a model"
    );
}

#[tokio::test]
async fn declared_apps_open_without_creating_a_run_or_revealing_card_data() {
    let model = Arc::new(ScriptedModelService::new(
        model_capabilities(true),
        8192,
        [],
    ));
    let runtime = runtime(model.clone()).with_plugin_files(Arc::new(UiFiles));
    install(&runtime).await;
    let listed = runtime.list_ui_apps().await.unwrap();
    assert_eq!(listed.apps.len(), 1);
    assert_eq!(listed.apps[0].entry.id, "counter-app");
    let read = runtime
        .read_ui_app(ReadUiAppRequest {
            target: listed.apps[0].target.clone(),
            arguments: std::collections::BTreeMap::from([("count".into(), json!(2))]),
            mount: None,
        })
        .await
        .unwrap();
    assert!(read.resource.html.contains("Generic UI"));
    assert!(!format!("{read:?}").contains("Generic UI"));
    assert!(
        runtime
            .read_ui_app(ReadUiAppRequest {
                target: listed.apps[0].target.clone(),
                arguments: std::collections::BTreeMap::from([("count".into(), json!("wrong"))]),
                mount: None,
            })
            .await
            .is_err()
    );
    assert!(
        runtime
            .read_ui_app(ReadUiAppRequest {
                target: UiAppTarget::Plugin {
                    name: "ui-fixture".into(),
                    entry_id: "counter".into()
                },
                arguments: Default::default(),
                mount: None,
            })
            .await
            .is_err()
    );
    assert!(model.take_requests().is_empty());
}

async fn draft_tool_runtime(hold: Option<Arc<HoldUiTool>>) -> (Arc<AssistantRuntime>, Arc<UiMcp>) {
    let model = Arc::new(ScriptedModelService::new(
        model_capabilities(true),
        8192,
        [],
    ));
    let connection = Arc::new(UiMcp(
        Arc::new(super::product::WorkingMcpTestConnection {
            calls: AtomicUsize::new(0),
        }),
        false,
        hold,
    ));
    let mut runtime = runtime(model).with_mcp_services(
        Arc::new(super::product::StaticMcpTestSource),
        Arc::new(UiMcpFactory(connection.clone())),
        Arc::new(crate::mcp::UnavailableMcpImageMaterializer),
    );
    runtime.config.shutdown_timeout = Duration::from_millis(80);
    runtime.bootstrap_mcp().await.unwrap();
    let key = McpServerKey::new("github").unwrap();
    let projection = runtime
        .mcp_service
        .registry
        .projections()
        .unwrap()
        .remove(&key)
        .unwrap();
    let fingerprint = projection
        .fingerprint
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let source = runtime
        .mcp_ui_tool_source(
            &McpServerTarget {
                source: projection.source,
                server_key: key,
            },
            &fingerprint,
        )
        .unwrap();
    assert!(
        runtime
            .mount_ui_tools(
                "page".into(),
                source,
                UiAppScope::Draft,
                "Fixture app".into()
            )
            .unwrap()
    );
    (Arc::new(runtime), connection)
}

async fn request_fixture_tool(
    runtime: &Arc<AssistantRuntime>,
    action: UiToolAction,
) -> UiToolState {
    runtime
        .ui_tool(UiToolRequest {
            instance_id: "page".into(),
            action,
        })
        .await
        .unwrap()
}

async fn wait_for_app_approval(runtime: &Arc<AssistantRuntime>) -> UiToolApproval {
    assert!(matches!(
        request_fixture_tool(
            runtime,
            UiToolAction::Start {
                request_id: "call".into(),
                name: "list_issues".into(),
                arguments: Default::default(),
                user_gesture: None,
            }
        )
        .await,
        UiToolState::Pending
    ));
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let UiToolState::Approval { approval } = request_fixture_tool(
                runtime,
                UiToolAction::Poll {
                    request_id: "call".into(),
                },
            )
            .await
            {
                return approval;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("page approval")
}

#[tokio::test]
async fn confirmed_shutdown_covers_app_only_work_and_cancels_pending_approval() {
    let (runtime, connection) = draft_tool_runtime(None).await;
    let empty = runtime.preview_shutdown().await.unwrap();
    assert_eq!(empty.counts(), (0, 0, 0));
    let approval = wait_for_app_approval(&runtime).await;
    assert_eq!(approval.scope, UiAppScope::Draft);
    assert_eq!(approval.app_title, "Fixture app");
    assert!(!runtime.begin_confirmed_shutdown(&empty).await.unwrap());
    let current = runtime.preview_shutdown().await.unwrap();
    assert_eq!(current.counts(), (1, 1, 0));
    assert!(runtime.begin_confirmed_shutdown(&current).await.unwrap());
    runtime.finish_confirmed_shutdown().await.unwrap();
    assert!(
        runtime
            .approval_registry
            .app_approval(&approval.approval_id)
            .unwrap()
            .is_none()
    );
    assert_eq!(connection.0.calls.load(Ordering::Acquire), 0);
}

#[tokio::test]
async fn confirmed_shutdown_does_not_accept_incomplete_app_tool_cleanup() {
    let hold = Arc::new(HoldUiTool::default());
    let (runtime, _) = draft_tool_runtime(Some(hold.clone())).await;
    let approval = wait_for_app_approval(&runtime).await;
    request_fixture_tool(
        &runtime,
        UiToolAction::Decide {
            request_id: "call".into(),
            approval_id: approval.approval_id,
            decision: ApprovalDecision::AllowOnce,
        },
    )
    .await;
    tokio::time::timeout(Duration::from_secs(3), hold.entered.notified())
        .await
        .expect("remote call entered");
    let work = runtime.preview_shutdown().await.unwrap();
    assert_eq!(work.counts(), (1, 0, 0));
    assert!(runtime.begin_confirmed_shutdown(&work).await.unwrap());
    assert!(runtime.finish_confirmed_shutdown().await.is_err());
    assert_eq!(runtime.lifecycle().unwrap(), RuntimeLifecycle::ShuttingDown);
    hold.release.notify_one();
    runtime.finish_confirmed_shutdown().await.unwrap();
}

#[tokio::test]
async fn hitl_card_suspends_run_and_resumes_same_loop_after_completion() {
    let mut hitl_call = assistant_tool_call("hitl-card-call", "publish_card");
    if let AssistantPart::ToolCall(call) = &mut hitl_call.parts[0] {
        call.arguments = json!({
            "plugin": "ui-fixture",
            "entry": "counter",
            "arguments": {"count": 1},
            "wait_for_result": true
        });
    }
    let model = Arc::new(ScriptedModelService::new(
        model_capabilities(true),
        8192,
        [
            ModelScript::Events(message_events(&hitl_call)),
            ModelScript::Events(message_events(&assistant_text(
                "hitl-done",
                "resumed-after-scan",
            ))),
        ],
    ));
    let runtime = runtime(model.clone()).with_plugin_files(Arc::new(UiFiles));
    install(&runtime).await;
    let session = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .unwrap()
        .session
        .session_id;
    let input = SubmitInputRequest {
        delivery: Default::default(),
        session_id: session.clone(),
        message: "登录 whatsapp 并继续".into(),
        variant: AgentVariant::Build,
        mode: SubmitInputMode::Normal,
        attachment_ids: vec![],
        quotes: vec![],
        skill_name: None,
        mcp_server_key: None,
        idempotency_key: None,
    };
    let run = runtime.submit_started_input(input).await.unwrap().run;
    let owner = ConversationOwner::MainSession {
        session_id: session.clone(),
    };

    // 等待卡片发布并进入 awaiting_interaction 挂起状态。
    let card = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let list = runtime
                .list_message_cards(ListMessageCardsRequest {
                    owner: owner.clone(),
                    run_ids: vec![run.run_id.clone()],
                    message_ids: vec![],
                    after: None,
                    limit: 10,
                })
                .await
                .unwrap();
            if let Some(found) = list.cards.into_iter().find(|c| c.awaiting_interaction) {
                return found;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("HITL card should enter awaiting_interaction state");

    // 挂起期间：Run 仍在运行（没有提前结束），模型只被调用过 1 次。
    assert_eq!(model.take_requests().len(), 1);
    assert!(
        runtime
            .session_loader
            .load(&session)
            .await
            .unwrap()
            .lock_state()
            .unwrap()
            .active_run
            .as_ref()
            .is_some_and(|active| active.run_id == run.run_id),
        "Run must stay active while waiting for card HITL interaction"
    );

    // 模拟用户扫码完成，通过 resolve_card_interaction 唤醒同一 Run。
    let resolved = runtime
        .resolve_card_interaction(assistant_protocol::ResolveCardInteractionRequest {
            owner: owner.clone(),
            card_id: card.card_id.clone(),
            result: json!({"status": "connected", "account": "+8613800138000"}),
            cancelled: false,
        })
        .await
        .unwrap();
    assert!(resolved.resolved);

    // Run 自动恢复并完成第 2 次模型调用，最终以 Completed 结束。
    let terminal = wait_for_terminal(&runtime, &session, &run.run_id).await;
    assert_eq!(terminal.status, RunStatus::Completed);
    let resumed_requests = model.take_requests();
    assert_eq!(
        resumed_requests.len(),
        1,
        "same Run must continue to a second model turn after card interaction resolves"
    );
    let second_request_json = serde_json::to_string(&resumed_requests[0]).unwrap();
    assert!(second_request_json.contains("+8613800138000"));
    assert!(second_request_json.contains("completed"));

    // 完成后卡片不再处于 awaiting_interaction。
    let after = runtime
        .list_message_cards(ListMessageCardsRequest {
            owner,
            run_ids: vec![run.run_id],
            message_ids: vec![],
            after: None,
            limit: 10,
        })
        .await
        .unwrap();
    assert!(!after.cards[0].awaiting_interaction);
}

#[tokio::test]
async fn allow_session_approves_sibling_and_subsequent_app_tool_calls_without_reprompt() {
    let (runtime, connection) = draft_tool_runtime(None).await;

    // Start two concurrent calls that both require approval
    for req_id in ["call-1", "call-2"] {
        assert!(matches!(
            request_fixture_tool(
                &runtime,
                UiToolAction::Start {
                    request_id: req_id.into(),
                    name: "list_issues".into(),
                    arguments: Default::default(),
                    user_gesture: None,
                },
            )
            .await,
            UiToolState::Pending
        ));
    }

    let mut approval_1 = None;
    let mut approval_2 = None;
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if approval_1.is_none()
                && let UiToolState::Approval { approval } = request_fixture_tool(
                    &runtime,
                    UiToolAction::Poll {
                        request_id: "call-1".into(),
                    },
                )
                .await
            {
                approval_1 = Some(approval);
            }
            if approval_2.is_none()
                && let UiToolState::Approval { approval } = request_fixture_tool(
                    &runtime,
                    UiToolAction::Poll {
                        request_id: "call-2".into(),
                    },
                )
                .await
            {
                approval_2 = Some(approval);
            }
            if approval_1.is_some() && approval_2.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("both approvals registered");

    // Deciding call-1 with AllowSession must approve both call-1 and queued sibling call-2
    request_fixture_tool(
        &runtime,
        UiToolAction::Decide {
            request_id: "call-1".into(),
            approval_id: approval_1.unwrap().approval_id,
            decision: ApprovalDecision::AllowSession,
        },
    )
    .await;

    for req_id in ["call-1", "call-2"] {
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                match request_fixture_tool(
                    &runtime,
                    UiToolAction::Poll {
                        request_id: req_id.into(),
                    },
                )
                .await
                {
                    UiToolState::Complete { .. } => return,
                    UiToolState::Failed { reason, .. } => panic!("{req_id} failed: {reason}"),
                    _ => tokio::time::sleep(Duration::from_millis(5)).await,
                }
            }
        })
        .await
        .expect("call completed");
    }

    // Subsequent call without user_gesture must execute directly without prompting
    assert!(matches!(
        request_fixture_tool(
            &runtime,
            UiToolAction::Start {
                request_id: "call-3".into(),
                name: "list_issues".into(),
                arguments: Default::default(),
                user_gesture: None,
            },
        )
        .await,
        UiToolState::Pending
    ));
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            match request_fixture_tool(
                &runtime,
                UiToolAction::Poll {
                    request_id: "call-3".into(),
                },
            )
            .await
            {
                UiToolState::Complete { .. } => return,
                UiToolState::Approval { .. } => {
                    panic!("call-3 should not reprompt after AllowSession")
                }
                UiToolState::Failed { reason, .. } => panic!("call-3 failed: {reason}"),
                _ => tokio::time::sleep(Duration::from_millis(5)).await,
            }
        }
    })
    .await
    .expect("call-3 completed without reprompt");

    assert_eq!(connection.0.calls.load(Ordering::Acquire), 3);

    // Unmounting the last Draft page must reclaim temporary Draft grants so a future draft prompts again.
    request_fixture_tool(&runtime, UiToolAction::Release).await;
    let key = McpServerKey::new("github").unwrap();
    let projection = runtime
        .mcp_service
        .registry
        .projections()
        .unwrap()
        .remove(&key)
        .unwrap();
    let fingerprint = projection
        .fingerprint
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let source = runtime
        .mcp_ui_tool_source(
            &McpServerTarget {
                source: projection.source,
                server_key: key,
            },
            &fingerprint,
        )
        .unwrap();
    assert!(
        runtime
            .mount_ui_tools(
                "page".into(),
                source,
                UiAppScope::Draft,
                "Fixture app".into()
            )
            .unwrap()
    );
    let reprompt = wait_for_app_approval(&runtime).await;
    assert_eq!(reprompt.scope, UiAppScope::Draft);
}

#[tokio::test]
async fn allow_always_persists_across_pages_covers_agent_calls_and_respects_revoke_and_deny() {
    let model = Arc::new(ScriptedModelService::new(
        model_capabilities(true),
        8_192,
        [
            super::product::mcp_tool_step("always-agent-1", "from-pending"),
            ModelScript::Events(message_events(&assistant_text("always-done-1", "ok-1"))),
            super::product::mcp_tool_step("always-agent-2", "from-new-session"),
            ModelScript::Events(message_events(&assistant_text("always-done-2", "ok-2"))),
            super::product::mcp_tool_step("always-agent-3", "denied-by-rule"),
            ModelScript::Events(message_events(&assistant_text("always-done-3", "ok-3"))),
        ],
    ));
    let connection = Arc::new(UiMcp(
        Arc::new(super::product::WorkingMcpTestConnection {
            calls: AtomicUsize::new(0),
        }),
        false,
        None,
    ));
    let mut rt = runtime(model).with_mcp_services(
        Arc::new(super::product::StaticMcpTestSource),
        Arc::new(UiMcpFactory(connection.clone())),
        Arc::new(crate::mcp::UnavailableMcpImageMaterializer),
    );
    rt.config.shutdown_timeout = Duration::from_millis(80);
    rt.bootstrap_mcp().await.unwrap();
    let runtime = Arc::new(rt);

    let key = McpServerKey::new("github").unwrap();
    let mount_page = |instance_id: &str| {
        let projection = runtime
            .mcp_service
            .registry
            .projections()
            .unwrap()
            .remove(&key)
            .unwrap();
        let fingerprint = projection
            .fingerprint
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        let source = runtime
            .mcp_ui_tool_source(
                &McpServerTarget {
                    source: projection.source,
                    server_key: key.clone(),
                },
                &fingerprint,
            )
            .unwrap();
        assert!(
            runtime
                .mount_ui_tools(
                    instance_id.into(),
                    source,
                    UiAppScope::Draft,
                    "Fixture app".into()
                )
                .unwrap()
        );
    };
    mount_page("page");

    // 1. Start a pending Agent MCP approval in ApprovalMode::Ask AND two concurrent UI tool calls.
    let session_1 = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .unwrap()
        .session
        .session_id;
    let run_1 = runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            session_id: session_1.clone(),
            message: "call github tool".into(),
            variant: AgentVariant::Build,
            mode: SubmitInputMode::Normal,
            attachment_ids: vec![],
            quotes: vec![],
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .unwrap()
        .run;
    let _agent_pending = wait_for_pending_approval(&runtime, &session_1).await;

    for req_id in ["call-1", "call-2"] {
        assert!(matches!(
            request_fixture_tool(
                &runtime,
                UiToolAction::Start {
                    request_id: req_id.into(),
                    name: "list_issues".into(),
                    arguments: Default::default(),
                    user_gesture: None,
                },
            )
            .await,
            UiToolState::Pending
        ));
    }

    let mut approval_1 = None;
    let mut approval_2 = None;
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if approval_1.is_none()
                && let UiToolState::Approval { approval } = request_fixture_tool(
                    &runtime,
                    UiToolAction::Poll {
                        request_id: "call-1".into(),
                    },
                )
                .await
            {
                approval_1 = Some(approval);
            }
            if approval_2.is_none()
                && let UiToolState::Approval { approval } = request_fixture_tool(
                    &runtime,
                    UiToolAction::Poll {
                        request_id: "call-2".into(),
                    },
                )
                .await
            {
                approval_2 = Some(approval);
            }
            if approval_1.is_some() && approval_2.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("both UI approvals registered");

    // 2. Deciding call-1 with AllowAlways must persist, wake sibling call-2, AND wake the pending Agent approval.
    request_fixture_tool(
        &runtime,
        UiToolAction::Decide {
            request_id: "call-1".into(),
            approval_id: approval_1.unwrap().approval_id,
            decision: ApprovalDecision::AllowAlways,
        },
    )
    .await;

    for req_id in ["call-1", "call-2"] {
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                match request_fixture_tool(
                    &runtime,
                    UiToolAction::Poll {
                        request_id: req_id.into(),
                    },
                )
                .await
                {
                    UiToolState::Complete { .. } => return,
                    UiToolState::Failed { reason, .. } => panic!("{req_id} failed: {reason}"),
                    _ => tokio::time::sleep(Duration::from_millis(5)).await,
                }
            }
        })
        .await
        .expect("UI call completed");
    }
    assert_eq!(
        wait_for_terminal(&runtime, &session_1, &run_1.run_id)
            .await
            .status,
        RunStatus::Completed
    );

    let listed = runtime
        .list_mcp_always_grants(ListMcpAlwaysGrantsRequest {})
        .await
        .unwrap();
    assert_eq!(listed.grants.len(), 1);
    assert_eq!(listed.grants[0].server_key, key);
    assert_eq!(listed.grants[0].app_title, "Fixture app");

    // 3. Releasing the Draft page and mounting a fresh page must NOT reprompt.
    request_fixture_tool(&runtime, UiToolAction::Release).await;
    mount_page("page");
    assert!(matches!(
        request_fixture_tool(
            &runtime,
            UiToolAction::Start {
                request_id: "call-3".into(),
                name: "list_issues".into(),
                arguments: Default::default(),
                user_gesture: None,
            },
        )
        .await,
        UiToolState::Pending
    ));
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            match request_fixture_tool(
                &runtime,
                UiToolAction::Poll {
                    request_id: "call-3".into(),
                },
            )
            .await
            {
                UiToolState::Complete { .. } => return,
                UiToolState::Approval { .. } => {
                    panic!("call-3 should not reprompt after AllowAlways across pages")
                }
                UiToolState::Failed { reason, .. } => panic!("call-3 failed: {reason}"),
                _ => tokio::time::sleep(Duration::from_millis(5)).await,
            }
        }
    })
    .await
    .expect("call-3 completed across new page");

    // 4. A brand-new session's Agent in ApprovalMode::Ask must also auto-allow github MCP tools.
    let session_2 = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .unwrap()
        .session
        .session_id;
    let run_2 = runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            session_id: session_2.clone(),
            message: "call github tool in new session".into(),
            variant: AgentVariant::Build,
            mode: SubmitInputMode::Normal,
            attachment_ids: vec![],
            quotes: vec![],
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .unwrap()
        .run;
    assert_eq!(
        wait_for_terminal(&runtime, &session_2, &run_2.run_id)
            .await
            .status,
        RunStatus::Completed
    );
    assert_eq!(connection.0.calls.load(Ordering::Acquire), 5);

    // 5. Explicit Deny rule must still block Agent MCP calls even when AllowAlways is active.
    let calls_before_deny = connection.0.calls.load(Ordering::Acquire);
    let doc = runtime
        .get_permission_document(GetPermissionDocumentRequest {
            scope: PermissionDocumentScope::Session {
                session_id: session_2.clone(),
            },
        })
        .await
        .unwrap()
        .document;
    runtime
        .replace_permission_document(ReplacePermissionDocumentRequest {
            scope: PermissionDocumentScope::Session {
                session_id: session_2.clone(),
            },
            expected_revision: doc.revision,
            document: PermissionDocumentDraft {
                schema_version: 2,
                rules: vec![PermissionRuleDefinition {
                    id: "deny-github-create".into(),
                    effect: PermissionRuleEffect::Deny,
                    variants: vec![AgentVariant::Build],
                    matcher: PermissionRuleMatcher::Mcp(PermissionMcpMatcher {
                        server: PermissionMcpServerMatch::Exact {
                            server_key: key.clone(),
                        },
                        tool: PermissionMcpToolMatch::Exact {
                            tool_name: "create_issue".into(),
                        },
                    }),
                }],
            },
        })
        .await
        .unwrap();
    let run_3 = runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            session_id: session_2.clone(),
            message: "attempt denied tool".into(),
            variant: AgentVariant::Build,
            mode: SubmitInputMode::Normal,
            attachment_ids: vec![],
            quotes: vec![],
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .unwrap()
        .run;
    assert_eq!(
        wait_for_terminal(&runtime, &session_2, &run_3.run_id)
            .await
            .status,
        RunStatus::Completed
    );
    assert_eq!(connection.0.calls.load(Ordering::Acquire), calls_before_deny);

    // 6. Revoking AllowAlways must clear the persisted grant and restore UI approval prompts.
    let revoked = runtime
        .revoke_mcp_always_grant(RevokeMcpAlwaysGrantRequest {
            server_key: Some(key.clone()),
        })
        .await
        .unwrap();
    assert!(revoked.grants.is_empty());

    let reprompt = wait_for_app_approval(&runtime).await;
    assert_eq!(reprompt.scope, UiAppScope::Draft);
}

#[tokio::test]
async fn workbench_apps_context_and_read_ui_app_context_tool_support_model_context_live_inspect_refresh_and_guardrails() {
    let mut read_call_1 = assistant_tool_call("read-wb-1", "read_ui_app_context");
    if let AssistantPart::ToolCall(call) = &mut read_call_1.parts[0] {
        call.id = agent_types::ToolCallId::new("call-wb-1").unwrap();
        call.arguments = json!({ "include_screenshot": true });
    }
    let mut read_call_2 = assistant_tool_call("read-wb-2", "read_ui_app_context");
    if let AssistantPart::ToolCall(call) = &mut read_call_2.parts[0] {
        call.id = agent_types::ToolCallId::new("call-wb-2").unwrap();
        call.arguments = json!({ "tab_id": "app:app-1" });
    }
    let mut caps = model_capabilities(true);
    caps.image_input = true;
    caps.multimodal_tool_result = true;
    let model = Arc::new(ScriptedModelService::new(
        caps,
        8_192,
        [
            ModelScript::Events(message_events(&read_call_1)),
            ModelScript::Events(message_events(&assistant_text("wb-done-1", "saw-hibrush"))),
            ModelScript::Events(message_events(&read_call_2)),
            ModelScript::Events(message_events(&assistant_text("wb-done-2", "paused"))),
        ],
    ));
    struct StubWorkbenchImageMaterializer;
    impl crate::McpImageMaterializer for StubWorkbenchImageMaterializer {
        fn materialize<'a>(
            &'a self,
            _dir: &'a str,
            media_type: &'a str,
            bytes: &'a [u8],
            _cancellation: &'a tokio_util::sync::CancellationToken,
        ) -> crate::McpImageMaterializationFuture<'a> {
            assert_eq!(media_type, "image/png");
            assert_eq!(bytes, b"fake-png-bytes");
            Box::pin(async {
                Ok(agent_types::ToolImageReference::new(
                    format!("{}.png", "a".repeat(64)),
                    "image/png",
                )
                .unwrap())
            })
        }
    }
    let runtime = Arc::new(runtime(model.clone()).with_mcp_services(
        Arc::new(super::product::StaticMcpTestSource),
        Arc::new(crate::mcp::UnavailableMcpConnectionFactory),
        Arc::new(StubWorkbenchImageMaterializer),
    ));
    let mut vision_params = super::model_fixture::parameters();
    vision_params.image_input = ModelFeatureSupport::Supported;
    vision_params.tool_image_projection = ModelToolImageProjection::FollowUpUserMessage;
    super::model_fixture::save_fixed(&runtime, "fixture", vision_params).await;
    let session = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .unwrap()
        .session
        .session_id;

    // 1. Sync open workbench app + push standard model_context (and verify stale generation is ignored).
    runtime
        .sync_session_ui_apps(SyncSessionUiAppsRequest {
            session_id: session.clone(),
            apps: vec![SessionUiAppEntry {
                tab_id: "app:app-1".into(),
                title: "Hibrush 工作台".into(),
                origin: "hibrush".into(),
                plugin_name: Some("hibrush".into()),
                entry_id: Some("hibrush-studio".into()),
                server_key: Some("hibrush-studio".into()),
                tool_instance_id: Some("inst-1".into()),
                active: true,
                readable: true,
                access_mode: UiAppAccessMode::Interactive,
                is_external: false,
                generation: 2,
                connection_state: SessionUiAppConnectionState::Connected,
            }],
        })
        .await
        .unwrap();

    // Stale generation=1 must be ignored.
    runtime
        .update_ui_app_model_context(UpdateUiAppModelContextRequest {
            session_id: session.clone(),
            tab_id: "app:app-1".into(),
            generation: 1,
            content: None,
            structured_content: Some([("stale".into(), json!(true))].into_iter().collect()),
        })
        .await
        .unwrap();
    // Fresh generation=2 must be stored.
    runtime
        .update_ui_app_model_context(UpdateUiAppModelContextRequest {
            session_id: session.clone(),
            tab_id: "app:app-1".into(),
            generation: 2,
            content: None,
            structured_content: Some(
                [("selected_tab".into(), json!("灵感瀑布流")), ("count".into(), json!(24))]
                    .into_iter()
                    .collect(),
            ),
        })
        .await
        .unwrap();

    // Spawn mock desktop responder for UiAppInspectRequested (hold Weak so dropping runtime closes broadcast channel).
    let mut events = runtime.subscribe_event_envelopes();
    let rt_weak = Arc::downgrade(&runtime);
    let responder = tokio::spawn(async move {
        let mut inspect_count = 0usize;
        while let Ok(envelope) = events.recv().await {
            if let RuntimeEvent::UiAppInspectRequested {
                request_id,
                tab_id,
                include_screenshot,
                ..
            } = envelope.event
            {
                inspect_count += 1;
                assert_eq!(tab_id, "app:app-1");
                assert_eq!(include_screenshot, Some(true));
                if let Some(rt) = rt_weak.upgrade() {
                    rt.respond_ui_app_inspect(RespondUiAppInspectRequest {
                        request_id,
                        status: UiAppInspectStatus::Ok,
                        snapshot: Some(UiAppDomSnapshot {
                            captured_at_ms: 1_700_000_000_000,
                            snapshot_seq: 1,
                            loading: false,
                            active_tabs: vec!["灵感瀑布流".into()],
                            headings: vec!["Hibrush 灵感瀑布流".into()],
                            forms: vec![UiAppDomFormField {
                                label: "搜索".into(),
                                field_type: "text".into(),
                                value: "盲盒".into(),
                                placeholder: None,
                            }],
                            visible_items: vec![UiAppDomItem {
                                title: "1. 黑白事业愿景板".into(),
                                detail: None,
                                image_alt: Some("黑白事业愿景板".into()),
                                image_src: Some("https://hibrush.logicstorm.cn/1.jpg".into()),
                                in_viewport: true,
                            }],
                            interactive_elements: vec![UiAppInteractiveElement {
                                ref_id: "e1".into(),
                                kind: "input:text".into(),
                                label: "搜索".into(),
                                value: Some("盲盒".into()),
                                selected: None,
                                disabled: None,
                                in_viewport: true,
                            }],
                            summary_text: "Hibrush 灵感瀑布流 | 1. 黑白事业愿景板".into(),
                            truncated: false,
                        }),
                        screenshot_media_type: Some("image/png".into()),
                        screenshot_base64: Some("ZmFrZS1wbmctYnl0ZXM=".into()),
                        error: None,
                    })
                    .await
                    .unwrap();
                }
            }
        }
        inspect_count
    });

    // 2. Run 1: WORKBENCH_APPS_V1 injected into user turn (NOT system prompt) and tool reads both model_context + DOM snapshot.
    let run_1 = runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            session_id: session.clone(),
            message: "看看右侧工作台".into(),
            variant: AgentVariant::Build,
            mode: SubmitInputMode::Normal,
            attachment_ids: vec![],
            quotes: vec![],
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .unwrap()
        .run;
    let term_1 = wait_for_terminal(&runtime, &session, &run_1.run_id).await;
    assert_eq!(term_1.status, RunStatus::Completed, "term_1={term_1:?}");

    let reqs_1 = model.take_requests();
    assert_eq!(reqs_1.len(), 2);
    // System prompt must stay cache-stable (no WORKBENCH_APPS_V1).
    let sys_text = serde_json::to_string(&reqs_1[0].system).unwrap();
    assert!(!sys_text.contains("WORKBENCH_APPS_V1"));
    // User turn hidden InternalContext must contain WORKBENCH_APPS_V1 directory.
    let conv_0 = serde_json::to_string(&reqs_1[0].conversation).unwrap();
    assert!(conv_0.contains("WORKBENCH_APPS_V1"));
    assert!(conv_0.contains("Hibrush 工作台"));
    assert!(conv_0.contains("has_model_context=true"));
    // Tool result on second model call must contain model_context, live DOM snapshot, and materialized screenshot image ref.
    let conv_1 = serde_json::to_string(&reqs_1[1].conversation).unwrap();
    assert!(conv_1.contains("灵感瀑布流"));
    assert!(conv_1.contains("黑白事业愿景板"));
    assert!(conv_1.contains(&format!("{}.png", "a".repeat(64))));
    assert!(conv_1.contains("\\\"screenshot_status\\\":\\\"attached\\\"") || conv_1.contains("\"screenshot_status\":\"attached\""));
    assert!(!conv_1.contains("\"stale\":true"));

    // 3. Refresh to generation=3 + pause sharing (readable=false): must clear old model_context & block DOM inspect.
    runtime
        .sync_session_ui_apps(SyncSessionUiAppsRequest {
            session_id: session.clone(),
            apps: vec![SessionUiAppEntry {
                tab_id: "app:app-1".into(),
                title: "Hibrush 工作台".into(),
                origin: "hibrush".into(),
                plugin_name: Some("hibrush".into()),
                entry_id: Some("hibrush-studio".into()),
                server_key: Some("hibrush-studio".into()),
                tool_instance_id: Some("inst-2".into()),
                active: true,
                readable: false,
                access_mode: UiAppAccessMode::Off,
                is_external: false,
                generation: 3,
                connection_state: SessionUiAppConnectionState::Connected,
            }],
        })
        .await
        .unwrap();

    let run_2 = runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            session_id: session.clone(),
            message: "再看一眼工作台".into(),
            variant: AgentVariant::Build,
            mode: SubmitInputMode::Normal,
            attachment_ids: vec![],
            quotes: vec![],
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .unwrap()
        .run;
    assert_eq!(
        wait_for_terminal(&runtime, &session, &run_2.run_id)
            .await
            .status,
        RunStatus::Completed
    );

    let reqs_2 = model.take_requests();
    let conv_2_after = serde_json::to_string(&reqs_2[1].conversation).unwrap();
    assert!(
        conv_2_after.contains("\\\"status\\\":\\\"unreadable\\\"")
            || conv_2_after.contains("\"status\":\"unreadable\"")
    );

    drop(runtime);
    // Inspect event must have fired ONLY once (blocked when readable=false).
    assert_eq!(responder.await.unwrap(), 1);
}

#[tokio::test]
async fn workbench_act_ui_app_supports_dom_steps_declared_actions_access_modes_and_plan_guardrail() {
    let mut act_dom_call = assistant_tool_call("act-wb-dom", "act_ui_app");
    if let AssistantPart::ToolCall(call) = &mut act_dom_call.parts[0] {
        call.id = agent_types::ToolCallId::new("call-act-dom-1").unwrap();
        call.arguments = json!({
            "tab_id": "app:app-1",
            "snapshot_seq": 1,
            "steps": [
                { "op": "fill", "ref": "e1", "value": "极简咖啡海报" },
                { "op": "click", "ref": "e2" }
            ]
        });
    }
    let mut act_semantic_call = assistant_tool_call("act-wb-action", "act_ui_app");
    if let AssistantPart::ToolCall(call) = &mut act_semantic_call.parts[0] {
        call.id = agent_types::ToolCallId::new("call-act-action-1").unwrap();
        call.arguments = json!({
            "tab_id": "app:app-1",
            "app_action": "fill_prompt",
            "arguments": { "prompt": "赛博朋克咖啡馆", "ratio": "16:9" }
        });
    }
    let mut act_plan_call = assistant_tool_call("act-wb-plan", "act_ui_app");
    if let AssistantPart::ToolCall(call) = &mut act_plan_call.parts[0] {
        call.id = agent_types::ToolCallId::new("call-act-plan-1").unwrap();
        call.arguments = json!({
            "tab_id": "app:app-1",
            "steps": [{ "op": "click", "ref": "e2" }]
        });
    }
    let mut act_readonly_call = assistant_tool_call("act-wb-readonly", "act_ui_app");
    if let AssistantPart::ToolCall(call) = &mut act_readonly_call.parts[0] {
        call.id = agent_types::ToolCallId::new("call-act-ro-1").unwrap();
        call.arguments = json!({
            "tab_id": "app:app-1",
            "steps": [{ "op": "click", "ref": "e2" }]
        });
    }

    let model = Arc::new(ScriptedModelService::new(
        model_capabilities(true),
        8_192,
        [
            ModelScript::Events(message_events(&act_dom_call)),
            ModelScript::Events(message_events(&assistant_text(
                "act-dom-done",
                "已帮你在工作台填入并搜索极简咖啡海报",
            ))),
            ModelScript::Events(message_events(&act_semantic_call)),
            ModelScript::Events(message_events(&assistant_text(
                "act-semantic-done",
                "已通过语义动作预填创作表单",
            ))),
            ModelScript::Events(message_events(&act_plan_call)),
            ModelScript::Events(message_events(&assistant_text(
                "act-plan-done",
                "规划模式下不可直接操作工作台",
            ))),
            ModelScript::Events(message_events(&act_readonly_call)),
            ModelScript::Events(message_events(&assistant_text(
                "act-ro-done",
                "当前工作台处于仅可读模式",
            ))),
        ],
    ));
    let runtime = Arc::new(runtime(model.clone()));
    let session = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .unwrap()
        .session
        .session_id;
    runtime
        .set_session_approval_mode(SetSessionApprovalModeRequest {
            session_id: session.clone(),
            approval_mode: ApprovalMode::Auto,
        })
        .await
        .unwrap();

    runtime
        .sync_session_ui_apps(SyncSessionUiAppsRequest {
            session_id: session.clone(),
            apps: vec![SessionUiAppEntry {
                tab_id: "app:app-1".into(),
                title: "Hibrush 工作台".into(),
                origin: "hibrush".into(),
                plugin_name: Some("hibrush".into()),
                entry_id: Some("hibrush-studio".into()),
                server_key: Some("hibrush-studio".into()),
                tool_instance_id: Some("inst-1".into()),
                active: true,
                readable: true,
                access_mode: UiAppAccessMode::Interactive,
                is_external: false,
                generation: 2,
                connection_state: SessionUiAppConnectionState::Connected,
            }],
        })
        .await
        .unwrap();

    // Register declared semantic actions (stale generation=1 ignored, generation=2 kept).
    runtime
        .register_ui_app_actions(RegisterUiAppActionsRequest {
            session_id: session.clone(),
            tab_id: "app:app-1".into(),
            generation: 1,
            actions: vec![UiAppDeclaredAction {
                name: "stale_action".into(),
                description: "stale".into(),
                input_schema: None,
                destructive: false,
            }],
        })
        .await
        .unwrap();
    runtime
        .register_ui_app_actions(RegisterUiAppActionsRequest {
            session_id: session.clone(),
            tab_id: "app:app-1".into(),
            generation: 2,
            actions: vec![
                UiAppDeclaredAction {
                    name: "fill_prompt".into(),
                    description: "预填生图提示词和比例".into(),
                    input_schema: None,
                    destructive: false,
                },
                UiAppDeclaredAction {
                    name: "reset_all".into(),
                    description: "清空当前全部画布内容".into(),
                    input_schema: None,
                    destructive: true,
                },
            ],
        })
        .await
        .unwrap();

    let mut events = runtime.subscribe_event_envelopes();
    let rt_weak = Arc::downgrade(&runtime);
    let responder = tokio::spawn(async move {
        let mut act_count = 0usize;
        while let Ok(envelope) = events.recv().await {
            if let RuntimeEvent::UiAppActRequested {
                request_id,
                tab_id,
                expected_generation,
                action,
                focus_tab,
                ..
            } = envelope.event
            {
                act_count += 1;
                assert_eq!(tab_id, "app:app-1");
                assert_eq!(expected_generation, 2);
                assert_eq!(focus_tab, Some(true));
                let Some(rt) = rt_weak.upgrade() else { break };
                match action {
                    UiAppActPayload::Dom { snapshot_seq, steps } => {
                        assert_eq!(snapshot_seq, Some(1));
                        assert_eq!(steps.len(), 2);
                        rt.respond_ui_app_act(RespondUiAppActRequest {
                            request_id,
                            status: UiAppActStatus::Ok,
                            step_results: Some(vec![
                                UiAppActStepResult {
                                    index: 0,
                                    op: "fill".into(),
                                    ref_id: Some("e1".into()),
                                    ok: true,
                                    summary: Some("filled 搜索".into()),
                                    error: None,
                                },
                                UiAppActStepResult {
                                    index: 1,
                                    op: "click".into(),
                                    ref_id: Some("e2".into()),
                                    ok: true,
                                    summary: Some("clicked 搜索按钮".into()),
                                    error: None,
                                },
                            ]),
                            action_result: None,
                            snapshot: Some(UiAppDomSnapshot {
                                captured_at_ms: 1_700_000_001_000,
                                snapshot_seq: 2,
                                loading: false,
                                active_tabs: vec!["灵感瀑布流".into()],
                                headings: vec!["极简咖啡海报 搜索结果".into()],
                                forms: vec![],
                                visible_items: vec![],
                                interactive_elements: vec![],
                                summary_text: "极简咖啡海报 搜索结果".into(),
                                truncated: false,
                            }),
                            error: None,
                        })
                        .await
                        .unwrap();
                    }
                    UiAppActPayload::AppAction { name, arguments } => {
                        assert_eq!(name, "fill_prompt");
                        assert_eq!(arguments.get("ratio"), Some(&json!("16:9")));
                        rt.respond_ui_app_act(RespondUiAppActRequest {
                            request_id,
                            status: UiAppActStatus::Ok,
                            step_results: None,
                            action_result: Some(
                                [("filled".into(), json!(true))].into_iter().collect(),
                            ),
                            snapshot: None,
                            error: None,
                        })
                        .await
                        .unwrap();
                    }
                }
            }
        }
        act_count
    });

    // Run 1: DOM batch act succeeds and returns post-action snapshot.
    let run_1 = runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            session_id: session.clone(),
            message: "帮我在右侧搜一下极简咖啡海报".into(),
            variant: AgentVariant::Build,
            mode: SubmitInputMode::Normal,
            attachment_ids: vec![],
            quotes: vec![],
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .unwrap()
        .run;
    let term_1 = wait_for_terminal(&runtime, &session, &run_1.run_id).await;
    assert_eq!(term_1.status, RunStatus::Completed, "term_1={term_1:?}");
    let reqs_1 = model.take_requests();
    let dir_text = serde_json::to_string(&reqs_1[0].conversation).unwrap();
    assert!(dir_text.contains("access=interactive"));
    assert!(dir_text.contains("fill_prompt"));
    assert!(dir_text.contains("reset_all(destructive)"));
    assert!(!dir_text.contains("stale_action"));
    let after_dom = serde_json::to_string(&reqs_1[1].conversation).unwrap();
    assert!(
        after_dom.contains("极简咖啡海报 搜索结果"),
        "unexpected after_dom: {after_dom}"
    );

    // Run 2: Semantic app_action succeeds.
    let run_2 = runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            session_id: session.clone(),
            message: "预填 16:9 赛博朋克咖啡馆".into(),
            variant: AgentVariant::Build,
            mode: SubmitInputMode::Normal,
            attachment_ids: vec![],
            quotes: vec![],
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .unwrap()
        .run;
    assert_eq!(
        wait_for_terminal(&runtime, &session, &run_2.run_id)
            .await
            .status,
        RunStatus::Completed
    );
    let reqs_2 = model.take_requests();
    let after_semantic = serde_json::to_string(&reqs_2[1].conversation).unwrap();
    assert!(after_semantic.contains("\\\"filled\\\":true") || after_semantic.contains("\"filled\":true"));

    // Run 3: Plan variant is strictly denied by authorizer (never emits UiAppActRequested).
    let run_3 = runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            session_id: session.clone(),
            message: "在规划模式下点一下工作台".into(),
            variant: AgentVariant::Plan,
            mode: SubmitInputMode::Normal,
            attachment_ids: vec![],
            quotes: vec![],
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .unwrap()
        .run;
    assert_eq!(
        wait_for_terminal(&runtime, &session, &run_3.run_id)
            .await
            .status,
        RunStatus::Completed
    );
    let reqs_3 = model.take_requests();
    let after_plan = serde_json::to_string(&reqs_3[1].conversation).unwrap();
    assert!(after_plan.contains("Plan cannot operate workbench apps"));

    // Run 4: Switching tab to ReadOnly blocks act_ui_app cleanly without emitting event.
    runtime
        .sync_session_ui_apps(SyncSessionUiAppsRequest {
            session_id: session.clone(),
            apps: vec![SessionUiAppEntry {
                tab_id: "app:app-1".into(),
                title: "Hibrush 工作台".into(),
                origin: "hibrush".into(),
                plugin_name: Some("hibrush".into()),
                entry_id: Some("hibrush-studio".into()),
                server_key: Some("hibrush-studio".into()),
                tool_instance_id: Some("inst-1".into()),
                active: true,
                readable: true,
                access_mode: UiAppAccessMode::ReadOnly,
                is_external: false,
                generation: 2,
                connection_state: SessionUiAppConnectionState::Connected,
            }],
        })
        .await
        .unwrap();

    let run_4 = runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            session_id: session.clone(),
            message: "再点一下工作台".into(),
            variant: AgentVariant::Build,
            mode: SubmitInputMode::Normal,
            attachment_ids: vec![],
            quotes: vec![],
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .unwrap()
        .run;
    assert_eq!(
        wait_for_terminal(&runtime, &session, &run_4.run_id)
            .await
            .status,
        RunStatus::Completed
    );
    let reqs_4 = model.take_requests();
    let after_ro = serde_json::to_string(&reqs_4[1].conversation).unwrap();
    assert!(after_ro.contains("\\\"status\\\":\\\"read_only\\\"") || after_ro.contains("\"status\":\"read_only\""));

    drop(runtime);
    // Only Run 1 (DOM) and Run 2 (semantic) should have emitted UiAppActRequested.
    assert_eq!(responder.await.unwrap(), 2);
}

#[tokio::test]
async fn open_ui_app_emits_event_and_validates_target_and_arguments() {
    let mut auto_select_call = assistant_tool_call("open-app-auto", "open_ui_app");
    if let AssistantPart::ToolCall(call) = &mut auto_select_call.parts[0] {
        call.id = agent_types::ToolCallId::new("call-open-1").unwrap();
        call.arguments = json!({
            "plugin": "ui-fixture",
            "arguments": {"count": 2},
            "instance_key": "main"
        });
    }
    let mut reject_card_call = assistant_tool_call("open-card-as-app", "open_ui_app");
    if let AssistantPart::ToolCall(call) = &mut reject_card_call.parts[0] {
        call.id = agent_types::ToolCallId::new("call-open-2").unwrap();
        call.arguments = json!({
            "plugin": "ui-fixture",
            "entry": "counter",
            "arguments": {"count": 1}
        });
    }
    let mut reject_bad_args = assistant_tool_call("open-app-bad-args", "open_ui_app");
    if let AssistantPart::ToolCall(call) = &mut reject_bad_args.parts[0] {
        call.id = agent_types::ToolCallId::new("call-open-3").unwrap();
        call.arguments = json!({
            "plugin": "ui-fixture",
            "entry": "counter-app",
            "arguments": {"count": "not-an-integer"}
        });
    }
    let model = Arc::new(ScriptedModelService::new(
        model_capabilities(true),
        8192,
        [
            ModelScript::Events(message_events(&auto_select_call)),
            ModelScript::Events(message_events(&reject_card_call)),
            ModelScript::Events(message_events(&reject_bad_args)),
            ModelScript::Events(message_events(&assistant_text("open-done", "opened"))),
        ],
    ));
    let runtime = runtime(model.clone()).with_plugin_files(Arc::new(UiFiles));
    install(&runtime).await;
    let session = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .unwrap()
        .session
        .session_id;
    let mut events = runtime.subscribe_event_envelopes();
    let collector = tokio::spawn(async move {
        let mut collected = Vec::new();
        while let Ok(envelope) = events.recv().await {
            if let RuntimeEvent::UiAppOpenRequested {
                session_id,
                target,
                arguments,
                instance_key,
            } = envelope.event
            {
                collected.push((session_id, target, arguments, instance_key));
            }
        }
        collected
    });
    let input = SubmitInputRequest {
        delivery: Default::default(),
        session_id: session.clone(),
        message: "打开工作台".into(),
        variant: AgentVariant::Build,
        mode: SubmitInputMode::Normal,
        attachment_ids: vec![],
        quotes: vec![],
        skill_name: None,
        mcp_server_key: None,
        idempotency_key: None,
    };
    let run = runtime.submit_started_input(input).await.unwrap().run;
    let terminal = wait_for_terminal(&runtime, &session, &run.run_id).await;
    assert_eq!(terminal.status, RunStatus::Completed);

    let requests = model.take_requests();
    assert_eq!(requests.len(), 4);
    let after_auto = serde_json::to_string(&requests[1]).unwrap();
    assert!(
        after_auto.contains("counter-app"),
        "after_auto: {after_auto}"
    );
    assert!(after_auto.contains("opened"), "after_auto: {after_auto}");
    let after_card_reject = serde_json::to_string(&requests[2]).unwrap();
    assert!(
        after_card_reject.contains("not a UI app"),
        "after_card_reject: {after_card_reject}"
    );
    let after_bad_args = serde_json::to_string(&requests[3]).unwrap();
    assert!(
        after_bad_args.contains("do not match entry schema"),
        "after_bad_args: {after_bad_args}"
    );

    drop(runtime);
    let open_events = collector.await.unwrap();
    assert_eq!(
        open_events.len(),
        1,
        "only the valid open_ui_app call should emit UiAppOpenRequested"
    );
    assert_eq!(open_events[0].0, session);
    assert_eq!(
        open_events[0].1,
        UiAppTarget::Plugin {
            name: "ui-fixture".into(),
            entry_id: "counter-app".into(),
        }
    );
    assert_eq!(open_events[0].2.get("count"), Some(&json!(2)));
    assert_eq!(open_events[0].3.as_deref(), Some("main"));
}

#[tokio::test]
async fn execute_plugin_reception_runs_multiple_turns_in_hidden_sandbox_and_cleans_up() {
    let model = Arc::new(ScriptedModelService::new(
        model_capabilities(true),
        8192,
        [
            ModelScript::Events(message_events(&assistant_text(
                "rcpt-1",
                "<rationale>已检索产品知识库，X200 起订量 50 台</rationale>\n<reply>您好！X200 的起订量（MOQ）是 50 台。</reply>",
            ))),
            ModelScript::Events(message_events(&assistant_text(
                "rcpt-2",
                "<rationale>标准交期 7 个工作日</rationale>\n<reply>现货标准交期为 7 个工作日。</reply>",
            ))),
        ],
    ));
    let runtime = runtime(model.clone()).with_plugin_files(Arc::new(UiFiles));
    install(&runtime).await;

    let reply_1 = runtime
        .execute_plugin_reception(
            "ui-fixture",
            crate::PluginReceptionRequest {
                target: crate::PluginReceptionTarget::Default,
                channel_label: "WhatsApp".into(),
                account_label: "Luke (+8615927000944)".into(),
                customer_name: "vinson".into(),
                customer_id: "8615888070196@s.whatsapp.net".into(),
                business_rules: "报价不确定时请先登记".into(),
                history: vec![],
                incoming_text: "请问 X200 型号起订量是多少？".into(),
            },
            tokio_util::sync::CancellationToken::new(),
        )
        .await
        .expect("first reception turn must succeed without materialization conflict");
    assert_eq!(reply_1.reply_text, "您好！X200 的起订量（MOQ）是 50 台。");
    assert_eq!(reply_1.rationale, "已检索产品知识库，X200 起订量 50 台");
    assert_eq!(reply_1.responder_label, "EZ 助手");

    let reply_2 = runtime
        .execute_plugin_reception(
            "ui-fixture",
            crate::PluginReceptionRequest {
                target: crate::PluginReceptionTarget::Default,
                channel_label: "WhatsApp".into(),
                account_label: "Luke (+8615927000944)".into(),
                customer_name: "vinson".into(),
                customer_id: "8615888070196@s.whatsapp.net".into(),
                business_rules: String::new(),
                history: vec![],
                incoming_text: "交期需要几天？".into(),
            },
            tokio_util::sync::CancellationToken::new(),
        )
        .await
        .expect("second reception turn must succeed without materialization conflict");
    assert_eq!(reply_2.reply_text, "现货标准交期为 7 个工作日。");

    // Verify sandbox stripped contact-unsafe tools and calling plugin's own UI card tools
    let requests = model.take_requests();
    assert_eq!(requests.len(), 2);
    let exposed_tools: Vec<&str> = requests[0].tools.iter().map(|d| d.name.as_str()).collect();
    assert!(!exposed_tools.contains(&"publish_card"));
    assert!(!exposed_tools.contains(&"open_ui_app"));
    assert!(!exposed_tools.contains(&"read_ui_app_context"));
    assert!(!exposed_tools.contains(&"act_ui_app"));
    assert!(!exposed_tools.contains(&"bash"));
    assert!(!exposed_tools.contains(&"read_file"));

    // Verify ephemeral reception sessions never appear in user's session list
    let sessions = runtime
        .list_sessions(Default::default())
        .await
        .expect("list_sessions");
    assert!(
        sessions.sessions.is_empty(),
        "reception sessions must not pollute user session list: {:?}",
        sessions.sessions
    );
}
