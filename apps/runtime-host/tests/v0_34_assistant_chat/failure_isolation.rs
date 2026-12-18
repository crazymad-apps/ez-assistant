//! 在独立用户域模拟单项失败，检查同一次启动中其余工作以及下次启动的恢复。
use super::*;

fn fixture(home: &Path) -> Connection {
    Connection::open_with_flags(db_path(home), OpenFlags::SQLITE_OPEN_READ_WRITE).unwrap()
}

fn stop(host: HostProcess, client: &mut Client) -> String {
    client.runtime("shutdown_runtime", json!({}));
    let output = host.wait();
    assert!(output.status.success());
    String::from_utf8(output.stderr).unwrap()
}

fn silent_provider(home: &Path) -> FakeProvider {
    let provider = FakeProvider::with_router(Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            (
                [("content-type", "text/event-stream")],
                work::silent_response(),
            )
        }),
    ));
    support::write_config(home, provider.endpoint(), "offline");
    provider
}

#[test]
fn one_failed_deletion_keeps_history_available_and_other_deletions_finish() {
    let home = home();
    let _provider = silent_provider(home.path());
    let host = HostProcess::start(home.path());
    let mut c = host.connect();
    let blocked = create(&mut c, "blocked");
    let other = create(&mut c, "also-delete");
    let kept = create(&mut c, "retained");
    let old = send(&mut c, &kept, "old", "before restart", vec![], None);
    let db = read_db(home.path());
    let main = controller(&db, &kept);
    wait_turn(&mut c, &db, &main, &old);
    let created = c.runtime("create_session", json!({"title": "separate conversation"}));
    let conversation = created["session"]["session_id"].as_str().unwrap();
    let run = c.submit_started_input(json!({
        "session_id": conversation,
        "variant": "build",
        "message": "retained conversation history",
        "idempotency_key": "history",
    }));
    c.wait_for_status(
        "keep history",
        conversation,
        run["run"]["run_id"].as_str().unwrap(),
        &["completed"],
    );
    stop(host, &mut c);

    let fault_db = fixture(home.path());
    assert_eq!(
        fault_db
            .execute(
                "UPDATE assistants SET deleting_at_ms=1 WHERE assistant_id IN (?1,?2)",
                params![blocked.as_str(), other.as_str()]
            )
            .unwrap(),
        2
    );
    fault_db
        .execute_batch(
            "CREATE TRIGGER refuse_one_deletion BEFORE DELETE ON sessions
        WHEN OLD.assistant_id=(SELECT assistant_id FROM assistants WHERE name='blocked')
        BEGIN SELECT RAISE(ABORT,'fixture deletion failure'); END;",
        )
        .unwrap();
    drop(fault_db);

    let host = HostProcess::start(home.path());
    let mut c = host.connect();
    let listed = c.runtime("list_assistants", json!({}));
    let items = listed["assistants"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["assistant_id"], kept);
    assert_eq!(
        page(&mut c, &kept)["messages"][0]["message_id"],
        old["message_id"]
    );
    assert!(
        c.conversation(conversation)["items"]
            .to_string()
            .contains("retained conversation history")
    );
    let owners = || -> (i64, i64, i64, i64) {
        db.query_row(
            "SELECT COUNT(*), COUNT(deleting_at_ms),
                    COUNT(*) FILTER (WHERE assistant_id=?1 AND deleting_at_ms IS NOT NULL),
                    COUNT(*) FILTER (WHERE assistant_id=?2) FROM assistants",
            params![blocked.as_str(), other.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap()
    };
    assert_eq!(owners(), (2, 1, 1, 0));
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM sessions WHERE assistant_id=?1",
            [blocked.as_str()],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    let log = stop(host, &mut c);
    assert!(
        log.lines()
            .any(|s| s.contains("event=assistant_deletion_recovery_failed")
                && s.contains(blocked.as_str().unwrap())
                && s.contains("session could not be deleted")),
        "{log}"
    );
    fixture(home.path())
        .execute_batch("DROP TRIGGER refuse_one_deletion")
        .unwrap();
    let host = HostProcess::start(home.path());
    let mut c = host.connect();
    assert_eq!(
        page(&mut c, &kept)["messages"][0]["message_id"],
        old["message_id"]
    );
    assert_eq!(owners(), (1, 0, 0, 0));
    stop(host, &mut c);
}

#[test]
fn upload_cleanup_and_one_failed_handoff_leave_chat_usable() {
    let home = home();
    let _provider = silent_provider(home.path());
    let host = HostProcess::start(home.path());
    let mut c = host.connect();
    let a = create(&mut c, "files");
    let unused = upload(&host, &a, b"unbound");
    let old = send(&mut c, &a, "old", "persisted text", vec![], None);
    let db = read_db(home.path());
    let main = controller(&db, &a);
    wait_turn(&mut c, &db, &main, &old);
    stop(host, &mut c);
    fixture(home.path()).execute_batch(
        "CREATE TRIGGER refuse_cleanup BEFORE DELETE ON assistant_chat_files WHEN OLD.message_id IS NULL
           BEGIN SELECT RAISE(ABORT,'fixture cleanup failure'); END;
         CREATE TRIGGER refuse_handoff BEFORE INSERT ON attachments
           BEGIN SELECT RAISE(ABORT,'fixture handoff failure'); END;"
    ).unwrap();

    let host = HostProcess::start(home.path());
    let mut c = host.connect();
    assert_eq!(
        page(&mut c, &a)["messages"][0]["message_id"],
        old["message_id"]
    );
    let file = upload(&host, &a, b"message file");
    let bad = send(
        &mut c,
        &a,
        "bad",
        "private-failure-body",
        vec![file["file_id"].clone()],
        None,
    );
    let good = send(&mut c, &a, "good", "deliver next", vec![], None);
    wait_turn(&mut c, &db, &main, &good);
    let page_data = page(&mut c, &a);
    let messages = page_data["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 3);
    assert!(
        messages
            .iter()
            .any(|m| m["message_id"] == bad["message_id"] && m["owner_status"] == "failed")
    );
    let counts = || -> (i64, i64, i64) {
        db.query_row(
            "SELECT (SELECT COUNT(*) FROM assistant_chat_files WHERE file_id=?1 AND message_id IS NULL),
                    (SELECT COUNT(*) FROM assistant_chat_messages WHERE owner_failed=1),
                    (SELECT COUNT(*) FROM attachments WHERE session_id=?2)",
            params![unused["file_id"].as_str(), main],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ).unwrap()
    };
    assert_eq!(counts(), (1, 1, 0));
    let log = stop(host, &mut c);
    assert!(
        log.lines().any(
            |s| s.contains("event=assistant_chat_file_cleanup_failed") && s.contains("startup")
        ),
        "{log}"
    );
    let errors: Vec<_> = log
        .lines()
        .filter(|s| s.contains("event=assistant_chat_forward_failed"))
        .collect();
    assert_eq!(errors.len(), 1, "{log}");
    assert!(
        errors[0].contains(bad["message_id"].as_str().unwrap())
            && errors[0].contains(a.as_str().unwrap())
            && errors[0].contains("chat attachment could not be registered")
            && !errors[0].contains("private-failure-body")
    );
    fixture(home.path())
        .execute_batch("DROP TRIGGER refuse_cleanup; DROP TRIGGER refuse_handoff")
        .unwrap();
    let host = HostProcess::start(home.path());
    let mut c = host.connect();
    await_bound(&db, &bad);
    assert_eq!(counts(), (0, 0, 1));
    stop(host, &mut c);
}

#[test]
fn restart_list_keeps_both_work_sessions_when_one_question_is_unreadable() {
    let (tx, rx) = mpsc::channel();
    let provider = FakeProvider::with_router(Router::new().route(
        "/v1/chat/completions",
        post(move |Json(req): Json<Value>| {
            let tx = tx.clone();
            async move {
                let last = req["messages"].as_array().unwrap().last().unwrap();
                let response = match last["tool_call_id"].as_str() {
                    Some("first-work") => support::named_tool_response(
                        "create-two",
                        "second-work",
                        "create_work_session",
                        json!({"title":"healthy"}),
                    ),
                    Some("inspect") => {
                        tx.send(last["content"].as_str().unwrap().to_owned())
                            .unwrap();
                        work::silent_response()
                    }
                    None if last["content"].to_string().contains("create the pair") => {
                        support::named_tool_response(
                            "create-one",
                            "first-work",
                            "create_work_session",
                            json!({"title":"affected"}),
                        )
                    }
                    None if last["content"]
                        .to_string()
                        .contains("The Runtime Host has restarted") =>
                    {
                        support::named_tool_response(
                            "inspect-after-restart",
                            "inspect",
                            "list_work_sessions",
                            json!({}),
                        )
                    }
                    _ => work::silent_response(),
                };
                ([("content-type", "text/event-stream")], response)
            }
        }),
    ));
    let home = home();
    support::write_config(home.path(), provider.endpoint(), "offline");
    let host = HostProcess::start(home.path());
    let mut c = host.connect();
    let a = create(&mut c, "questions");
    let db = read_db(home.path());
    let main = controller(&db, &a);
    let old = send(&mut c, &a, "seed", "create the pair", vec![], None);
    wait_turn(&mut c, &db, &main, &old);
    stop(host, &mut c);
    let affected: String = db
        .query_row(
            "SELECT session_id FROM sessions WHERE assistant_id=?1 AND title='affected'",
            [a.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    let inserted = fixture(home.path())
        .execute(
            "INSERT INTO session_feedback (request_id,session_id,run_id,snapshot_json)
         VALUES ('incomplete-question',?1,'old-run',?2)",
            params![affected, json!({"status":"pending"}).to_string()],
        )
        .unwrap();
    assert_eq!(inserted, 1);
    let host = HostProcess::start(home.path());
    let mut c = host.connect();
    let result = rx.recv_timeout(Duration::from_secs(15)).unwrap();
    let listed: Value = serde_json::from_str(&result).expect(&result);
    let rows = listed["sessions"].as_array().expect(&result);
    assert_eq!(rows.len(), 2);
    for (title, questions) in [("affected", Value::Null), ("healthy", json!([]))] {
        let row = rows.iter().find(|r| r["title"] == title).unwrap();
        assert_eq!(row["running"], false);
        assert_eq!(row["queued"], 0);
        assert_eq!(row.get("pending_questions"), Some(&questions));
    }
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM session_feedback WHERE session_id=?1",
            [&affected],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    let log = stop(host, &mut c);
    assert!(
        log.lines()
            .any(|s| s.contains("event=work_questions_unreadable")
                && s.contains(&affected)
                && s.contains(a.as_str().unwrap())
                && s.contains("feedback data invalid")),
        "{log}"
    );
}
