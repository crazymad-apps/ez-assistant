//! 由真实助理工具发起、排队、答复和触发暂停。SQLite 仅用于对照实际路由与附件归属。
use super::work::{enabled, silent_response};
use super::*;

pub(super) fn assistant(db: &Connection, name: &str) -> String {
    db.query_row(
        "SELECT assistant_id FROM assistants WHERE name=?",
        [name],
        |r| r.get(0),
    )
    .unwrap()
}
fn first_request(db: &Connection) -> String {
    db.query_row("SELECT message_id FROM assistant_collab_messages WHERE kind='request' ORDER BY rowid LIMIT 1",[],|r|r.get(0)).unwrap()
}
pub(super) fn file(db: &Connection, assistant: &str) -> String {
    db.query_row("SELECT a.agent_readable_path FROM attachments a JOIN sessions s USING(session_id) WHERE s.assistant_id=? AND a.original_name='quote.txt'",[assistant],|r|r.get(0)).unwrap()
}
pub(super) fn peer_call(
    call: &str,
    target: &str,
    body: &str,
    reply: Option<&str>,
    files: Vec<String>,
) -> String {
    support::named_tool_response(
        call,
        call,
        "send_to_assistant",
        json!({"assistant_id":target,"message":body,"reply_to":reply,"files":files}),
    )
}
fn wait_idle(c: &mut Client, a: &Value) {
    let stop = Instant::now() + Duration::from_secs(15);
    while page(c, a)["typing"] == true {
        assert!(Instant::now() < stop, "peer controller still busy");
        std::thread::sleep(Duration::from_millis(30));
    }
}

