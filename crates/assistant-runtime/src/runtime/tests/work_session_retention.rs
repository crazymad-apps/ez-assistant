//! 工作会话闲置归档与派工恢复（v0.37.2 F04 M2）。
use super::contact_confirmations::{
    DynamicModel, SeenModelRequests, no_reply_events, runtime_with_ttl,
    setup_assistant_and_channel, tool_call_events, wait_for, work_result_events,
};
use super::contact_schedules::message_from;
use super::*;
use assistant_protocol::{
    AssistantChannelId, AssistantChannelReception, AssistantConfirmationAction,
    AssistantConfirmationOutcome, AssistantId, AssistantReceptionMode, FeedbackMode,
    FeedbackRequestSnapshot, FeedbackStatus, ListAssistantConfirmationsRequest,
    ResolveAssistantConfirmationRequest, SessionLifecycle, SessionListFilter, SessionRoleSnapshot,
    SessionSummary,
};

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const ASK: &str = "请整理报价表";
const AGAIN: &str = "请接着上次的报价表修改";
const TASK: &str = "TASK-整理报价表";
const REVISE: &str = "REVISE-修改报价表";
const RESULT: &str = "RESULT-报价表已整理";

fn is_reception(tools: &[String]) -> bool {
    tools.iter().any(|t| t == "delegate_to_owner_assistant")
}

fn is_work(tools: &[String]) -> bool {
    tools.iter().any(|t| t == "report_to_controller")
}

