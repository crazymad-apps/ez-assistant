//! v0.37.1 助理调试视图：图谱、调试口径读取、内部内容与清空。
use super::contact_confirmations::{
    DynamicModel, SeenModelRequests, in_work_result, no_reply_events, runtime_with_ttl,
    setup_assistant_and_channel, tool_call_events, wait_for, work_result_events,
};
use super::*;
use assistant_protocol::{
    AssistantChannelReception, AssistantChatInputPart, AssistantConfirmationAction,
    AssistantDebugGraph, AssistantDebugReadRequest, AssistantDebugReadResult,
    AssistantDebugSessionKind, AssistantReceptionMode, ClearSessionRequest, ConversationItem,
    ConversationOwner, GetAssistantDebugGraphRequest, ListAssistantConfirmationsRequest,
    ListConversationPageRequest, ResolveAssistantConfirmationRequest,
};

const ASK: &str = "请整理报价表";
const TASK: &str = "TASK-整理报价表";
const RESULT: &str = "RESULT-报价表已整理";

fn is_reception(tools: &[String]) -> bool {
    tools.iter().any(|t| t == "send_to_work_session")
        && tools.iter().any(|t| t == "delegate_to_owner_assistant")
}

fn is_work(tools: &[String]) -> bool {
    tools.iter().any(|t| t == "ask_user") && !tools.iter().any(|t| t == "publish_message")
}

