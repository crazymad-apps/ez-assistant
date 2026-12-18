//! 正式 Host 的工作会话问答与启动内插。测试只读新建夹具的运行控制与会话历史。
use super::*;
use std::sync::atomic::AtomicBool;

#[derive(Clone, Copy, PartialEq)]
enum Scenario {
    Wait,
    End,
    GoalEnd,
    Restart,
    GracefulRestart,
    Redirect,
    Archive,
}

/// 首个任务“核对税率”。恢复同一 Goal 的消息会在上下文里带上这个原目标，需要排除。
fn is_first_task(body: &str) -> bool {
    body.contains("核对税率")
        && !["回复助手的问题", "稍后复核", "按含税口径", "改按免税完成"]
            .iter()
            .any(|later| body.contains(later))
}

fn response(home: &Path, scene: Scenario, req: &Value, noticed: &AtomicBool) -> String {
    let msgs = req["messages"].as_array().unwrap();
    let last = msgs.last().unwrap();
    let body = last["content"].to_string();
    let tool = last["tool_call_id"].as_str();
    let db = read_db(home);
    let work_id = || {
        db.query_row(
            "SELECT session_id FROM sessions WHERE title='报价调查' AND role='standard'",
            [],
            |r| r.get::<_, String>(0),
        )
        .unwrap()
    };
    let pending = || {
        db.query_row(
            "SELECT request_id FROM session_feedback WHERE session_id=?1",
            [work_id()],
            |r| r.get::<_, String>(0),
        )
        .unwrap()
    };
    let call = |id, name, args| support::named_tool_response(id, id, name, args);
    let listed_id = || {
        let list = msgs
            .iter()
            .rev()
            .find(|m| m["tool_call_id"] == "check-status")
            .unwrap();
        let rows: Value = serde_json::from_str(list["content"].as_str().unwrap()).unwrap();
        rows["sessions"][0]["pending_questions"][0]["request_id"].clone()
    };
    if work::enabled(req, "create_work_session") {
        assert!(!work::enabled(req, "ask_user"));
        match tool {
            Some("create-question-work") => {
                return call(
                    "dispatch-question",
                    "send_to_work_session",
                    json!({"session_id":work_id(),"message":"核对税率"}),
                );
            }
            Some("dispatch-question") if scene == Scenario::End => {
                return call(
                    "queue-followup",
                    "send_to_work_session",
                    json!({"session_id":work_id(),"message":"稍后复核"}),
                );
            }
            Some("check-status") => {
                assert!(
                    body.contains("报价含税吗") && body.contains("含税"),
                    "{body}"
                );
                let expected_running = matches!(
                    scene,
                    Scenario::Wait | Scenario::Redirect | Scenario::Archive
                );
                let data: Value = serde_json::from_str(last["content"].as_str().unwrap()).unwrap();
                let rows = data["sessions"].as_array().unwrap();
                assert_eq!(rows[0]["running"], expected_running);
                assert_eq!(rows[0]["pending_questions"][0]["request_id"], pending());
                if scene == Scenario::Redirect {
                    return call(
                        "redirect-question",
                        "send_to_work_session",
                        json!({"session_id":work_id(),"message":"改按免税完成","interrupt":true}),
                    );
                }
                if scene == Scenario::Archive {
                    return call(
                        "archive-question",
                        "archive_work_session",
                        json!({"session_id":work_id()}),
                    );
                }
                return call(
                    "answer-question",
                    "answer_work_session_question",
                    json!({"session_id":work_id(),"request_id":pending(),"answers":[{"selected_options":[0],"text":"按含税口径"}]}),
                );
            }
            Some("answer-question") => {
                let expected = if scene == Scenario::Wait {
                    "continued"
                } else {
                    "queued"
                };
                assert!(body.contains(expected), "{body}");
                let id = listed_id();
                return call(
                    "answer-again",
                    "answer_work_session_question",
                    json!({"session_id":work_id(),"request_id":id,"answers":[{"selected_options":[0],"text":"按含税口径"}]}),
                );
            }
            Some("redirect-question" | "archive-question") => {
                return call(
                    "late-answer",
                    "answer_work_session_question",
                    json!({"session_id":work_id(),"request_id":listed_id(),"answers":[{"text":"过期答复"}]}),
                );
            }
            Some("late-answer") => assert!(body.contains("失效"), "{body}"),
            Some("answer-again") => assert!(body.contains("already_answered"), "{body}"),
            None if body.contains("The Runtime Host has restarted") => {
                assert!(matches!(
                    scene,
                    Scenario::Restart | Scenario::GracefulRestart
                ));
                return call("check-status", "list_work_sessions", json!({}));
            }
            None if body.contains("A work session is waiting for your answer") => {
                assert!(body.contains("报价含税吗"), "{body}");
                noticed.store(true, Ordering::SeqCst);
                if !matches!(scene, Scenario::Restart | Scenario::GracefulRestart) {
                    return call("check-status", "list_work_sessions", json!({}));
                }
            }
            None if body.contains("Pending work question:")
                && matches!(scene, Scenario::End | Scenario::GoalEnd) =>
            {
                return call("check-status", "list_work_sessions", json!({}));
            }
            None if body.contains("启动测试派工") => {
                return call(
                    "create-question-work",
                    "create_work_session",
                    json!({"title":"报价调查"}),
                );
            }
            _ => {}
        }
        return work::silent_response();
    }
    assert!(work::enabled(req, "ask_user") && !work::enabled(req, "answer_work_session_question"));
    if tool.is_none() && is_first_task(&body) {
        let mode = if matches!(scene, Scenario::End | Scenario::GoalEnd) {
            "end_turn"
        } else {
            "wait"
        };
        return call(
            "tax-question",
            "ask_user",
            json!({"mode":mode,"questions":[{"question":"报价含税吗","options":[{"label":"含税"},{"label":"未税"}]}]}),
        );
    }
    // 派给工作会话的任务都按 Goal 执行：先完成 Goal，再给出最终回复。
    if tool == Some("finish-tax-goal") {
        return support::chat_text_response("goal-done", "税率已核对");
    }
    if tool == Some("finish-followup-goal") {
        return support::chat_text_response("followup-final", "复核完毕");
    }
    if body.contains("稍后复核") {
        return call(
            "finish-followup-goal",
            "update_goal",
            json!({"status":"complete","summary":"复核完毕"}),
        );
    }
    if body.contains("按含税口径") || body.contains("改按免税完成") {
        return call(
            "finish-tax-goal",
            "update_goal",
            json!({"status":"complete","summary":"税率已核对"}),
        );
    }
    panic!("unexpected work input {body}");
}

