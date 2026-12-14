//! 派给工作会话的任务在认领时开始或恢复 Goal，续跑中收到主控的新任务先让出（v0.37.1 F02 M1）；
//! 工作会话用交付工具交回结果，没有交付时主控只收到结束通知（M2）。
use std::sync::atomic::{AtomicBool, Ordering};

use super::contact_confirmations::{
    DynamicModel, SeenModelRequests, WORK_FINAL_REPLY, in_work_result, no_reply_events,
    runtime_with_ttl, setup_assistant_and_channel, tool_call_events, wait_for, work_result_events,
};
use super::*;
use assistant_protocol::{
    AssistantChannelReception, AssistantChatInputPart, AssistantReceptionMode,
};

const ASK: &str = "请整理报价表";
const FIRST: &str = "TASK-ONE-整理报价表";
const SECOND: &str = "TASK-TWO-补充第四季度";
const DONE: &str = "goal-done-";
const BLOCKED: &str = "goal-blocked-";

#[derive(Clone, Copy, PartialEq)]
enum Scenario {
    /// 第一项任务完成后再派第二项：替换已完成的 Goal。
    AfterComplete,
    /// 第一项任务受阻后再派第二项：恢复同一 Goal。
    AfterBlocked,
    /// 第一项任务还在续跑时派第二项：让出后恢复同一 Goal。
    WhileRunning,
}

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

fn send(idx: usize, id: &str, message: &str) -> Vec<agent_model::ModelEvent> {
    tool_call_events(
        &format!("send-{idx}"),
        "send_to_work_session",
        json!({"session_id": id, "message": message}),
    )
}

fn update_goal(idx: usize, prefix: &str, status: &str) -> Vec<agent_model::ModelEvent> {
    tool_call_events(
        &format!("{prefix}{idx}"),
        "update_goal",
        json!({"status": status, "summary": status}),
    )
}

fn model(scenario: Scenario, seen: SeenModelRequests) -> Arc<DynamicModel> {
    let work_id = Arc::new(Mutex::new(None::<String>));
    let second_sent = Arc::new(AtomicBool::new(false));
    Arc::new(DynamicModel {
        capabilities: model_capabilities(true),
        seen,
        responder: Arc::new(move |idx, tools, last| {
            if is_reception(tools) {
                if last.contains(ASK) {
                    return tool_call_events(
                        &format!("create-{idx}"),
                        "create_work_session",
                        json!({"title": "整理报价"}),
                    );
                }
                let mut known = work_id.lock().expect("work id");
                if known.is_none() {
                    *known = work_session_id(last);
                    if let Some(id) = known.as_deref() {
                        return send(idx, id, FIRST);
                    }
                }
                let id = known.clone().expect("work session created");
                let ready = match scenario {
                    Scenario::WhileRunning => last.contains("\"accepted\""),
                    Scenario::AfterComplete | Scenario::AfterBlocked => {
                        last.contains("Work session ")
                    }
                };
                if ready && !second_sent.swap(true, Ordering::SeqCst) {
                    return send(idx, &id, SECOND);
                }
                return no_reply_events(&format!("reception-{idx}"));
            }
            if is_work(tools) {
                if last.contains(DONE) || last.contains(BLOCKED) {
                    return message_events(&assistant_text(&format!("work-{idx}"), "ok"));
                }
                if last.contains(SECOND) {
                    return update_goal(idx, DONE, "complete");
                }
                return match scenario {
                    Scenario::AfterComplete => update_goal(idx, DONE, "complete"),
                    Scenario::AfterBlocked => update_goal(idx, BLOCKED, "blocked"),
                    // 第一项任务一直未完成，Goal 持续续跑，直到让出给第二项任务。
                    Scenario::WhileRunning => {
                        message_events(&assistant_text(&format!("work-{idx}"), "working"))
                    }
                };
            }
            no_reply_events(&format!("other-{idx}"))
        }),
    })
}