fn work_id(text: &str) -> Option<String> {
    let start = text.find("work_cd_")?;
    Some(
        text[start..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
            .collect(),
    )
}

/// 接待聊天收到 ASK 时新建工作会话并派工；收到 AGAIN 时从已归档列表里找回原会话继续派工。
async fn fixture(
    confirm_delegation: bool,
) -> (
    Arc<AssistantRuntime>,
    SeenModelRequests,
    AssistantId,
    AssistantChannelId,
) {
    let seen: SeenModelRequests = Arc::new(Mutex::new(Vec::new()));
    let model = Arc::new(DynamicModel {
        capabilities: model_capabilities(true),
        seen: seen.clone(),
        responder: Arc::new(|idx, tools, last| {
            let call = |name: &str, args| tool_call_events(&format!("{name}-{idx}"), name, args);
            if is_work(tools) {
                return work_result_events(idx, last, RESULT);
            }
            if !is_reception(tools) {
                return no_reply_events(&format!("other-{idx}"));
            }
            if last.contains(ASK) {
                return call("create_work_session", json!({"title": "整理报价"}));
            }
            if last.contains(AGAIN) {
                return call("list_work_sessions", json!({"include_archived": true}));
            }
            if last.contains("archived_count") {
                return call(
                    "send_to_work_session",
                    json!({"session_id": work_id(last), "message": REVISE}),
                );
            }
            // 新建结果只有会话编号；派工回执和汇报也带编号，需排除。
            if let Some(id) = work_id(last)
                && !last.contains("accepted")
                && !last.contains("Work session ")
                && !last.contains("pending_owner_confirmation")
                && !last.contains("confirmation receipt")
            {
                return call(
                    "send_to_work_session",
                    json!({"session_id": id, "message": TASK}),
                );
            }
            no_reply_events(&format!("reception-{idx}"))
        }),
    });
    let runtime = runtime_with_ttl(model, Duration::from_secs(60));
    let (assistant, channel) = setup_assistant_and_channel(
        &runtime,
        AssistantChannelReception {
            enabled: true,
            mode: AssistantReceptionMode::Delegate,
            confirm_delegation,
            confirm_delivery: false,
            ..Default::default()
        },
    )
    .await;
    (runtime, seen, assistant, channel)
}

fn saw(seen: &SeenModelRequests, which: fn(&[String]) -> bool, text: &str) -> bool {
    seen.lock()
        .unwrap()
        .iter()
        .any(|(tools, last)| which(tools) && last.contains(text))
}

async fn only_work_session(
    runtime: &AssistantRuntime,
    assistant: &AssistantId,
) -> Arc<SessionController> {
    let contact = runtime
        .store
        .assistant_contacts(assistant.clone())
        .await
        .unwrap()
        .remove(0)
        .contact_id;
    let rows: Vec<SessionSummary> = runtime
        .store
        .query_session_summaries(crate::SessionSummaryQuery {
            assistant_id: Some(assistant.clone()),
            contact_id: Some(contact),
            role: Some(SessionRoleSnapshot::Standard),
            filter: SessionListFilter::All,
            limit: 10,
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    runtime
        .session_loader
        .prepare_scoped(&rows[0].session_id, true)
        .await
        .unwrap()
}

fn is_archived(session: &SessionController) -> bool {
    session.lock_state().unwrap().lifecycle == SessionLifecycle::Archived
}

async fn wait_idle(session: &SessionController) {
    wait_for("work session settled", || {
        let state = session.lock_state().unwrap();
        (state.active_run.is_none()
            && !state.is_queue_driver_running
            && state.queue_item_ids.is_empty()
            && state.goal_inputs.is_empty())
        .then_some(())
    })
    .await;
}

/// 未满 7 天、正在执行、有排队输入、待回答提问、运行中 Goal 或后台脚本时都不归档；条件解除后归档，再派工时恢复并执行。
#[tokio::test]
async fn idle_work_sessions_are_archived_and_restored_by_the_next_task() {
    let (runtime, seen, assistant, channel) = fixture(false).await;
    message_from(&runtime, &channel, "zhang", "张三", ASK).await;
    wait_for("result reached the chat", || {
        saw(&seen, is_reception, RESULT).then_some(())
    })
    .await;
    let work = only_work_session(&runtime, &assistant).await;
    wait_for("goal finished", || {
        let state = work.lock_state().unwrap();
        state
            .goal
            .as_ref()
            .is_none_or(|goal| goal.state != crate::goal::GoalState::Running)
            .then_some(())
    })
    .await;
    wait_idle(&work).await;
    let last_active = work.lock_state().unwrap().updated_at_ms;
    let due = last_active + 7 * DAY_MS + 1;

    runtime.archive_idle_work_sessions(due - 1).await.unwrap();
    assert!(
        !is_archived(&work),
        "exactly 7 days is not idle long enough"
    );

    let run_id = work
        .lock_state()
        .unwrap()
        .runs
        .keys()
        .next()
        .cloned()
        .unwrap_or_else(|| RunId::new("run-held").unwrap());
    work.lock_state().unwrap().feedback.insert(
        "q".into(),
        FeedbackRequestSnapshot {
            request_id: "q".into(),
            session_id: work.id().clone(),
            run_id: run_id.clone(),
            tool_call_id: assistant_protocol::ToolCallId::new("ask").unwrap(),
            mode: FeedbackMode::EndTurn,
            questions: vec![],
            status: FeedbackStatus::Pending,
            answers: None,
        },
    );
    runtime.archive_idle_work_sessions(due).await.unwrap();
    assert!(!is_archived(&work), "a pending question keeps it active");
    work.lock_state().unwrap().feedback.remove("q");

    work.lock_state().unwrap().is_queue_driver_running = true;
    runtime.archive_idle_work_sessions(due).await.unwrap();
    assert!(!is_archived(&work), "an executing session keeps it active");
    work.lock_state().unwrap().is_queue_driver_running = false;

    let queued = assistant_protocol::InputId::new("input-held").unwrap();
    work.lock_state().unwrap().queue_item_ids.push_back(queued);
    runtime.archive_idle_work_sessions(due).await.unwrap();
    assert!(!is_archived(&work), "a queued input keeps it active");
    work.lock_state().unwrap().queue_item_ids.clear();

    let saved_goal = work.lock_state().unwrap().goal.take();
    let mut running = crate::goal::GoalControl::start(
        assistant_protocol::GoalId::new("goal-held").unwrap(),
        &crate::run::create_user_message("持续监控".into(), vec![], AgentVariant::Build).unwrap(),
        1,
    )
    .unwrap();
    running.state = crate::goal::GoalState::Running;
    work.lock_state().unwrap().goal = Some(running);
    runtime.archive_idle_work_sessions(due).await.unwrap();
    assert!(!is_archived(&work), "a running goal keeps it active");
    work.lock_state().unwrap().goal = saved_goal;

    runtime
        .background_runs
        .hold_for_test(crate::BackgroundRunOrigin {
            session_id: work.id().clone(),
            run_id,
            call_id: ToolCallId::new("script").unwrap(),
        });
    runtime.archive_idle_work_sessions(due).await.unwrap();
    assert!(!is_archived(&work), "a background script keeps it active");
    runtime.background_runs.release_for_test();

    runtime.archive_idle_work_sessions(due).await.unwrap();
    assert!(is_archived(&work));

    message_from(&runtime, &channel, "zhang", "张三", AGAIN).await;
    wait_for("restored session received the task", || {
        saw(&seen, is_work, REVISE).then_some(())
    })
    .await;
    assert!(!is_archived(&work));
    let listed = seen
        .lock()
        .unwrap()
        .iter()
        .find(|(_, last)| last.contains("archived_count"))
        .map(|(_, last)| last.clone())
        .unwrap();
    assert!(listed.contains("\"sessions\": Array []"), "{listed}");
    assert!(listed.contains("\"archived_count\": Number(1)"), "{listed}");
    assert!(listed.contains("\"archived_at\": String("), "{listed}");
    assert_eq!(work_id(&listed).as_deref(), Some(work.id().as_str()));
}

async fn pending_task(
    runtime: &AssistantRuntime,
    assistant: &AssistantId,
) -> assistant_protocol::AssistantConfirmationId {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let list = runtime
            .list_assistant_confirmations(ListAssistantConfirmationsRequest {
                assistant_id: assistant.clone(),
            })
            .await
            .unwrap()
            .confirmations;
        if let Some(found) = list.into_iter().next() {
            return found.confirmation_id;
        }
        assert!(tokio::time::Instant::now() < deadline, "no confirmation");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// 等待主人确认期间会话可以归档，批准后才恢复并执行。
#[tokio::test]
async fn an_approved_task_restores_the_archived_work_session() {
    let (runtime, seen, assistant, channel) = fixture(true).await;
    message_from(&runtime, &channel, "zhang", "张三", ASK).await;
    let confirmation_id = pending_task(&runtime, &assistant).await;
    let work = only_work_session(&runtime, &assistant).await;
    let now = super::super::now_ms().unwrap();
    runtime
        .archive_idle_work_sessions(now + 8 * DAY_MS)
        .await
        .unwrap();
    assert!(is_archived(&work));

    let outcome = runtime
        .resolve_assistant_confirmation(ResolveAssistantConfirmationRequest {
            confirmation_id,
            action: AssistantConfirmationAction::Approve { note: None },
        })
        .await
        .unwrap()
        .outcome;
    assert_eq!(outcome, AssistantConfirmationOutcome::Forwarded);
    assert!(!is_archived(&work));
    wait_for("approved task ran", || {
        saw(&seen, is_work, TASK).then_some(())
    })
    .await;
}

/// 活动会话已满 100 个时不恢复：主人看到原因，发出方收到未放行的回执。
#[tokio::test]
async fn restoring_is_refused_when_the_side_already_has_100_active_sessions() {
    let (runtime, seen, assistant, channel) = fixture(true).await;
    message_from(&runtime, &channel, "zhang", "张三", ASK).await;
    let confirmation_id = pending_task(&runtime, &assistant).await;
    let work = only_work_session(&runtime, &assistant).await;
    let now = super::super::now_ms().unwrap();
    runtime
        .archive_idle_work_sessions(now + 8 * DAY_MS)
        .await
        .unwrap();
    for index in 0..crate::MAX_ASSISTANT_WORK_SESSIONS {
        runtime
            .create_owned_session(
                CreateSessionRequest {
                    title: Some("占位".into()),
                    ..Default::default()
                },
                crate::SessionRole::Standard,
                "占位",
                None,
                Some(super::super::assistant_work::NewWorkSession {
                    session_id: SessionId::new(format!("work_fill_{index}")).unwrap(),
                    owner: assistant.clone(),
                    specialist: None,
                    contact_id: work.contact_id.clone(),
                }),
            )
            .await
            .unwrap();
    }

    let error = runtime
        .resolve_assistant_confirmation(ResolveAssistantConfirmationRequest {
            confirmation_id,
            action: AssistantConfirmationAction::Approve { note: None },
        })
        .await
        .unwrap_err();
    assert!(error.to_protocol_info().message.contains("100"), "{error}");
    assert!(is_archived(&work));
    wait_for("reception learned the task was not released", || {
        saw(&seen, is_reception, "已有 100 个活动工作会话").then_some(())
    })
    .await;
    assert!(!saw(&seen, is_work, TASK));
}