fn work_session_id(text: &str) -> Option<String> {
    let start = text.find("work_")?;
    Some(
        text[start..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .collect(),
    )
}

fn responder(idx: usize, tools: &[String], last: &str) -> Vec<agent_model::ModelEvent> {
    if is_reception(tools) {
        if last.contains(ASK) {
            return tool_call_events(
                &format!("create-{idx}"),
                "create_work_session",
                json!({"title": "整理报价"}),
            );
        }
        if !last.contains("Work session ")
            && !last.contains("\"accepted\"")
            && !last.contains("already_accepted")
            && let Some(id) = work_session_id(last)
        {
            return tool_call_events(
                &format!("send-{idx}"),
                "send_to_work_session",
                json!({"session_id": id, "message": TASK}),
            );
        }
    }
    if is_work(tools) && (last.contains(TASK) || in_work_result(last)) {
        return work_result_events(idx, last, RESULT);
    }
    no_reply_events(&format!("other-{idx}"))
}

async fn graph(
    runtime: &Arc<AssistantRuntime>,
    assistant_id: &assistant_protocol::AssistantId,
) -> AssistantDebugGraph {
    runtime
        .get_assistant_debug_graph(GetAssistantDebugGraphRequest {
            assistant_id: assistant_id.clone(),
        })
        .await
        .expect("debug graph")
}

fn session_of(graph: &AssistantDebugGraph, kind: AssistantDebugSessionKind) -> SessionId {
    graph
        .sessions
        .iter()
        .find(|session| session.kind == kind)
        .unwrap_or_else(|| panic!("graph has a {kind:?} session"))
        .summary
        .session_id
        .clone()
}

async fn debug_page(
    runtime: &Arc<AssistantRuntime>,
    session_id: &SessionId,
) -> Vec<ConversationItem> {
    let AssistantDebugReadResult::ConversationPage(page) = runtime
        .assistant_debug_read(AssistantDebugReadRequest::ConversationPage(
            ListConversationPageRequest {
                owner: ConversationOwner::MainSession {
                    session_id: session_id.clone(),
                },
                cursor: None,
                turn_limit: None,
            },
        ))
        .await
        .expect("debug conversation page")
    else {
        panic!("conversation page result");
    };
    page.snapshot.value.items
}

/// 等到会话空闲，返回当前正文代次。
async fn wait_idle(runtime: &Arc<AssistantRuntime>, session_id: &SessionId) -> u64 {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let AssistantDebugReadResult::SessionView(view) = runtime
            .assistant_debug_read(AssistantDebugReadRequest::SessionView(
                GetSessionViewRequest {
                    session_id: session_id.clone(),
                },
            ))
            .await
            .expect("debug session view")
        else {
            panic!("session view result");
        };
        let view = &view.snapshot.value;
        if view.active_run.is_none() && view.queue.items.is_empty() {
            return view.conversation_generation;
        }
        assert!(tokio::time::Instant::now() < deadline, "session stays busy");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn debug_reads_hidden_sessions_with_internal_content_and_clears_them() {
    let seen: SeenModelRequests = Arc::new(Mutex::new(Vec::new()));
    let model = Arc::new(DynamicModel {
        capabilities: model_capabilities(true),
        seen: seen.clone(),
        responder: Arc::new(responder),
    });
    let runtime = runtime_with_ttl(model, Duration::from_secs(60));
    let (assistant_id, channel_id) = setup_assistant_and_channel(
        &runtime,
        AssistantChannelReception {
            enabled: true,
            mode: AssistantReceptionMode::Delegate,
            confirm_delegation: false,
            confirm_delivery: true,
            ..Default::default()
        },
    )
    .await;
    runtime
        .accept_channel_message(crate::ChannelInbound {
            channel_id,
            remote_message_id: "m-ask".into(),
            sender_account: "staff-zhang".into(),
            sender_name: "张三".into(),
            group_account: None,
            parts: vec![AssistantChatInputPart::Text { text: ASK.into() }],
            quote: None,
        })
        .await
        .expect("accept contact message");
    // 关卡二把工作汇报扣下，等主人确认。
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let confirmation = loop {
        let pending = runtime
            .list_assistant_confirmations(ListAssistantConfirmationsRequest {
                assistant_id: assistant_id.clone(),
            })
            .await
            .expect("list confirmations")
            .confirmations;
        if let Some(found) = pending.into_iter().next() {
            break found;
        }
        assert!(tokio::time::Instant::now() < deadline, "no confirmation");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };

    let graph = graph(&runtime, &assistant_id).await;
    assert_eq!(graph.contacts.len(), 1);
    let contact_id = graph.contacts[0].contact.contact_id.clone();
    let reception = session_of(&graph, AssistantDebugSessionKind::Reception);
    let work = session_of(&graph, AssistantDebugSessionKind::Work);
    for session in &graph.sessions {
        let expected =
            (session.kind != AssistantDebugSessionKind::Controller).then(|| contact_id.clone());
        assert_eq!(session.contact_id, expected, "{:?}", session.kind);
    }
    let clear = |session_id: &SessionId, generation: u64| ClearSessionRequest {
        session_id: session_id.clone(),
        operation_id: assistant_protocol::IdempotencyKey::new(format!("clear-{session_id}"))
            .unwrap(),
        expected_generation: generation,
    };
    assert_eq!(graph.contacts[0].pending_confirmation_count, 1);

    // 有待确认事项时，即使分身空闲也不能清空。
    let generation = wait_idle(&runtime, &reception).await;
    assert!(matches!(
        runtime
            .clear_assistant_debug_session(clear(&reception, generation))
            .await,
        Err(RuntimeError::SessionNotIdle { .. })
    ));

    // 放行后汇报以隐藏消息进入分身会话。
    runtime
        .resolve_assistant_confirmation(ResolveAssistantConfirmationRequest {
            confirmation_id: confirmation.confirmation_id,
            action: AssistantConfirmationAction::Send { text: None },
        })
        .await
        .expect("release report");
    wait_for("released report reached the reception", || {
        seen.lock()
            .unwrap()
            .iter()
            .any(|(tools, last)| is_reception(tools) && last.contains(RESULT))
            .then_some(())
    })
    .await;
    wait_idle(&runtime, &reception).await;
    wait_idle(&runtime, &work).await;

    // 通用读取与清空仍把工作会话和分身会话当作不存在。
    for hidden in [&reception, &work] {
        assert!(matches!(
            runtime
                .get_session_view(GetSessionViewRequest {
                    session_id: hidden.clone(),
                })
                .await,
            Err(RuntimeError::SessionNotFound { .. })
        ));
        assert!(matches!(
            runtime.clear_session(clear(hidden, 0)).await,
            Err(RuntimeError::SessionNotFound { .. })
        ));
    }

    // 调试读取包含以隐藏消息注入的工作汇报。
    let items = debug_page(&runtime, &reception).await;
    let hidden_id = items
        .iter()
        .find_map(|item| match item {
            ConversationItem::InternalContext { message_id, parts }
                if parts.iter().any(|part| part.text.contains(RESULT)) =>
            {
                Some(message_id.clone())
            }
            _ => None,
        })
        .expect("released report is internal content");

    // 隐藏消息可作为定位锚点（来往记录跳转到目标消息）；页内包含该消息。
    let AssistantDebugReadResult::PageAroundMessage(around) = runtime
        .assistant_debug_read(AssistantDebugReadRequest::PageAroundMessage(
            assistant_protocol::GetConversationPageAroundMessageRequest {
                owner: ConversationOwner::MainSession {
                    session_id: reception.clone(),
                },
                message_id: hidden_id.clone(),
                turn_limit: Some(1),
            },
        ))
        .await
        .expect("debug page around hidden message")
    else {
        panic!("page around message result");
    };
    assert!(around.snapshot.value.items.iter().any(|item| matches!(
        item,
        ConversationItem::InternalContext { message_id, .. } if *message_id == hidden_id
    )));

    // 不属于助理的会话在调试口径下不存在。
    let plain = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .expect("plain session");
    assert!(matches!(
        runtime
            .assistant_debug_read(AssistantDebugReadRequest::SessionView(
                GetSessionViewRequest {
                    session_id: plain.session.session_id.clone(),
                },
            ))
            .await,
        Err(RuntimeError::SessionNotFound { .. })
    ));
    assert!(matches!(
        runtime
            .clear_assistant_debug_session(clear(&plain.session.session_id, 0))
            .await,
        Err(RuntimeError::SessionNotFound { .. })
    ));

    // 调试清空：工作会话与分身会话都清成空会话，助理图谱关系保留。
    for session_id in [&work, &reception] {
        let generation = wait_idle(&runtime, session_id).await;
        runtime
            .clear_assistant_debug_session(clear(session_id, generation))
            .await
            .expect("debug clear");
        assert!(debug_page(&runtime, session_id).await.is_empty());
    }
    let after = runtime
        .get_assistant_debug_graph(GetAssistantDebugGraphRequest {
            assistant_id: assistant_id.clone(),
        })
        .await
        .expect("debug graph after clear");
    assert!(after.sessions.iter().any(|s| s.summary.session_id == work));
    assert!(
        after
            .sessions
            .iter()
            .any(|s| s.summary.session_id == reception)
    );
}
