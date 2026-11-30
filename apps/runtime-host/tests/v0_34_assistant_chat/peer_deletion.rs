//! 用真实派工和请求形成删除现场，另在新建的隔离库模拟标记已提交时的断电。
use super::*;
use peers::{assistant, file, peer_call};

#[derive(Copy, Clone, PartialEq, Eq)]
enum Delete {
    Sender,
    Recipient,
    InterruptedRecipient,
}

fn scenario(scene: Delete) {
    let home = home();
    let path = home.path().to_owned();
    let (observed, events) = mpsc::channel();
    let handler = move |Json(req): Json<Value>| {
        let path = path.clone();
        let observed = observed.clone();
        async move {
            let last = req["messages"].as_array().unwrap().last().unwrap();
            let body = last["content"].to_string();
            let db = read_db(&path);
            let response = match last["tool_call_id"].as_str() {
                Some("request") => {
                    assert!(body.contains("accepted"), "{body}");
                    support::named_tool_response(
                        "create",
                        "create",
                        "create_work_session",
                        json!({"title":"未完成的工作"}),
                    )
                }
                Some("create") => {
                    let id: String = db
                        .query_row(
                            "SELECT session_id FROM sessions WHERE title='未完成的工作'",
                            [],
                            |r| r.get(0),
                        )
                        .unwrap();
                    support::named_tool_response(
                        "dispatch",
                        "dispatch",
                        "send_to_work_session",
                        json!({"session_id":id,"message":"请询问税率"}),
                    )
                }
                Some("late") => {
                    assert!(body.contains("peer_unavailable"), "{body}");
                    observed.send("refused").unwrap();
                    work::silent_response()
                }
                None if body.contains("START_TASK") => peer_call(
                    "request",
                    &assistant(&db, "finance"),
                    "Quote Q4 pending",
                    None,
                    vec![file(&db, &assistant(&db, "buyer"))],
                ),
                None if body.contains("请询问税率") && !work::enabled(&req, "publish_message") => {
                    support::named_tool_response(
                        "question",
                        "question",
                        "ask_user",
                        json!({"mode":"wait","questions":[{"question":"税率多少？","options":[{"label":"13%"},{"label":"其他"}]}]}),
                    )
                }
                None if body.contains("The recipient assistant was deleted") => {
                    assert!(body.contains("Quote Q4 pending") && body.contains("peer_"));
                    observed.send("deleted").unwrap();
                    work::silent_response()
                }
                None if body.contains("A work session is waiting") => {
                    observed.send("waiting").unwrap();
                    work::silent_response()
                }
                None if body.contains("Internal message from a colleague") => {
                    observed.send("received").unwrap();
                    work::silent_response()
                }
                None if body.contains("TRY_LATE") => {
                    let mut words = body.split("TRY_LATE ");
                    let params = words.nth(1).unwrap().split_whitespace().collect::<Vec<_>>();
                    peer_call("late", params[0], "late answer", Some(params[1]), vec![])
                }
                _ => work::silent_response(),
            };
            ([("content-type", "text/event-stream")], response)
        }
    };
    let provider =
        FakeProvider::with_router(Router::new().route("/v1/chat/completions", post(handler)));
    support::write_config(home.path(), provider.endpoint(), "fixture");
    let mut host = HostProcess::start(home.path());
    let mut c = host.connect();
    let a = create(&mut c, "buyer");
    let b = create(&mut c, "finance");
    let document = upload(&host, &a, b"retained quote bytes");
    let db = read_db(home.path());
    let msg = send(
        &mut c,
        &a,
        "begin",
        "START_TASK",
        vec![document["file_id"].clone()],
        None,
    );
    wait_turn(&mut c, &db, &controller(&db, &a), &msg);
    let mut signals = [
        events.recv_timeout(Duration::from_secs(15)).unwrap(),
        events.recv_timeout(Duration::from_secs(15)).unwrap(),
    ];
    signals.sort();
    assert_eq!(signals, ["received", "waiting"]);
    let work: String = db
        .query_row(
            "SELECT session_id FROM sessions WHERE title='未完成的工作'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM session_feedback WHERE session_id=?",
            [&work],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    let request: String = db
        .query_row(
            "SELECT message_id FROM assistant_collab_messages",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let recipient_file = file(&db, b.as_str().unwrap());
    let target = if scene == Delete::Sender { &a } else { &b };
    if scene == Delete::InterruptedRecipient {
        kill_between_commits(host, home.path());
        let fixture = Connection::open(db_path(home.path())).unwrap();
        assert_eq!(fixture.execute("UPDATE assistants SET deleting_at_ms=updated_at_ms WHERE assistant_id=? AND deleting_at_ms IS NULL",[target.as_str().unwrap()]).unwrap(),1);
        drop(fixture);
        host = HostProcess::start(home.path());
        c = host.connect();
    } else {
        let prepared = c.runtime("prepare_delete_assistant", json!({"assistant_id":target}));
        c.runtime(
            "delete_assistant",
            json!({"assistant_id":target,"confirmation_token":prepared["confirmation_token"]}),
        );
    }
    let total = |table: &str| {
        db.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap()
    };
    assert_eq!(
        (
            total("assistants"),
            total("assistant_collab_messages"),
            total("assistant_collab_chains")
        ),
        (1, 0, 0)
    );
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM sessions WHERE assistant_id=?",
            [target.as_str().unwrap()],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    if scene == Delete::Sender {
        assert_eq!(total("session_feedback"), 0);
        assert!(
            !db_path(home.path())
                .parent()
                .unwrap()
                .join("sessions")
                .join(&work)
                .exists()
        );
        assert_eq!(
            std::fs::read(&recipient_file).unwrap(),
            b"retained quote bytes"
        );
        let body = format!("TRY_LATE {} {request} end", a.as_str().unwrap());
        let msg = send(&mut c, &b, "late", &body, vec![], None);
        wait_turn(&mut c, &db, &controller(&db, &b), &msg);
        assert_eq!(
            events.recv_timeout(Duration::from_secs(10)).unwrap(),
            "refused"
        );
    } else {
        assert_eq!(
            events.recv_timeout(Duration::from_secs(15)).unwrap(),
            "deleted"
        );
        // 再次打开该用户域不能第二次接纳相同请求的删除通知。
        kill_between_commits(host, home.path());
        host = HostProcess::start(home.path());
        c = host.connect();
        let chat = page(&mut c, &a);
        assert_eq!(chat["messages"].as_array().unwrap().len(), 1);
        let session = controller(&db, &a);
        let history = std::fs::read_to_string(
            db_path(home.path())
                .parent()
                .unwrap()
                .join("sessions")
                .join(&session)
                .join("conversation.1.jsonl"),
        )
        .unwrap();
        let count = history
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter_map(|line| line["history"]["inputs"].as_array().cloned())
            .flatten()
            .filter(|i| {
                i["cross_session"]["binding"]["kind"] == "assistant_peer_deleted"
                    && i["cross_session"]["binding"]["message_id"] == request
            })
            .count();
        assert_eq!(count, 1);
    }
}
#[test]
fn deleting_sender_retires_wait_and_preserves_recipient_file() {
    scenario(Delete::Sender);
}
#[test]
fn deleting_recipient_notifies_originating_controller_once() {
    scenario(Delete::Recipient);
}
#[test]
fn restart_finishes_marked_recipient_and_delivers_notification_once() {
    scenario(Delete::InterruptedRecipient);
}

#[test]
fn queued_request_and_reply_each_reach_the_peer_once_across_two_restarts() {
    let home = home();
    let path = home.path().to_owned();
    let (tx, rx) = mpsc::channel();
    let release = Arc::new(tokio::sync::Notify::new());
    let handler = {
        let release = release.clone();
        move |Json(req): Json<Value>| {
            let path = path.clone();
            let tx = tx.clone();
            let release = release.clone();
            async move {
                let last = req["messages"].as_array().unwrap().last().unwrap();
                let body = last["content"].to_string();
                let answer = if last["tool_call_id"] == "reply" {
                    assert!(body.contains("accepted"), "{body}");
                    // 两边都停在模型调用中，强杀精确落在回执已提交、目标尚未领取的位置。
                    tx.send("reply queued").unwrap();
                    std::future::pending::<String>().await
                } else if last["role"] != "user" {
                    work::silent_response()
                } else if body.contains("HOLD_RECIPIENT") || body.contains("HOLD_ORIGIN") {
                    tx.send("held").unwrap();
                    std::future::pending::<String>().await
                } else if body.contains("START_EXCHANGE") {
                    peer_call(
                        "request",
                        &assistant(&read_db(&path), "finance"),
                        "REQUEST_STAGE",
                        None,
                        vec![],
                    )
                } else if body.contains("Internal message from a colleague")
                    && body.contains("REPLY_STAGE")
                {
                    tx.send("reply delivered").unwrap();
                    work::silent_response()
                } else if body.contains("Internal message from a colleague")
                    && body.contains("REQUEST_STAGE")
                {
                    tx.send("request delivered").unwrap();
                    release.notified().await;
                    let db = read_db(&path);
                    let id: String = db
                        .query_row(
                            "SELECT message_id FROM assistant_collab_messages WHERE kind='request'",
                            [],
                            |r| r.get(0),
                        )
                        .unwrap();
                    peer_call(
                        "reply",
                        &assistant(&db, "buyer"),
                        "REPLY_STAGE",
                        Some(&id),
                        vec![],
                    )
                } else {
                    work::silent_response()
                };
                ([("content-type", "text/event-stream")], answer)
            }
        }
    };
    let provider =
        FakeProvider::with_router(Router::new().route("/v1/chat/completions", post(handler)));
    support::write_config(home.path(), provider.endpoint(), "fixture");
    let start = || HostProcess::start(home.path());
    let mut host = start();
    let mut c = host.connect();
    let a = create(&mut c, "buyer");
    let b = create(&mut c, "finance");
    let db = read_db(home.path());
    let event = || rx.recv_timeout(Duration::from_secs(12)).unwrap();
    send(&mut c, &b, "hold-b", "HOLD_RECIPIENT", vec![], None);
    assert_eq!(event(), "held");
    let msg = send(&mut c, &a, "start", "START_EXCHANGE", vec![], None);
    wait_turn(&mut c, &db, &controller(&db, &a), &msg);
    let queued = |kind| {
        db.query_row("SELECT count(*) FROM assistant_collab_messages m JOIN inputs i ON i.input_id=m.target_input_id WHERE m.kind=? AND i.state='queued'",[kind],|r|r.get::<_,i64>(0)).unwrap()
    };
    assert_eq!(queued("request"), 1);
    kill_between_commits(host, home.path());
    host = start();
    c = host.connect();
    assert_eq!(event(), "request delivered");
    send(&mut c, &a, "hold-a", "HOLD_ORIGIN", vec![], None);
    assert_eq!(event(), "held");
    release.notify_one();
    assert_eq!(event(), "reply queued");
    assert_eq!(queued("reply"), 1);
    kill_between_commits(host, home.path());
    host = start();
    c = host.connect();
    assert_eq!(event(), "reply delivered");
    assert_eq!(page(&mut c, &a)["messages"].as_array().unwrap().len(), 2);
    assert_eq!(page(&mut c, &b)["messages"].as_array().unwrap().len(), 1);
    let counts:(i64,i64,i64)=db.query_row("SELECT count(*),count(distinct source_receipt),count(distinct target_input_id) FROM assistant_collab_messages",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
    assert_eq!(counts, (2, 2, 2));
}