/// 取出工作会话某次请求里 Goal 开始或恢复上下文中的 Goal 编号。
fn goal_id_in(text: &str) -> Option<String> {
    let start = text.find("goal_id")?;
    let rest = &text[start + "goal_id".len()..];
    let from = rest.find("g_")?;
    Some(
        rest[from..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .collect(),
    )
}

/// 跑完一个场景，返回两项任务各自所在的 Goal 编号，以及工作会话的模型调用次数。
async fn run(scenario: Scenario) -> (String, String, usize, SeenModelRequests) {
    let seen: SeenModelRequests = Arc::new(Mutex::new(Vec::new()));
    let runtime = runtime_with_ttl(model(scenario, seen.clone()), Duration::from_secs(60));
    let (_, channel_id) = setup_assistant_and_channel(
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
    let goal_of = |task: &str| {
        seen.lock()
            .expect("seen")
            .iter()
            .find(|(tools, text)| is_work(tools) && text.contains(task))
            .and_then(|(_, text)| goal_id_in(text))
    };
    // 第二项任务完成 Goal 后，接待聊天收到汇报。
    wait_for("second task reported", || {
        let reported = seen.lock().expect("seen").iter().any(|(tools, text)| {
            is_reception(tools)
                && text.contains("Work session ")
                && text.contains("state=completed")
        });
        (reported && goal_of(SECOND).is_some()).then_some(())
    })
    .await;
    let first = goal_of(FIRST).expect("first task runs as a Goal");
    let second = goal_of(SECOND).expect("second task runs as a Goal");
    let work_calls = seen
        .lock()
        .expect("seen")
        .iter()
        .filter(|(tools, _)| is_work(tools))
        .count();
    (first, second, work_calls, seen)
}

#[tokio::test]
async fn work_task_starts_a_goal_and_a_later_task_starts_a_new_one() {
    let (first, second, _, _) = run(Scenario::AfterComplete).await;
    assert_ne!(first, second, "a task after completion starts a new Goal");
}

#[tokio::test]
async fn work_task_resumes_a_blocked_goal() {
    let (first, second, _, seen) = run(Scenario::AfterBlocked).await;
    assert_eq!(first, second, "the blocked Goal resumes");
    // 受阻且没有交付时，分身只收到结束通知，不含工作会话的最终回复。
    let reports = reception_reports(&seen);
    assert!(
        reports
            .iter()
            .any(|r| r.contains("Work session notice") && r.contains("blocked")),
        "{reports:?}"
    );
    assert!(reports.iter().all(|r| !r.contains("Delivery:")));
}

#[tokio::test]
async fn running_goal_yields_to_a_new_controller_task_and_resumes() {
    let (first, second, work_calls, _) = run(Scenario::WhileRunning).await;
    assert_eq!(first, second, "the running Goal resumes with the new task");
    // 让出发生在续跑预算（20 次）用尽之前。
    assert!(work_calls < 20, "{work_calls}");
}

/// 分身收到的工作汇报正文。
fn reception_reports(seen: &SeenModelRequests) -> Vec<String> {
    seen.lock()
        .expect("seen")
        .iter()
        .filter(|(tools, text)| is_reception(tools) && text.contains("Work session "))
        .map(|(_, text)| text.clone())
        .collect()
}

#[tokio::test]
async fn work_session_delivers_its_result_and_keeps_the_final_reply() {
    const RESULT: &str = "RESULT-报价表已整理";
    let seen: SeenModelRequests = Arc::new(Mutex::new(Vec::new()));
    let work_id = Arc::new(Mutex::new(None::<String>));
    let model = Arc::new(DynamicModel {
        capabilities: model_capabilities(true),
        seen: seen.clone(),
        responder: Arc::new(move |idx, tools, last| {
            if is_reception(tools) {
                if last.contains(ASK) {
                    return tool_call_events(
                        &format!("create-{idx}"),
                        "create_work_session",
                        json!({"title": "整理报价"}),
                    );
                }
                let mut known = work_id.lock().expect("work id");
                if known.is_none() {
                    *known = work_session_id(last);
                    if let Some(id) = known.as_deref() {
                        return send(idx, id, FIRST);
                    }
                }
                return no_reply_events(&format!("reception-{idx}"));
            }
            if is_work(tools) && (last.contains(FIRST) || in_work_result(last)) {
                return work_result_events(idx, last, RESULT);
            }
            no_reply_events(&format!("other-{idx}"))
        }),
    });
    let runtime = runtime_with_ttl(model, Duration::from_secs(60));
    let (_, channel_id) = setup_assistant_and_channel(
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
    wait_for("delivery reached the reception", || {
        reception_reports(&seen)
            .iter()
            .any(|r| r.contains("Work session delivery") && r.contains(RESULT))
            .then_some(())
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let seen_now = seen.lock().expect("seen").clone();
    // 交付并完成 Goal 只送达一次；最终回复不离开工作会话。
    assert_eq!(reception_reports(&seen).len(), 1);
    assert!(
        seen_now
            .iter()
            .filter(|(tools, _)| is_reception(tools))
            .all(|(_, text)| !text.contains(WORK_FINAL_REPLY))
    );
    let (work_tools, _) = seen_now
        .iter()
        .find(|(tools, _)| is_work(tools))
        .expect("work session ran");
    assert!(work_tools.iter().any(|t| t == "report_to_controller"));
    assert!(!work_tools.iter().any(|t| t == "declare_artifact"));
    let (reception_tools, _) = seen_now
        .iter()
        .find(|(tools, _)| is_reception(tools))
        .expect("reception ran");
    assert!(!reception_tools.iter().any(|t| t == "delegate_task"));
}

/// 完成 Goal 之后的最后一次模型调用一直不返回，模拟中转只发心跳的卡住请求；
/// 带计数器时改为按空闲超时失败，并记录失败次数。
struct HangsAfterGoal {
    inner: Arc<DynamicModel>,
    fail: Option<Arc<std::sync::atomic::AtomicUsize>>,
}

impl ModelService for HangsAfterGoal {
    fn capabilities(&self) -> &ModelCapabilities {
        self.inner.capabilities()
    }

    fn context_window_tokens(&self) -> u64 {
        self.inner.context_window_tokens()
    }

    fn stream(&self, request: ModelRequest, context: ModelCallContext) -> ModelStreamFuture<'_> {
        let last = request
            .conversation
            .messages
            .last()
            .map(|msg| format!("{msg:?}"))
            .unwrap_or_default();
        if last.contains("finish-goal-")
            && let Some(failures) = &self.fail
        {
            failures.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            return Box::pin(async move {
                Err(agent_model::ModelError::Transport {
                    kind: agent_model::ModelTransportErrorKind::Timeout,
                    message: "model stream idle timeout".into(),
                })
            });
        }
        if last.contains("finish-goal-") {
            return Box::pin(async move {
                Ok(Box::pin(futures_util::stream::pending::<agent_model::ModelEvent>()) as _)
            });
        }
        self.inner.stream(request, context)
    }
}

#[tokio::test]
async fn delivery_reaches_the_reception_even_when_the_final_reply_never_returns() {
    const RESULT: &str = "RESULT-交付后最后一步卡住";
    let seen: SeenModelRequests = Arc::new(Mutex::new(Vec::new()));
    let work_id = Arc::new(Mutex::new(None::<String>));
    let inner = Arc::new(DynamicModel {
        capabilities: model_capabilities(true),
        seen: seen.clone(),
        responder: Arc::new(move |idx, tools, last| {
            if is_reception(tools) {
                if last.contains(ASK) {
                    return tool_call_events(
                        &format!("create-{idx}"),
                        "create_work_session",
                        json!({"title": "整理报价"}),
                    );
                }
                let mut known = work_id.lock().expect("work id");
                if known.is_none() {
                    *known = work_session_id(last);
                    if let Some(id) = known.as_deref() {
                        return send(idx, id, FIRST);
                    }
                }
                return no_reply_events(&format!("reception-{idx}"));
            }
            if is_work(tools) && (last.contains(FIRST) || in_work_result(last)) {
                return work_result_events(idx, last, RESULT);
            }
            no_reply_events(&format!("other-{idx}"))
        }),
    });
    let runtime = runtime_with_ttl(
        Arc::new(HangsAfterGoal { inner, fail: None }),
        Duration::from_secs(60),
    );
    let (_, channel_id) = setup_assistant_and_channel(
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
    // 工作会话的 Run 停在最后一次模型调用上，交付仍在调用交付工具时送达接待会话。
    wait_for(
        "delivery reached the reception while the work run hangs",
        || {
            reception_reports(&seen)
                .iter()
                .any(|r| r.contains("Work session delivery") && r.contains(RESULT))
                .then_some(())
        },
    )
    .await;
    assert_eq!(reception_reports(&seen).len(), 1);
}

/// 报告完成后最后一次回复超时失败：Goal 仍按已报告的完成结束，不再续跑，也不重复交付。
#[tokio::test]
async fn final_reply_failure_after_goal_completion_does_not_restart_the_goal() {
    const RESULT: &str = "RESULT-收尾超时";
    let seen: SeenModelRequests = Arc::new(Mutex::new(Vec::new()));
    let work_id = Arc::new(Mutex::new(None::<String>));
    let known_work = work_id.clone();
    let inner = Arc::new(DynamicModel {
        capabilities: model_capabilities(true),
        seen: seen.clone(),
        responder: Arc::new(move |idx, tools, last| {
            if is_reception(tools) {
                if last.contains(ASK) {
                    return tool_call_events(
                        &format!("create-{idx}"),
                        "create_work_session",
                        json!({"title": "整理报价"}),
                    );
                }
                let mut known = work_id.lock().expect("work id");
                if known.is_none() {
                    *known = work_session_id(last);
                    if let Some(id) = known.as_deref() {
                        return send(idx, id, FIRST);
                    }
                }
                return no_reply_events(&format!("reception-{idx}"));
            }
            if is_work(tools) {
                return work_result_events(idx, last, RESULT);
            }
            no_reply_events(&format!("other-{idx}"))
        }),
    });
    let failures = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let runtime = runtime_with_ttl(
        Arc::new(HangsAfterGoal {
            inner,
            fail: Some(failures.clone()),
        }),
        Duration::from_secs(60),
    );
    let (_, channel_id) = setup_assistant_and_channel(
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
    wait_for("the final reply after the Goal failed", || {
        (failures.load(std::sync::atomic::Ordering::SeqCst) > 0).then_some(())
    })
    .await;
    let work_requests = || {
        seen.lock()
            .expect("seen")
            .iter()
            .filter(|(tools, _)| is_work(tools))
            .count()
    };
    let before = work_requests();
    // 默认重试 5 次（间隔 1+2+4+8+16 秒）后 Run 才失败，测试等到重试耗尽之后。
    tokio::time::sleep(Duration::from_secs(35)).await;
    let work = assistant_protocol::SessionId::new(
        known_work
            .lock()
            .expect("work id")
            .clone()
            .expect("work session"),
    )
    .expect("session id");
    let controller = runtime
        .session_loader
        .cached(&work)
        .expect("registry")
        .expect("work session");
    assert!(
        controller.lock_state().expect("state").goal.is_none(),
        "the reported completion ends the Goal"
    );
    assert_eq!(
        work_requests(),
        before,
        "the completed Goal must not continue"
    );
    let reports = reception_reports(&seen);
    assert_eq!(
        reports
            .iter()
            .filter(|r| r.contains("Work session delivery") && r.contains(RESULT))
            .count(),
        1,
        "{reports:?}"
    );
}
