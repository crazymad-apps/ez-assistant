//! 委托办理由接待聊天自行安排后台工作：关卡一管任务，关卡二管汇报与提问（v0.36.0 F05 M1）。
use super::contact_confirmations::{
    DynamicModel, SeenModelRequests, in_work_result, no_reply_events, runtime_with_ttl,
    setup_assistant_and_channel, tool_call_events, wait_for, work_result_events,
};
use super::*;
use assistant_protocol::{
    AssistantCapabilities, AssistantChannelReception, AssistantChatInputPart,
    AssistantConfirmationAction, AssistantConfirmationKind, AssistantConfirmationOutcome,
    AssistantConfirmationPurpose, AssistantConfirmationSnapshot, AssistantReceptionMode,
    ListAssistantConfirmationsRequest, ResolveAssistantConfirmationRequest, UpdateAssistantRequest,
};

const ASK: &str = "请整理报价表";
const TASK: &str = "TASK-整理报价表";
const QUESTION: &str = "要哪个季度";
const RESULT: &str = "RESULT-报价表已整理";

fn is_reception(tools: &[String]) -> bool {
    tools.iter().any(|t| t == "send_to_work_session")
        && tools.iter().any(|t| t == "delegate_to_owner_assistant")
}

fn is_work(tools: &[String]) -> bool {
    tools.iter().any(|t| t == "ask_user") && !tools.iter().any(|t| t == "publish_message")
}

fn is_owner_chat(tools: &[String]) -> bool {
    tools.iter().any(|t| t == "deliver_to_contact")
}