#[test]
fn busy_restricted_peer_replies_with_original_summary_and_file() {
    let home = home();
    let path = home.path().to_owned();
    let hold = Arc::new(tokio::sync::Notify::new());
    let (busy_tx, busy) = mpsc::channel();
    let (reply_tx, reply_rx) = mpsc::channel();
    let provider = FakeProvider::with_router(Router::new().route(
        "/v1/chat/completions",
        post({
            let hold = hold.clone();
            move |Json(req): Json<Value>| {
                let (path, hold, busy, reply_tx) = (
                    path.clone(),
                    hold.clone(),
                    busy_tx.clone(),
                    reply_tx.clone(),
                );
                async move {
                    assert!(enabled(&req, "list_assistants") && enabled(&req, "send_to_assistant"));
                    let last = req["messages"].as_array().unwrap().last().unwrap();
                    let raw = last["content"].to_string();
                    let db = read_db(&path);
                    let (a, b, c) = (
                        assistant(&db, "buyer"),
                        assistant(&db, "finance"),
                        assistant(&db, "third"),
                    );
                    let call = match last["tool_call_id"].as_str() {
                        None if raw.contains("HOLD_FINANCE") => {
                            busy.send(()).unwrap();
                            hold.notified().await;
                            silent_response()
                        }
                        None if raw.contains("BEGIN_QUOTE") => support::named_tool_response(
                            "roster",
                            "roster",
                            "list_assistants",
                            json!({}),
                        ),
                        Some("roster") => {
                            assert!(
                                raw.contains(&b)
                                    && raw.contains(&c)
                                    && !raw.contains(&a)
                                    && raw.contains("independent review")
                                    && raw.contains("restricted")
                            );
                            peer_call("ask", &b, "Review quote Q-17", None, vec![file(&db, &a)])
                        }
                        Some("ask" | "answer" | "unrestricted") => {
                            assert!(raw.contains("accepted"), "{raw}");
                            silent_response()
                        }
                        None if raw.contains("Internal message from a colleague")
                            && raw.contains("QUOTE_OK") =>
                        {
                            assert!(
                                raw.contains("Review quote Q-17")
                                    && raw.contains(&first_request(&db))
                                    && raw.contains(&file(&db, &a))
                            );
                            reply_tx.send(()).unwrap();
                            silent_response()
                        }
                        None if raw.contains("Internal message from a colleague")
                            && raw.contains("Review quote Q-17") =>
                        {
                            assert!(raw.contains(&file(&db, &b)));
                            peer_call("try-initiate", &a, "proactive", None, vec![])
                        }
                        Some("try-initiate") => {
                            assert!(raw.contains("restricted"), "{raw}");
                            peer_call(
                                "wrong-target",
                                &c,
                                "wrong",
                                Some(&first_request(&db)),
                                vec![file(&db, &b)],
                            )
                        }
                        Some("wrong-target") => {
                            assert!(raw.contains("invalid_reply"), "{raw}");
                            peer_call("invented", &a, "wrong", Some("nonexistent"), vec![])
                        }
                        Some("invented") => {
                            assert!(raw.contains("invalid_reply"), "{raw}");
                            peer_call(
                                "answer",
                                &a,
                                "QUOTE_OK",
                                Some(&first_request(&db)),
                                vec![file(&db, &b)],
                            )
                        }
                        None if raw.contains("NOW_UNRESTRICTED") => {
                            peer_call("unrestricted", &c, "new request", None, vec![])
                        }
                        _ => silent_response(),
                    };
                    ([("content-type", "text/event-stream")], call)
                }
            }
        }),
    ));
    support::write_config(home.path(), provider.endpoint(), "offline");
    let host = HostProcess::start(home.path());
    let mut c = host.connect();
    let buyer = create(&mut c, "buyer");
    let finance = create(&mut c, "finance");
    let third = create(&mut c, "third");
    c.runtime("save_personal_agent",json!({"expected_revision":null,"config":{"name":"reviewer","description":"independent review","prompt":"verify quotes","skills":[],"mcp":[]}}));
    c.runtime("update_assistant",json!({"assistant_id":finance,"capabilities":{"deny_shell":true},"specialist_agents":[{"name":"reviewer","source":{"type":"personal"}}]}));
    let db = read_db(home.path());
    let held = send(&mut c, &finance, "standby", "HOLD_FINANCE", vec![], None);
    busy.recv_timeout(Duration::from_secs(12)).unwrap();
    let uploaded = upload(&host, &buyer, b"independent quote");
    let msg = send(
        &mut c,
        &buyer,
        "start",
        "BEGIN_QUOTE",
        vec![uploaded["file_id"].clone()],
        None,
    );
    wait_turn(&mut c, &db, &controller(&db, &buyer), &msg);
    let queued:i64=db.query_row("SELECT COUNT(*) FROM assistant_collab_messages m JOIN inputs i ON i.input_id=m.target_input_id WHERE i.state='queued' AND m.kind='request'",[],|r|r.get(0)).unwrap();
    assert_eq!(queued, 1);
    hold.notify_one();
    wait_turn(&mut c, &db, &controller(&db, &finance), &held);
    reply_rx.recv_timeout(Duration::from_secs(15)).unwrap();
    wait_idle(&mut c, &buyer);
    wait_idle(&mut c, &finance);
    assert_eq!(
        page(&mut c, &buyer)["messages"].as_array().unwrap().len(),
        1
    );
    assert_eq!(
        page(&mut c, &finance)["messages"].as_array().unwrap().len(),
        1
    );
    assert!(
        page(&mut c, &third)["messages"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        std::fs::read(file(&db, finance.as_str().unwrap())).unwrap(),
        b"independent quote"
    );
    let rejected_files: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM attachments JOIN sessions USING(session_id) WHERE assistant_id=?",
            [third.as_str().unwrap()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(rejected_files, 0);
    let rows:i64=db.query_row("SELECT count(*) FROM assistant_collab_messages a JOIN assistant_collab_messages b ON b.in_reply_to=a.message_id AND a.chain_id=b.chain_id WHERE b.from_assistant_id=a.to_assistant_id AND a.from_assistant_id=b.to_assistant_id",[],|r|r.get(0)).unwrap();
    assert_eq!(rows, 1);
    c.runtime(
        "update_assistant",
        json!({"assistant_id":finance,"capabilities":{"deny_shell":false}}),
    );
    let new = send(
        &mut c,
        &finance,
        "unrestricted",
        "NOW_UNRESTRICTED",
        vec![],
        None,
    );
    wait_turn(&mut c, &db, &controller(&db, &finance), &new);
    let fresh: i64 = db
        .query_row(
            "SELECT COUNT(DISTINCT chain_id) FROM assistant_collab_messages",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(fresh, 2);
}

#[test]
fn chain_limits_pause_only_the_source_chain_and_follow_reloaded_policy() {
    let home = home();
    let path = home.path().to_owned();
    let (event_tx, event_rx) = mpsc::channel();
    let provider = FakeProvider::with_router(Router::new().route(
        "/v1/chat/completions",
        post(move |Json(req): Json<Value>| {
            let path = path.clone();
            let event = event_tx.clone();
            async move {
                let last = req["messages"].as_array().unwrap().last().unwrap();
                let raw = last["content"].to_string();
                let db = read_db(&path);
                let response = if let Some(id) = last["tool_call_id"].as_str() {
                    if raw.contains("chain_limit:") || raw.contains("chain_paused") {
                        event.send(raw.clone()).unwrap();
                    } else {
                        assert!(raw.contains("accepted"), "{id} {raw}");
                    }
                    silent_response()
                } else if raw.contains("OLD_REPLY") {
                    peer_call(
                        "old-reply",
                        &assistant(&db, "one"),
                        "old reply",
                        Some(&first_request(&db)),
                        vec![],
                    )
                } else {
                    let code = [
                        "PAIR_DEFAULT",
                        "FOUR_PEERS",
                        "LOW_PAIR",
                        "LOW_TOTAL",
                        "ZERO_PAIR",
                        "DISABLED",
                    ]
                    .into_iter()
                    .find(|tag| raw.contains(tag));
                    if let Some(tag) = code {
                        let n: i64 = db
                            .query_row(
                                "SELECT COUNT(*) FROM assistant_collab_messages WHERE summary=?",
                                [tag],
                                |r| r.get(0),
                            )
                            .unwrap();
                        if n >= 12 {
                            assert!(
                                matches!(tag, "ZERO_PAIR" | "DISABLED"),
                                "loop did not stop: {tag}"
                            );
                            event.send(tag.to_string()).unwrap();
                            silent_response()
                        } else {
                            let target = if tag == "FOUR_PEERS" {
                                ["two", "three", "four"][usize::try_from(n).unwrap()]
                            } else if n % 2 == 0 {
                                "two"
                            } else {
                                "one"
                            };
                            peer_call(
                                &format!("{tag}-{n}"),
                                &assistant(&db, target),
                                tag,
                                None,
                                vec![],
                            )
                        }
                    } else {
                        silent_response()
                    }
                };
                ([("content-type", "text/event-stream")], response)
            }
        }),
    ));
    let mut parameters = support::model_parameters(false, false, "unsupported");
    parameters["context_window_tokens"]["value"] = json!(65536);
    support::write_model_fixture(
        home.path(),
        vec![support::provider_fixture(
            provider.endpoint(),
            "offline",
            "local",
            "chat_completions",
            vec![json!({"model_id":"offline-model","parameters":parameters,"purpose":"default"})],
        )],
    );
    let host = HostProcess::start(home.path());
    let config_path = home.path().join("users/_personal/config.toml");
    let config = std::fs::read_to_string(&config_path).unwrap();
    let mut c = host.connect();
    let a = create(&mut c, "one");
    let b = create(&mut c, "two");
    create(&mut c, "three");
    create(&mut c, "four");
    let db = read_db(home.path());
    for (tag, settings, expected, n) in [
        ("PAIR_DEFAULT", "", "chain_limit:round_trips", 10),
        ("FOUR_PEERS", "", "chain_limit:assistants", 2),
        (
            "LOW_PAIR",
            "max_round_trips_per_pair=2",
            "chain_limit:round_trips",
            4,
        ),
        (
            "LOW_TOTAL",
            "max_messages_per_chain=1",
            "chain_limit:messages",
            1,
        ),
        ("ZERO_PAIR", "max_round_trips_per_pair=0", "ZERO_PAIR", 12),
        (
            "DISABLED",
            "loop_guard=false\nmax_round_trips_per_pair=1\nmax_messages_per_chain=1",
            "DISABLED",
            12,
        ),
    ] {
        if !settings.is_empty() {
            std::fs::write(
                &config_path,
                format!("{config}\n[assistant.collaboration]\n{settings}\n"),
            )
            .unwrap();
            c.runtime("reload_config", json!({}));
        }
        let owner = send(&mut c, &a, tag, tag, vec![], None);
        let input = await_bound(&db, &owner);
        let observed = event_rx.recv_timeout(Duration::from_secs(20)).expect(tag);
        assert!(observed.contains(expected), "{tag}: {observed}");
        let (total,receipts,inputs):(i64,i64,i64)=db.query_row("SELECT count(*),count(distinct source_receipt),count(distinct target_input_id) FROM assistant_collab_messages WHERE chain_id=? AND summary=?",params![input,tag],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
        assert_eq!((total, receipts, inputs), (n, n, n), "{tag}");
    }
    // 已暂停的原请求在主人发起新轮、甚至关闭防循环后仍然归属旧链。
    let owner = send(&mut c, &b, "old", "OLD_REPLY", vec![], None);
    wait_turn(&mut c, &db, &controller(&db, &b), &owner);
    assert!(
        event_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .contains("chain_paused")
    );
    for (a, n) in [(&a, 6), (&b, 1)] {
        assert_eq!(page(&mut c, a)["messages"].as_array().unwrap().len(), n);
    }
    let paused: i64 = db
        .query_row(
            "SELECT count(*) FROM assistant_collab_chains WHERE paused_reason IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(paused, 4);
}
