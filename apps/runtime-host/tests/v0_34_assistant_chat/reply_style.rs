use super::*;

const ACK: &str = "收到，我先核对两份报价。";
const FINDING: &str = "两家交期相同，都能在周五送达。";
const DELIVERY: &str = "第二家的含运费总价更低，明细见附件。";
const FILE: &str = "报价核对.md";
const REPORT: &str =
    "# 报价核对\n\n| 供应商 | 含运费总价 |\n| --- | ---: |\n| 甲 | 1050 |\n| 乙 | 980 |\n";

#[test]
fn assistant_acknowledges_before_work_and_delivers_the_report_as_a_file() {
    let (ack_tx, ack_rx) = mpsc::channel();
    let proceed = Arc::new(tokio::sync::Notify::new());
    let provider = FakeProvider::with_router(Router::new().route(
        "/v1/chat/completions",
        post({
            let proceed = proceed.clone();
            move |Json(request): Json<Value>| {
                let ack_tx = ack_tx.clone();
                let proceed = proceed.clone();
                async move {
                    let messages = request["messages"].as_array().unwrap();
                    let last = messages.last().unwrap();
                    let instructions = messages
                        .iter()
                        .filter(|m| m["role"] == "system")
                        .map(|m| m["content"].to_string())
                        .collect::<Vec<_>>()
                        .join("\n");
                    assert!(
                        instructions.contains("private IM chat") && instructions.contains(".docx")
                    );
                    let next = match last["tool_call_id"].as_str() {
                        None => Some(("ack", "publish_message", json!({"parts":[{"type":"text","text":ACK}]}))),
                        Some("ack") => {
                            ack_tx.send(()).unwrap();
                            proceed.notified().await;
                            Some(("write", "write_file", json!({"path":FILE,"content":REPORT})))
                        }
                        Some("write") => {
                            Some(("finding", "publish_message", json!({"parts":[{"type":"text","text":FINDING}]})))
                        }
                        Some("finding") => Some((
                            "delivery",
                            "publish_message",
                            json!({"parts":[{"type":"text","text":DELIVERY},{"type":"file","path":FILE}]}),
                        )),
                        Some("delivery") => None,
                        other => panic!("unexpected IM tool receipt: {other:?}"),
                    };
                    let response = match next {
                        Some((id, tool, args)) => support::named_tool_response(id, id, tool, args),
                        None => support::chat_text_response("done", "internal completion"),
                    };
                    ([("content-type", "text/event-stream")], response)
                }
            }
        }),
    ));
    let home = home();
    support::write_config(home.path(), provider.endpoint(), "offline");
    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    let assistant = create(&mut client, "采购助理");
    let owner = send(
        &mut client,
        &assistant,
        "report",
        "请详细核对报价并交付文档。",
        vec![],
        None,
    );
    ack_rx
        .recv_timeout(Duration::from_secs(12))
        .expect("acknowledgement published");
    let before_work = page(&mut client, &assistant);
    proceed.notify_one();
    assert_eq!(before_work["typing"], true);
    assert_eq!(before_work["messages"].as_array().unwrap().len(), 2);
    assert_eq!(before_work["messages"][0]["parts"][0]["text"], ACK);

    let db = read_db(home.path());
    wait_turn(&mut client, &db, &controller(&db, &assistant), &owner);
    let result = page(&mut client, &assistant);
    let messages = result["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 4);
    assert_eq!(
        messages[2]["message_id"],
        before_work["messages"][0]["message_id"]
    );
    assert_eq!(messages[1]["parts"][0]["text"], FINDING);
    assert_eq!(messages[0]["parts"][0]["text"], DELIVERY);
    let file = &messages[0]["parts"][1]["file"];
    assert_eq!(file["original_name"], FILE);
    let url = format!(
        "{}/assistants/{}/chat/files/{}/download",
        host.base_url(),
        assistant.as_str().unwrap(),
        file["file_id"].as_str().unwrap()
    );
    let download = http()
        .get(url)
        .bearer_auth(host.access_token())
        .send()
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(download.bytes().unwrap().as_ref(), REPORT.as_bytes());
}

#[test]
fn owner_text_only_turn_is_reminded_once_and_must_publish_to_reach_chat() {
    let home = home();
    let count = Arc::new(AtomicUsize::new(0));
    let provider = FakeProvider::with_router(Router::new().route(
        "/v1/chat/completions",
        post({
            let count = count.clone();
            move |Json(request): Json<Value>| {
                let n = count.fetch_add(1, Ordering::Relaxed);
                async move {
                    let id = format!("delivery-{n}");
                    let messages = request["messages"].as_array().unwrap();
                    let last = messages.last().unwrap();
                    let response = match n {
                        0 | 3 => support::chat_text_response(&id, "仅在执行侧可见的初稿"),
                        1 | 4 => {
                            assert_eq!(last["role"], "user");
                            assert!(
                                last["content"]
                                    .to_string()
                                    .contains("主人还没有收到本轮回复")
                            );
                            assert!(
                                messages[messages.len() - 2]["content"]
                                    .to_string()
                                    .contains("仅在执行侧可见的初稿")
                            );
                            if n == 1 {
                                support::named_tool_response(
                                    &id,
                                    "visible",
                                    "publish_message",
                                    json!({"parts":[{"type":"text","text":"你好，我可以帮你设计游戏机制。"}]}),
                                )
                            } else {
                                support::chat_text_response(&id, "再次遗漏发布")
                            }
                        }
                        2 => {
                            assert_eq!(last["tool_call_id"], "visible");
                            support::chat_text_response(&id, "内部收尾")
                        }
                        5 => support::chat_text_response(&id, "NO_REPLY"),
                        _ => panic!("unexpected extra model request"),
                    };
                    ([("content-type", "text/event-stream")], response)
                }
            }
        }),
    ));
    support::write_config(home.path(), provider.endpoint(), "offline");
    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    let assistant = create(&mut client, "游戏开发助理");
    let db = read_db(home.path());
    let session = controller(&db, &assistant);
    let owner = send(&mut client, &assistant, "hello", "你好", vec![], None);
    wait_turn(&mut client, &db, &session, &owner);
    let chat = page(&mut client, &assistant);
    assert_eq!(chat["messages"].as_array().unwrap().len(), 2);
    assert_eq!(
        chat["messages"][0]["parts"][0]["text"],
        "你好，我可以帮你设计游戏机制。"
    );
    let missed = send(
        &mut client,
        &assistant,
        "second",
        "你会做什么",
        vec![],
        None,
    );
    let input = await_bound(&db, &missed);
    let run = client.wait_for_input_run(&session, &input);
    client.wait_for_status(
        "unpublished reply",
        &session,
        run["run_id"].as_str().unwrap(),
        &["failed"],
    );
    let chat = page(&mut client, &assistant);
    assert_eq!(chat["messages"].as_array().unwrap().len(), 3);
    assert_eq!(chat["messages"][0]["owner_status"], "failed");
    let silent = send(
        &mut client,
        &assistant,
        "silent",
        "请保持静默",
        vec![],
        None,
    );
    wait_turn(&mut client, &db, &session, &silent);
    let chat = page(&mut client, &assistant);
    assert_eq!(chat["messages"].as_array().unwrap().len(), 4);
    assert_eq!(chat["messages"][0]["owner_status"], "delivered");
    assert_eq!(count.load(Ordering::Relaxed), 6);
}

/// 部分 OpenAI-compatible 服务商每轮都从同一个 Tool Call ID 开始编号。
/// 压缩替换上下文后，Core 不再看到旧调用，同一 ID 会在新 Run 中再次出现。
#[test]
fn provider_reused_call_id_after_compaction_publishes_a_new_reply() {
    let count = Arc::new(AtomicUsize::new(0));
    let provider = FakeProvider::with_router(Router::new().route(
        "/v1/chat/completions",
        post({
            let count = count.clone();
            move |Json(request): Json<Value>| {
                let n = count.fetch_add(1, Ordering::Relaxed);
                async move {
                    let id = format!("reused-{n}");
                    let last = request["messages"].as_array().unwrap().last().unwrap();
                    let content = last["content"].to_string();
                    let response = if request.to_string().contains(
                        "Summarize the earlier conversation for use as context in future turns.",
                    ) {
                        support::chat_text_response(&id, "compact summary")
                    } else if last["role"] == "tool" || content.contains("padding") {
                        support::chat_text_response(&id, "NO_REPLY")
                    } else {
                        let text = if content.contains("第二条") {
                            "第二条已处理。"
                        } else {
                            "第一条已处理。"
                        };
                        support::named_tool_response(
                            &id,
                            "call_0",
                            "publish_message",
                            json!({"parts":[{"type":"text","text":text}]}),
                        )
                    };
                    ([("content-type", "text/event-stream")], response)
                }
            }
        }),
    ));
    let home = home();
    support::write_config(home.path(), provider.endpoint(), "offline");
    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    let assistant = create(&mut client, "复用编号");
    let db = read_db(home.path());
    let session = controller(&db, &assistant);
    let filler = "remember the individual constraints. ".repeat(24);
    let first = send(
        &mut client,
        &assistant,
        "first",
        &format!("第一条 {filler}"),
        vec![],
        None,
    );
    wait_turn(&mut client, &db, &session, &first);
    for n in 0..3 {
        let body = format!("padding {n} {filler}");
        let m = send(
            &mut client,
            &assistant,
            &format!("pad-{n}"),
            &body,
            vec![],
            None,
        );
        wait_turn(&mut client, &db, &session, &m);
    }
    let compacted = client.runtime(
        "compact_session",
        json!({"session_id":session,"operation_id":"reuse-compact","expected_generation":1}),
    );
    assert!(compacted.to_string().contains("compacted"), "{compacted}");
    let second = send(&mut client, &assistant, "second", "第二条", vec![], None);
    wait_turn(&mut client, &db, &session, &second);
    let result = page(&mut client, &assistant);
    let bodies = result["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["parts"][0]["text"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(bodies[..2], ["第二条已处理。", "第二条"]);
    assert!(bodies.contains(&"第一条已处理。"));
}

#[test]
fn automatic_compaction_within_one_run_preserves_both_publications() {
    let steps = Arc::new(AtomicUsize::new(0));
    let summaries = Arc::new(AtomicUsize::new(0));
    let provider = FakeProvider::with_router(Router::new().route("/v1/chat/completions", post({
        let summaries = summaries.clone();
        move |Json(request): Json<Value>| {
            let response = if request.to_string().contains(
                "Summarize the earlier conversation for use as context in future turns.",
            ) {
                summaries.fetch_add(1, Ordering::Relaxed);
                support::chat_text_response("summary", "Earlier work recorded. Finish the task.")
            } else {
                let n = steps.fetch_add(1, Ordering::Relaxed);
                let id = format!("step-{n}");
                match n {
                    0 | 6 => support::named_tool_response(&id, "call_0", "publish_message",
                        json!({"parts":[{"type":"text","text":if n == 0 { "已收到" } else { "最终交付" }}]})),
                    1..=4 => support::named_tool_response(&id, &format!("call_{n}"), "publish_message",
                        json!({"parts":[{"type":"text","text":format!("progress {n} {}", "abcdefghij ".repeat(85))}]})),
                    5 => include_str!("../../../../crates/agent-openai-compatible/fixtures/chat/errors/context_overflow_stream.sse").to_owned(),
                    _ => support::chat_text_response(&id, "NO_REPLY"),
                }
            };
            async move { ([("content-type","text/event-stream")], response) }
        }
    })));
    let home = home();
    support::write_config(home.path(), provider.endpoint(), "offline");
    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    let assistant = create(&mut client, "轮内压缩");
    let db = read_db(home.path());
    let session = controller(&db, &assistant);
    let input = send(
        &mut client,
        &assistant,
        "long-task",
        "请先确认再交付",
        vec![],
        None,
    );
    wait_turn(&mut client, &db, &session, &input);
    let chat = page(&mut client, &assistant);
    let messages = chat["messages"].as_array().unwrap();
    assert_eq!(summaries.load(Ordering::Relaxed), 1);
    assert_eq!(messages[0]["parts"][0]["text"], "最终交付");
    assert_eq!(messages.len(), 7);
    assert_eq!(messages[5]["parts"][0]["text"], "已收到");
    assert_ne!(messages[0]["message_id"], messages[5]["message_id"]);
}

#[test]
fn failed_publication_logs_the_step_and_the_run_can_still_reply() {
    let provider = FakeProvider::with_router(Router::new().route(
        "/v1/chat/completions",
        post(|Json(request): Json<Value>| async move {
            let last = request["messages"].as_array().unwrap().last().unwrap();
            let response = match last["tool_call_id"].as_str() {
                None => support::named_tool_response(
                    "first",
                    "bad-quote",
                    "publish_message",
                    json!({"parts":[{"type":"text","text":"unpublished fixture text"}],"reply_to_message_id":"im_missing"}),
                ),
                Some("bad-quote") => {
                    assert!(
                        last["content"]
                            .to_string()
                            .contains("append published message")
                    );
                    support::named_tool_response(
                        "second",
                        "valid-reply",
                        "publish_message",
                        json!({"parts":[{"type":"text","text":"reply after failure"}]}),
                    )
                }
                Some("valid-reply") => support::chat_text_response("third", "NO_REPLY"),
                other => panic!("unexpected publication: {other:?}"),
            };
            ([("content-type", "text/event-stream")], response)
        }),
    ));
    let home = home();
    support::write_config(home.path(), provider.endpoint(), "offline");
    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    let assistant = create(&mut client, "fixture-publish");
    let owner = send(
        &mut client,
        &assistant,
        "publish-failure",
        "fixture request",
        vec![],
        None,
    );
    let db = read_db(home.path());
    wait_turn(&mut client, &db, &controller(&db, &assistant), &owner);
    let history = page(&mut client, &assistant);
    assert_eq!(history["messages"].as_array().unwrap().len(), 2);
    assert_eq!(
        history["messages"][0]["parts"][0]["text"],
        "reply after failure"
    );
    client.runtime("shutdown_runtime", json!({}));
    let output = host.wait();
    let log = String::from_utf8_lossy(&output.stderr);
    let failures: Vec<_> = log
        .lines()
        .filter(|l| l.contains("event=assistant_publish_failed"))
        .collect();
    assert_eq!(failures.len(), 1);
    assert!(failures[0].contains(assistant.as_str().unwrap()));
    assert!(
        failures[0].contains("run_id=")
            && failures[0].contains("operation=append published message")
            && failures[0].contains("invalid assistant chat reference")
    );
    assert!(!failures[0].contains("unpublished fixture text"));
}