fn exercise(scene: Scenario) {
    let home = home();
    let path = home.path().to_owned();
    let noticed = Arc::new(AtomicBool::new(false));
    let queued = Arc::new(tokio::sync::Notify::new());
    let provider = FakeProvider::with_router(Router::new().route(
        "/v1/chat/completions",
        post({
            let noted = noticed.clone();
            move |Json(req): Json<Value>| {
                let queued = queued.clone();
                let path = path.clone();
                let noted = noted.clone();
                async move {
                    let last = req["messages"].as_array().unwrap().last().unwrap();
                    if scene == Scenario::End {
                        if last["tool_call_id"] == "queue-followup" {
                            queued.notify_one();
                        } else if !work::enabled(&req, "create_work_session")
                            && last["role"] == "user"
                            && is_first_task(&last["content"].to_string())
                        {
                            queued.notified().await;
                        }
                    }
                    let data = response(&path, scene, &req, &noted);
                    ([("content-type", "text/event-stream")], data)
                }
            }
        }),
    ));
    support::write_config(home.path(), provider.endpoint(), "offline");
    let mut host = HostProcess::start(home.path());
    let mut c = host.connect();
    let a = create(&mut c, "问答助理");
    let db = read_db(home.path());
    let msg = send(&mut c, &a, "start", "启动测试派工", vec![], None);
    let main = controller(&db, &a);
    wait_turn(&mut c, &db, &main, &msg);
    if matches!(scene, Scenario::Restart | Scenario::GracefulRestart) {
        let deadline = Instant::now() + Duration::from_secs(15);
        while !noticed.load(Ordering::SeqCst)
            || db
                .query_row(
                    "SELECT count(*) FROM runs WHERE session_id=?1",
                    [&main],
                    |r| r.get::<_, u32>(0),
                )
                .unwrap()
                != 0
        {
            assert!(
                Instant::now() < deadline,
                "Wait notification missing: {:?}",
                home.path()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        if scene == Scenario::GracefulRestart {
            c.runtime("shutdown_runtime", json!({}));
            assert!(host.wait().status.success());
        } else {
            kill_between_commits(host, home.path());
        }
        host = HostProcess::start(home.path());
        c = host.connect();
    }
    let deadline = Instant::now() + Duration::from_secs(18);
    loop {
        let open:i64=db.query_row("SELECT (SELECT count(*) FROM runs)+(SELECT count(*) FROM inputs)+(SELECT count(*) FROM session_feedback)",[],|r|r.get(0)).unwrap();
        let work: Option<String> = db
            .query_row(
                "SELECT session_id FROM sessions WHERE title='报价调查'",
                [],
                |r| r.get(0),
            )
            .ok();
        if let Some(id) = work {
            let p = home
                .path()
                .join("users/_personal/data/sessions")
                .join(&id)
                .join("conversation.1.jsonl");
            let history = std::fs::read_to_string(p).unwrap_or_default();
            let facts: Vec<Value> = history
                .lines()
                .filter_map(|s| serde_json::from_str(s).ok())
                .collect();
            let questions: Vec<_> = facts
                .iter()
                .filter_map(|r| r["history"]["questions"].as_array())
                .flatten()
                .collect();
            if open == 0 && questions.len() == 1 {
                let cancelled = matches!(scene, Scenario::Redirect | Scenario::Archive);
                assert_eq!(
                    questions[0]["status"],
                    if cancelled { "cancelled" } else { "answered" }
                );
                let tasks: Vec<_> = facts
                    .iter()
                    .filter_map(|r| r["history"]["inputs"].as_array())
                    .flatten()
                    .collect();
                let expected = match scene {
                    Scenario::Wait | Scenario::Archive => 1,
                    Scenario::End => 3,
                    _ => 2,
                };
                assert_eq!(tasks.len(), expected);
                assert!(tasks.iter().all(|i| i["origin"] == "runtime"
                    && i["cross_session"]["chain_id"] == tasks[0]["cross_session"]["chain_id"]));
                if scene == Scenario::GoalEnd {
                    assert_eq!(
                        tasks[0]["goal_binding"]["goal_id"],
                        tasks[1]["goal_binding"]["goal_id"]
                    );
                    assert!(
                        tasks[1]["goal_binding"]["generation"].as_u64().unwrap()
                            > tasks[0]["goal_binding"]["generation"].as_u64().unwrap()
                    );
                }
                if !cancelled {
                    assert!(history.contains("税率已核对"));
                }
                break;
            }
        }
        assert!(
            Instant::now() < deadline,
            "work question not settled: {:?}",
            home.path()
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    let controller_history = std::fs::read_to_string(
        home.path()
            .join("users/_personal/data/sessions")
            .join(&main)
            .join("conversation.1.jsonl"),
    )
    .unwrap();
    let restart_count = controller_history
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .filter_map(|r| r["history"]["inputs"].as_array().cloned())
        .flatten()
        .filter(|i| i["cross_session"]["binding"]["kind"] == "assistant_host_restart")
        .count();
    assert_eq!(
        restart_count,
        usize::from(matches!(
            scene,
            Scenario::Restart | Scenario::GracefulRestart
        ))
    );
    let chat = page(&mut c, &a);
    assert_eq!(chat["messages"].as_array().unwrap().len(), 1);
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM assistant_chat_messages WHERE owner_failed=1",
            [],
            |r| r.get::<_, u32>(0)
        )
        .unwrap(),
        0
    );
}
#[test]
fn live_wait_continues_same_run() {
    exercise(Scenario::Wait);
}
#[test]
fn end_turn_report_receives_answer_as_new_run() {
    exercise(Scenario::End);
}
#[test]
fn restart_prompts_controller_to_check_stopped_work_and_answer() {
    exercise(Scenario::Restart);
}
#[test]
fn redirect_cancels_wait() {
    exercise(Scenario::Redirect);
}
#[test]
fn archive_cancels_wait() {
    exercise(Scenario::Archive);
}

#[test]
fn end_turn_answer_resumes_the_original_work_goal() {
    exercise(Scenario::GoalEnd);
}

#[test]
fn orderly_restart_preserves_the_question_for_a_new_run() {
    exercise(Scenario::GracefulRestart);
}
