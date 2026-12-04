use super::*;
use assistant_protocol::{
    AssistantChannelPlatform, AssistantChannelReception, AssistantChatInputPart,
    AssistantConfirmationAction, AssistantConfirmationKind, AssistantConfirmationOutcome,
    AssistantReceptionMode, CreateAssistantRequest, DeleteAssistantRequest,
    ListAssistantConfirmationsRequest, PrepareDeleteAssistantRequest,
    ResolveAssistantConfirmationRequest, SecretValue,
};

type SeenModelRequests = Arc<Mutex<Vec<(Vec<String>, String)>>>;
type DynamicResponder =
    Arc<dyn Fn(usize, &[String], &str) -> Vec<agent_model::ModelEvent> + Send + Sync + 'static>;

/// 记录每次模型请求的工具列表与最后一条消息，并按回调动态决定响应，便于单测驱动多会话异步链路。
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

fn runtime_with_ttl(model: Arc<dyn ModelService>, ttl: Duration) -> Arc<AssistantRuntime> {
    let mut registry = ToolRegistry::new();
    registry
        .register(ScriptedTool::succeed(
            "read_file",
            json!({"ok": true}),
            OrderLog::new(),
        ))
        .expect("read_file");
    registry
        .register(ScriptedTool::succeed(
            "shell",
            json!({"ok": true}),
            OrderLog::new(),
        ))
        .expect("shell");
    let runtime = Arc::new(AssistantRuntime::new(
        RuntimeConfig::new(NonZeroUsize::new(64).expect("non-zero"))
            .with_contact_confirmation_ttl(ttl),
        Arc::new(MissingConfigSource),
        Arc::new(StaticModelFactory::new(model)),
        Arc::new(StaticSystemPromptFactory),
        Arc::new(StaticRunToolFactory {
            tools: registry.snapshot(),
        }),
        Arc::new(TestChildWorkspaceFactory::default()),
    ));
    runtime
        .config_registry
        .replace_document_for_test(TEST_CONFIG);
    model_fixture::seed_immediate(&runtime);
    runtime
}