/// 从工具结果里取出新建的工作会话编号。
fn work_session_id(text: &str) -> Option<String> {
    let start = text.find("work_")?;
    Some(
        text[start..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .collect(),
    )
}

/// 接待聊天：收到请求后新建工作会话并派工，其余一律不回复。
fn reception_turn(idx: usize, last: &str) -> Vec<agent_model::ModelEvent> {
    if last.contains(ASK) {
        return tool_call_events(
            &format!("create-{idx}"),
            "create_work_session",
            json!({"title": "整理报价"}),
        );
    }
    if !last.contains("Work session ")
        && !last.contains("confirmation receipt")
        && !last.contains("pending_owner_confirmation")
        && !last.contains("already_accepted")
        && !last.contains("\"accepted\"")
        && let Some(id) = work_session_id(last)
    {
        return tool_call_events(
            &format!("send-{idx}"),
            "send_to_work_session",
            json!({"session_id": id, "message": TASK}),
        );
    }
    no_reply_events(&format!("reception-{idx}"))
}

async fn send_ask(
    runtime: &Arc<AssistantRuntime>,
    channel_id: &assistant_protocol::AssistantChannelId,
) {
    runtime
        .accept_channel_message(crate::ChannelInbound {
            channel_id: channel_id.clone(),
            remote_message_id: "m-ask".into(),
            sender_account: "staff-zhang".into(),
            sender_name: "张三".into(),
            group_account: None,
            parts: vec![AssistantChatInputPart::Text { text: ASK.into() }],
            quote: None,
        })
        .await
        .expect("accept contact message");
}

async fn confirmations(
    runtime: &Arc<AssistantRuntime>,
    assistant_id: &assistant_protocol::AssistantId,
) -> Vec<AssistantConfirmationSnapshot> {
    runtime
        .list_assistant_confirmations(ListAssistantConfirmationsRequest {
            assistant_id: assistant_id.clone(),
        })
        .await
        .expect("list confirmations")
        .confirmations
}

async fn wait_confirmation(
    runtime: &Arc<AssistantRuntime>,
    assistant_id: &assistant_protocol::AssistantId,
    purpose: AssistantConfirmationPurpose,
    text: &str,
) -> AssistantConfirmationSnapshot {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(found) = confirmations(runtime, assistant_id)
            .await
            .into_iter()
            .find(|c| c.purpose == Some(purpose) && c.message.contains(text))
        {
            return found;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for confirmation {purpose:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn resolve(
    runtime: &Arc<AssistantRuntime>,
    confirmation: &AssistantConfirmationSnapshot,
    action: AssistantConfirmationAction,
) -> AssistantConfirmationOutcome {
    runtime
        .resolve_assistant_confirmation(ResolveAssistantConfirmationRequest {
            confirmation_id: confirmation.confirmation_id.clone(),
            action,
        })
        .await
        .expect("resolve confirmation")
        .outcome
}

fn requests(seen: &SeenModelRequests, which: fn(&[String]) -> bool) -> Vec<(Vec<String>, String)> {
    seen.lock()
        .unwrap()
        .iter()
        .filter(|(tools, _)| which(tools))
        .cloned()
        .collect()
}

#[tokio::test]
async fn delegated_work_passes_both_gates_and_never_reaches_the_owner_chat() {
    let seen: SeenModelRequests = Arc::new(Mutex::new(Vec::new()));
    let model = Arc::new(DynamicModel {
        capabilities: model_capabilities(true),
        seen: seen.clone(),
        responder: Arc::new(|idx, tools, last| {
            if is_reception(tools) {
                return reception_turn(idx, last);
            }
            if is_work(tools) {
                if last.contains("not confirmed by the owner") || in_work_result(last) {
                    return work_result_events(idx, last, RESULT);
                }
                if last.contains(TASK) {
                    return tool_call_events(
                        &format!("ask-{idx}"),
                        "ask_user",
                        json!({"questions": [{"question": QUESTION}]}),
                    );
                }
            }
            no_reply_events(&format!("other-{idx}"))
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
    send_ask(&runtime, &channel_id).await;

    // 关卡一：任务先等主人确认，工作会话尚未收到。
    let task = wait_confirmation(
        &runtime,
        &assistant_id,
        AssistantConfirmationPurpose::Work,
        TASK,
    )
    .await;
    assert_eq!(task.kind, AssistantConfirmationKind::Delegation);
    assert_eq!(task.contact_name, "张三");
    assert!(requests(&seen, is_work).is_empty());
    let reception_tools = requests(&seen, is_reception)[0].0.clone();
    assert_eq!(
        reception_tools,
        vec![
            "answer_work_session_question",
            "archive_work_session",
            "continue_in_chat",
            "create_work_session",
            "delegate_to_owner_assistant",
            "list_matters",
            "list_work_sessions",
            "manage_contact_schedules",
            "manage_subscriptions",
            "publish_message",
            "read_file",
            "record_matter",
            "request_assistant_memory_change",
            "send_to_work_session",
        ]
    );
    assert_eq!(
        resolve(
            &runtime,
            &task,
            AssistantConfirmationAction::Approve { note: None }
        )
        .await,
        AssistantConfirmationOutcome::Forwarded
    );
    wait_for("approval receipt", || {
        requests(&seen, is_reception)
            .iter()
            .any(|(_, last)| last.contains("sent to your work session"))
            .then_some(())
    })
    .await;

    // 后台工作按助理设置执行：有 Shell，没有接待聊天的工具。
    let work_tools = wait_for("work session ran", || {
        requests(&seen, is_work)
            .first()
            .map(|(tools, _)| tools.clone())
    })
    .await;
    assert!(work_tools.iter().any(|t| t == "shell"), "{work_tools:?}");
    assert!(!work_tools.iter().any(|t| t == "record_matter"));

    // 关卡二：提问先等主人确认；拒绝后工作会话收到“未获确认”并继续。
    let question = wait_confirmation(
        &runtime,
        &assistant_id,
        AssistantConfirmationPurpose::WorkResult,
        QUESTION,
    )
    .await;
    assert_eq!(question.kind, AssistantConfirmationKind::Delivery);
    assert!(
        !requests(&seen, is_reception)
            .iter()
            .any(|(_, last)| last.contains(QUESTION)),
        "question reached the chat before confirmation"
    );
    resolve(
        &runtime,
        &question,
        AssistantConfirmationAction::Reject { reason: None },
    )
    .await;

    // 汇报同样先等确认；放行后才到接待聊天，工作会话不再被唤醒。
    let report = wait_confirmation(
        &runtime,
        &assistant_id,
        AssistantConfirmationPurpose::WorkResult,
        RESULT,
    )
    .await;
    assert!(
        !requests(&seen, is_reception)
            .iter()
            .any(|(_, last)| last.contains(RESULT))
    );
    assert_eq!(
        resolve(
            &runtime,
            &report,
            AssistantConfirmationAction::Send { text: None }
        )
        .await,
        AssistantConfirmationOutcome::Forwarded
    );
    wait_for("report reached the chat", || {
        requests(&seen, is_reception)
            .iter()
            .any(|(_, last)| last.contains(RESULT))
            .then_some(())
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    // 提问一次，未获确认后交付、完成 Goal、最终回复，共四次；放行汇报后不再唤醒。
    assert_eq!(
        requests(&seen, is_work).len(),
        4,
        "work session was woken again"
    );
    assert!(confirmations(&runtime, &assistant_id).await.is_empty());
    assert!(
        !requests(&seen, is_owner_chat)
            .iter()
            .any(|(_, last)| last.contains(TASK) || last.contains(RESULT) || last.contains(ASK)),
        "the owner chat must not receive delegated work"
    );
}

#[tokio::test]
async fn rejected_work_result_reaches_the_chat_as_a_receipt() {
    let seen: SeenModelRequests = Arc::new(Mutex::new(Vec::new()));
    let model = Arc::new(DynamicModel {
        capabilities: model_capabilities(true),
        seen: seen.clone(),
        responder: Arc::new(|idx, tools, last| {
            if is_reception(tools) {
                return reception_turn(idx, last);
            }
            if is_work(tools) && (last.contains(TASK) || in_work_result(last)) {
                return work_result_events(idx, last, RESULT);
            }
            no_reply_events(&format!("other-{idx}"))
        }),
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
    send_ask(&runtime, &channel_id).await;
    let report = wait_confirmation(
        &runtime,
        &assistant_id,
        AssistantConfirmationPurpose::WorkResult,
        RESULT,
    )
    .await;
    resolve(
        &runtime,
        &report,
        AssistantConfirmationAction::Reject {
            reason: Some("数据不对，重做".into()),
        },
    )
    .await;
    let receipt = wait_for("rejection receipt", || {
        requests(&seen, is_reception)
            .into_iter()
            .find(|(_, last)| last.contains("did not approve the result"))
            .map(|(_, last)| last)
    })
    .await;
    assert!(receipt.contains("数据不对，重做"));
    assert!(
        !requests(&seen, is_reception)
            .iter()
            .any(|(_, last)| last.contains(RESULT))
    );
}

#[tokio::test]
async fn gates_off_deliver_directly_and_work_follows_the_assistant_settings() {
    let seen: SeenModelRequests = Arc::new(Mutex::new(Vec::new()));
    let model = Arc::new(DynamicModel {
        capabilities: model_capabilities(true),
        seen: seen.clone(),
        responder: Arc::new(|idx, tools, last| {
            if is_reception(tools) {
                return reception_turn(idx, last);
            }
            if is_work(tools) && (last.contains(TASK) || in_work_result(last)) {
                return work_result_events(idx, last, RESULT);
            }
            no_reply_events(&format!("other-{idx}"))
        }),
    });
    let runtime = runtime_with_ttl(model, Duration::from_secs(60));
    let (assistant_id, channel_id) = setup_assistant_and_channel(
        &runtime,
        AssistantChannelReception {
            enabled: true,
            mode: AssistantReceptionMode::Delegate,
            confirm_delegation: false,
            confirm_delivery: false,
            ..Default::default()
        },
    )
    .await;
    runtime
        .update_assistant(UpdateAssistantRequest {
            work_model_selection: None,
            reasoning_effort: None,
            work_reasoning_effort: None,
            work_instructions: None,
            digest_interval_minutes: None,
            assistant_id: assistant_id.clone(),
            name: None,
            model_selection: None,
            specialist_agents: None,
            capabilities: Some(AssistantCapabilities {
                deny_shell: true,
                ..Default::default()
            }),
            clear_avatar: false,
            notifications_muted: None,
            default_channel: None,
        })
        .await
        .expect("deny shell for the assistant");
    send_ask(&runtime, &channel_id).await;
    wait_for("report reached the chat directly", || {
        requests(&seen, is_reception)
            .iter()
            .any(|(_, last)| last.contains(RESULT))
            .then_some(())
    })
    .await;
    let work_tools = requests(&seen, is_work)[0].0.clone();
    assert!(!work_tools.iter().any(|t| t == "shell"), "{work_tools:?}");
    assert!(confirmations(&runtime, &assistant_id).await.is_empty());
}