async fn setup_assistant_and_channel(
    runtime: &Arc<AssistantRuntime>,
    reception: AssistantChannelReception,
) -> (
    assistant_protocol::AssistantId,
    assistant_protocol::AssistantChannelId,
) {
    runtime.start_assistant_chat().await.expect("start chat");
    let created = runtime
        .create_assistant(CreateAssistantRequest {
            name: "采购".into(),
            model_selection: None,
            specialist_agents: vec![],
            capabilities: Default::default(),
            idempotency_key: assistant_protocol::IdempotencyKey::new("create-asst").unwrap(),
        })
        .await
        .expect("create assistant");
    let channel = runtime
        .add_assistant_channel(
            created.assistant_id.clone(),
            AssistantChannelPlatform::DingTalk,
            "ding-app".into(),
            SecretValue::new("secret".into()),
        )
        .await
        .expect("add channel");
    runtime
        .bind_channel_owner(channel.channel_id.clone(), "owner-1".into(), "主人".into())
        .await
        .expect("bind owner");
    runtime
        .update_channel_reception(channel.channel_id.clone(), reception)
        .await
        .expect("update reception");
    (created.assistant_id, channel.channel_id)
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

#[tokio::test]
async fn confirmation_single_take_wrong_action_setting_change_and_deletion_cleanup() {
    let seen = Arc::new(Mutex::new(Vec::<(Vec<String>, String)>::new()));
    let model = Arc::new(DynamicModel {
        capabilities: model_capabilities(true),
        seen: seen.clone(),
        responder: Arc::new(|idx, tools, last| {
            // 接待会话首次收到联系人来信：调用 delegate_to_owner_assistant。
            if tools.iter().any(|t| t == "delegate_to_owner_assistant")
                && last.contains("请帮查报价")
            {
                return tool_call_events(
                    &format!("del-{idx}"),
                    "delegate_to_owner_assistant",
                    json!({"message": "张三想查报价"}),
                );
            }
            no_reply_events(&format!("done-{idx}"))
        }),
    });
    let runtime = runtime_with_ttl(model, Duration::from_secs(60));
    let (assistant_id, channel_id) = setup_assistant_and_channel(
        &runtime,
        AssistantChannelReception {
            enabled: true,
            mode: AssistantReceptionMode::Delegate,
            confirm_delegation: true,
            confirm_delivery: true,
            ..Default::default()
        },
    )
    .await;

    runtime
        .accept_channel_message(crate::ChannelInbound {
            channel_id: channel_id.clone(),
            remote_message_id: "m1".into(),
            sender_account: "staff-zhang".into(),
            sender_name: "张三".into(),
            parts: vec![AssistantChatInputPart::Text {
                text: "请帮查报价".into(),
            }],
            quote: None,
        })
        .await
        .expect("accept contact message");

    // 等待待确认事项出现。
    let confirmation = loop {
        let listed = runtime
            .list_assistant_confirmations(ListAssistantConfirmationsRequest {
                assistant_id: assistant_id.clone(),
            })
            .await
            .unwrap();
        if let Some(first) = listed.confirmations.into_iter().next() {
            break first;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(confirmation.kind, AssistantConfirmationKind::Delegation);
    assert_eq!(confirmation.contact_name, "张三");

    // 验证接待会话在转交主控模式下只装配白名单工具（无 shell）。
    let reception_tools = seen
        .lock()
        .unwrap()
        .first()
        .expect("first model request")
        .0
        .clone();
    assert_eq!(
        reception_tools,
        vec![
            "delegate_to_owner_assistant",
            "publish_message",
            "read_file"
        ]
    );

    // 验证 prepare_delete_assistant 统计联系人数与待确认数。
    let prepared = runtime
        .prepare_delete_assistant(PrepareDeleteAssistantRequest {
            assistant_id: assistant_id.clone(),
        })
        .await
        .unwrap();
    assert_eq!(prepared.impact.contact_count, 1);
    assert_eq!(prepared.impact.confirmation_count, 1);

    // 错误动作（对委托调用 Send）返回 InvalidRequest 且不消耗该待确认项。
    let wrong = runtime
        .resolve_assistant_confirmation(ResolveAssistantConfirmationRequest {
            confirmation_id: confirmation.confirmation_id.clone(),
            action: AssistantConfirmationAction::Send {
                text: Some("bad".into()),
            },
        })
        .await;
    assert!(matches!(wrong, Err(RuntimeError::InvalidRequest { .. })));
    assert_eq!(
        runtime
            .list_assistant_confirmations(ListAssistantConfirmationsRequest {
                assistant_id: assistant_id.clone(),
            })
            .await
            .unwrap()
            .confirmations
            .len(),
        1
    );

    // 修改接待设置为关闭 + 仅答复，在途待确认事项仍可正常答复放行（B16）。
    runtime
        .update_channel_reception(
            channel_id.clone(),
            AssistantChannelReception {
                enabled: false,
                mode: AssistantReceptionMode::ReplyOnly,
                confirm_delegation: false,
                confirm_delivery: false,
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let resolved = runtime
        .resolve_assistant_confirmation(ResolveAssistantConfirmationRequest {
            confirmation_id: confirmation.confirmation_id.clone(),
            action: AssistantConfirmationAction::Approve {
                note: Some("预算上限5000".into()),
            },
        })
        .await
        .unwrap();
    assert_eq!(resolved.outcome, AssistantConfirmationOutcome::Forwarded);

    // 重复答复必须返回已处理冲突（B7）。
    let dup = runtime
        .resolve_assistant_confirmation(ResolveAssistantConfirmationRequest {
            confirmation_id: confirmation.confirmation_id.clone(),
            action: AssistantConfirmationAction::Approve { note: None },
        })
        .await;
    assert!(matches!(
        dup,
        Err(RuntimeError::AssistantConfirmationAlreadyResolved)
    ));

    // 主人主控收到委托（含补充说明）且工具集包含 deliver_to_contact 与 list_assistant_contacts；
    // 接待会话收到 approved 回执。
    wait_for("owner delegation and reception receipt", || {
        let log = seen.lock().unwrap();
        let owner_got = log.iter().any(|(tools, text)| {
            tools.iter().any(|t| t == "deliver_to_contact")
                && tools.iter().any(|t| t == "list_assistant_contacts")
                && text.contains("张三想查报价")
                && text.contains("预算上限5000")
        });
        let receipt_got = log.iter().any(|(_, text)| {
            text.contains("contact_confirmation_receipt") && text.contains("approved")
        });
        (owner_got && receipt_got).then_some(())
    })
    .await;

    // 删除助理清理待确认与联系人。
    let deleted = runtime
        .delete_assistant(DeleteAssistantRequest {
            assistant_id: assistant_id.clone(),
            confirmation_token: prepared.confirmation_token,
        })
        .await;
    assert!(deleted.is_ok());
    assert_eq!(
        runtime
            .contact_confirmations
            .count_for_assistant(&assistant_id)
            .unwrap(),
        0
    );
    let _ = runtime.shutdown(ShutdownRuntimeRequest::default()).await;
}

#[tokio::test]
async fn confirmation_expiry_sends_expired_receipt_and_gates_off_send_directly_without_receipt() {
    let seen = Arc::new(Mutex::new(Vec::<(Vec<String>, String)>::new()));
    let model = Arc::new(DynamicModel {
        capabilities: model_capabilities(true),
        seen: seen.clone(),
        responder: Arc::new(|idx, tools, last| {
            if tools.iter().any(|t| t == "delegate_to_owner_assistant")
                && (last.contains("会到期的请求") || last.contains("直达请求"))
            {
                return tool_call_events(
                    &format!("del-{idx}"),
                    "delegate_to_owner_assistant",
                    json!({"message": format!("委托内容-{idx}")}),
                );
            }
            no_reply_events(&format!("done-{idx}"))
        }),
    });
    // 极短有效期测试到期监督任务（B7）。
    let runtime = runtime_with_ttl(model, Duration::from_millis(120));
    let (assistant_id, channel_id) = setup_assistant_and_channel(
        &runtime,
        AssistantChannelReception {
            enabled: true,
            mode: AssistantReceptionMode::Delegate,
            confirm_delegation: true,
            confirm_delivery: true,
            ..Default::default()
        },
    )
    .await;

    runtime
        .accept_channel_message(crate::ChannelInbound {
            channel_id: channel_id.clone(),
            remote_message_id: "m-exp".into(),
            sender_account: "staff-zhang".into(),
            sender_name: "张三".into(),
            parts: vec![AssistantChatInputPart::Text {
                text: "会到期的请求".into(),
            }],
            quote: None,
        })
        .await
        .unwrap();

    // 等待到期回执到达接待会话。
    wait_for("expired confirmation receipt", || {
        let log = seen.lock().unwrap();
        log.iter()
            .any(|(_, text)| {
                text.contains("expired") && text.contains("contact_confirmation_receipt")
            })
            .then_some(())
    })
    .await;
    assert!(
        runtime
            .list_assistant_confirmations(ListAssistantConfirmationsRequest {
                assistant_id: assistant_id.clone(),
            })
            .await
            .unwrap()
            .confirmations
            .is_empty()
    );

    // 关闭关卡一后直接送达，不产生待确认，也不再产生新回执（B6）。
    let receipts_before = seen
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, text)| text.contains("contact_confirmation_receipt"))
        .count();
    runtime
        .update_channel_reception(
            channel_id.clone(),
            AssistantChannelReception {
                enabled: true,
                mode: AssistantReceptionMode::Delegate,
                confirm_delegation: false,
                confirm_delivery: false,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    runtime
        .accept_channel_message(crate::ChannelInbound {
            channel_id,
            remote_message_id: "m-direct".into(),
            sender_account: "staff-zhang".into(),
            sender_name: "张三".into(),
            parts: vec![AssistantChatInputPart::Text {
                text: "直达请求".into(),
            }],
            quote: None,
        })
        .await
        .unwrap();

    wait_for("direct delegation reaching owner controller", || {
        let log = seen.lock().unwrap();
        log.iter()
            .any(|(tools, text)| {
                tools.iter().any(|t| t == "deliver_to_contact") && text.contains("委托内容-")
            })
            .then_some(())
    })
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let receipts_after = seen
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, text)| text.contains("contact_confirmation_receipt"))
        .count();
    assert_eq!(
        receipts_before, receipts_after,
        "direct delegation must not emit confirmation receipt"
    );
    assert!(
        runtime
            .list_assistant_confirmations(ListAssistantConfirmationsRequest { assistant_id })
            .await
            .unwrap()
            .confirmations
            .is_empty()
    );
    let _ = runtime.shutdown(ShutdownRuntimeRequest::default()).await;
}
