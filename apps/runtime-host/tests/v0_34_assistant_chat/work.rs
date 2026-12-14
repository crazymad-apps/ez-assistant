use super::*;

pub(super) fn silent_response() -> String {
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    support::chat_text_response(
        &format!("work-final-{}", NEXT.fetch_add(1, Ordering::Relaxed)),
        "NO_REPLY",
    )
}

/// 工作会话的任务按 Goal 执行：先以 update_goal 完成 Goal，工具结果返回后再给出最终回复。
pub(super) fn finish_goal_response() -> String {
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    let id = format!("finish-goal-{}", NEXT.fetch_add(1, Ordering::Relaxed));
    support::named_tool_response(
        &id,
        &id,
        "update_goal",
        json!({"status":"complete","summary":"done"}),
    )
}

/// 上一轮是否刚以 update_goal 完成 Goal。
pub(super) fn goal_finished(req: &Value) -> bool {
    req["messages"]
        .as_array()
        .and_then(|messages| messages.last())
        .and_then(|last| last["tool_call_id"].as_str())
        .is_some_and(|id| id.starts_with("finish-goal-"))
}

pub(super) fn enabled(req: &Value, name: &str) -> bool {
    req["tools"]
        .as_array()
        .is_some_and(|items| items.iter().any(|item| item["function"]["name"] == name))
}
fn count(db: &Connection, sql: &str) -> i64 {
    db.query_row(sql, [], |r| r.get(0)).unwrap()
}

fn work_id(db: &Connection, title: &str) -> String {
    db.query_row(
        "SELECT session_id FROM sessions WHERE role='standard' AND title=?1",
        [title],
        |row| row.get(0),
    )
    .unwrap()
}

fn file_response(path: &Path, req: Value) -> ([(&'static str, &'static str); 1], String) {
    let messages = req["messages"].as_array().unwrap();
    let last = messages.last().unwrap();
    let id = last["tool_call_id"].as_str();
    let db = read_db(path);
    let next = if enabled(&req, "create_work_session") {
        assert!(enabled(&req, "publish_message"));
        let other = messages.iter().any(|m| {
            m["role"] == "user"
                && m["content"]
                    .to_string()
                    .contains("foreign-controller-check")
        });
        let from_work =
            last["role"] == "user" && last["content"].to_string().contains("Work session ");
        match id {
            None if other => Some(("list-foreign", "list_work_sessions", json!({}))),
            Some("list-foreign") => {
                for title in ["报价核对", "独立复核"] {
                    assert!(!last["content"].to_string().contains(&work_id(&db, title)));
                }
                Some((
                    "foreign-send",
                    "send_to_work_session",
                    json!({"session_id":work_id(&db,"报价核对"),"message":"forbidden"}),
                ))
            }
            Some("foreign-send") => {
                assert!(
                    last["content"]
                        .to_string()
                        .contains("session was not found")
                );
                Some((
                    "foreign-archive",
                    "archive_work_session",
                    json!({"session_id":work_id(&db,"独立复核")}),
                ))
            }
            Some("foreign-archive") => {
                assert!(
                    last["content"]
                        .to_string()
                        .contains("session was not found")
                );
                None
            }
            None if from_work => {
                let reports = messages
                    .iter()
                    .filter(|m| m["role"] == "user")
                    .map(|m| m["content"].to_string())
                    .filter(|body| body.contains("Work session delivery"))
                    .collect::<Vec<_>>()
                    .join("\n");
                if reports.contains("Delivered file:") && reports.contains("复核已完成") {
                    let file: String = db.query_row(
                        "SELECT agent_readable_path FROM attachments WHERE original_name='报价.md'",
                        [], |r| r.get(0),
                    ).unwrap();
                    assert!(reports.contains(&file));
                    assert!(reports.contains("报价已核对"));
                    // 交付在调用时即导入文件，之后源文件被删也不影响已送达的附件。
                    assert!(reports.contains("Delivered file: vanishing.md"));
                    assert!(!reports.contains("Unavailable file"));
                    Some((
                        "publish-report",
                        "publish_message",
                        json!({"parts":[{"type":"text","text":"报价核对及复核完成"},{"type":"file","path":file}]}),
                    ))
                } else {
                    None
                }
            }
            Some("publish-report") => None,
            None if last["content"].to_string().contains("检验配备范围") => Some((
                "unavailable-agent",
                "create_work_session",
                json!({"title":"不可创建","specialist":{"name":"复核员","source":{"type":"personal"}}}),
            )),
            Some("unavailable-agent") => {
                assert!(last["content"].to_string().contains("未配备"));
                None
            }
            None => Some((
                "create-work",
                "create_work_session",
                json!({"title":"报价核对"}),
            )),
            Some("create-work") => {
                let id = work_id(&db, "报价核对");
                assert!(last["content"].to_string().contains(&id));
                Some((
                    "create-review",
                    "create_work_session",
                    json!({"title":"独立复核","specialist":{"name":"复核员","source":{"type":"personal"}}}),
                ))
            }
            Some("create-review") => {
                assert!(
                    last["content"]
                        .to_string()
                        .contains(&work_id(&db, "独立复核"))
                );
                assert_eq!(
                    count(
                        &db,
                        "SELECT count(*) FROM inputs JOIN sessions USING(session_id) WHERE role='standard'"
                    ),
                    0
                );
                Some(("list-work", "list_work_sessions", json!({})))
            }
            Some("list-work") => {
                for title in ["报价核对", "独立复核"] {
                    assert!(last["content"].to_string().contains(&work_id(&db, title)));
                }
                let file: String = db.query_row(
                    "SELECT agent_readable_path FROM attachments WHERE original_name='quote.txt'",
                    [], |row| row.get(0),
                ).unwrap();
                Some((
                    "send-work",
                    "send_to_work_session",
                    json!({"session_id":work_id(&db,"报价核对"),"message":"核对并交付","files":[file]}),
                ))
            }
            Some("send-work") => Some((
                "send-review",
                "send_to_work_session",
                json!({"session_id":work_id(&db,"独立复核"),"message":"另行复核"}),
            )),
            Some("send-review") => None,
            other => panic!("unexpected controller receipt {other:?}"),
        }
    } else {
        assert!(!enabled(&req, "publish_message") && !enabled(&req, "list_work_sessions"));
        // 工作会话用交付工具交回结果和文件，不再单独声明交付文件（v0.37.1 F02）。
        assert!(enabled(&req, "report_to_controller") && !enabled(&req, "declare_artifact"));
        let review = messages.iter().any(|m| {
            m["role"] == "system" && m["content"].to_string().contains("WORK_REVIEW_FIXTURE")
        });
        if goal_finished(&req) {
            return ([("content-type", "text/event-stream")], silent_response());
        }
        if review {
            if id == Some("report-review") {
                return (
                    [("content-type", "text/event-stream")],
                    finish_goal_response(),
                );
            }
            assert!(last["content"].to_string().contains("另行复核"));
            return (
                [("content-type", "text/event-stream")],
                support::named_tool_response(
                    "report-review",
                    "report-review",
                    "report_to_controller",
                    json!({"message":"复核已完成"}),
                ),
            );
        }
        match id {
            None => {
                assert!(last["content"].to_string().contains("quote.txt"));
                Some((
                    "write-result",
                    "write_file",
                    json!({"path":"报价.md","content":"已核对"}),
                ))
            }
            Some("write-result") => Some((
                "write-vanishing",
                "write_file",
                json!({"path":"vanishing.md","content":"temporary fixture"}),
            )),
            Some("write-vanishing") => Some((
                "report-result",
                "report_to_controller",
                json!({"message":"报价已核对","files":["报价.md","vanishing.md"]}),
            )),
            // 交付后源文件消失：交付已在调用时送达，附件不受影响。
            Some("report-result") => {
                let directory:String=db.query_row("SELECT working_directory FROM session_resources JOIN sessions USING(session_id) WHERE title='报价核对'",[],|r|r.get(0)).unwrap();
                let file = Path::new(&directory).join("vanishing.md");
                assert!(file.starts_with(path));
                std::fs::remove_file(file).unwrap();
                return (
                    [("content-type", "text/event-stream")],
                    finish_goal_response(),
                );
            }
            other => panic!("unexpected worker receipt {other:?}"),
        }
    };
    let response = match next {
        Some((id, name, args)) => support::named_tool_response(id, id, name, args),
        None => silent_response(),
    };
    ([("content-type", "text/event-stream")], response)
}

#[test]
fn owned_work_dispatches_reports_and_publishes_the_declared_file() {
    let home = home();
    let path = home.path().to_owned();
    let provider = FakeProvider::with_router(Router::new().route(
        "/v1/chat/completions",
        post(move |Json(request): Json<Value>| {
            let path = path.clone();
            async move { file_response(&path, request) }
        }),
    ));
    support::write_config(home.path(), provider.endpoint(), "offline");
    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    let owner = create(&mut client, "采购");
    let other = create(&mut client, "财务");
    let db = read_db(home.path());
    client.runtime("save_personal_agent", json!({"expected_revision":null,"config":{
        "name":"复核员","description":"独立复核","prompt":"WORK_REVIEW_FIXTURE","skills":[],"mcp":[]}}));
    let check = send(
        &mut client,
        &owner,
        "unequipped",
        "检验配备范围",
        vec![],
        None,
    );
    wait_turn(&mut client, &db, &controller(&db, &owner), &check);
    assert_eq!(
        count(&db, "SELECT count(*) FROM sessions WHERE title='不可创建'"),
        0
    );
    for assistant in [&owner, &other] {
        client.runtime(
            "update_assistant",
            json!({"assistant_id":assistant,
            "specialist_agents":[{"name":"复核员","source":{"type":"personal"}}]}),
        );
    }
    let input = upload(&host, &owner, b"quoted data");
    let sent = send(
        &mut client,
        &owner,
        "first",
        "整理报价",
        vec![input["file_id"].clone()],
        None,
    );
    wait_turn(&mut client, &db, &controller(&db, &owner), &sent);
    let deadline = Instant::now() + Duration::from_secs(18);
    let delivered = loop {
        let chat = page(&mut client, &owner);
        if let Some(item) = chat["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["parts"][0]["text"] == "报价核对及复核完成")
        {
            break item.clone();
        }
        assert!(
            Instant::now() < deadline,
            "work delivery timed out, isolated home {:?}",
            home.path()
        );
        std::thread::sleep(Duration::from_millis(30));
    };
    let id = &delivered["parts"][1]["file"]["file_id"];
    let bytes = http()
        .get(format!(
            "{}/assistants/{}/chat/files/{}/download",
            host.base_url(),
            owner.as_str().unwrap(),
            id.as_str().unwrap()
        ))
        .bearer_auth(host.access_token())
        .send()
        .unwrap();
    assert_eq!(bytes.error_for_status().unwrap().text().unwrap(), "已核对");
    let foreign = send(
        &mut client,
        &other,
        "foreign",
        "foreign-controller-check",
        vec![],
        None,
    );
    wait_turn(&mut client, &db, &controller(&db, &other), &foreign);
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM sessions WHERE assistant_id IS NOT NULL AND role='standard' AND lifecycle='active'"
        ),
        2
    );
    // 终态输入的权威事实已转入各 Session 的 Conversation 文件，控制表只保留在途行。
    // 交付在调用交付工具时立即送达；已送达的 Run 结算时不再补发报告。
    let reports = internal_inputs(home.path(), &controller(&db, &owner), "work_delivery");
    assert_eq!(reports.len(), 2);
    assert!(internal_inputs(home.path(), &controller(&db, &owner), "proxy_report").is_empty());
    let chain = await_bound(&db, &sent);
    for title in ["报价核对", "独立复核"] {
        let work = work_id(&db, title);
        let tasks = internal_inputs(home.path(), &work, "controller_delivery");
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0]["origin"], "runtime");
        assert_eq!(tasks[0]["cross_session"]["chain_id"], chain);
        assert!(reports.iter().any(|report| report["origin"] == "runtime"
            && report["cross_session"]["chain_id"] == chain
            && report["cross_session"]["binding"]["source_session_id"] == work));
    }
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM assistant_chat_messages WHERE sender='assistant'"
        ),
        1
    );
}

fn internal_inputs(home: &Path, session: &str, kind: &str) -> Vec<Value> {
    let path = home
        .join("users/_personal/data/sessions")
        .join(session)
        .join("conversation.1.jsonl");
    let content = std::fs::read_to_string(path).unwrap();
    let mut found = Vec::new();
    for line in content.lines() {
        let item: Value = serde_json::from_str(line).unwrap();
        if let Some(inputs) = item["history"]["inputs"].as_array() {
            found.extend(
                inputs
                    .iter()
                    .filter(|i| i["cross_session"]["binding"]["kind"] == kind)
                    .cloned(),
            );
        }
    }
    found
}

async fn specialist_response(
    path: PathBuf,
    started: mpsc::Sender<(&'static str, String, bool)>,
    gate: Arc<tokio::sync::Notify>,
    archive_gate: Arc<tokio::sync::Notify>,
    req: Value,
) -> ([(&'static str, &'static str); 1], String) {
    let messages = req["messages"].as_array().unwrap();
    let last = messages.last().unwrap();
    let id = last["tool_call_id"].as_str();
    let body = last["content"].to_string();
    let work = || {
        read_db(&path)
            .query_row(
                "SELECT session_id FROM sessions WHERE role='standard' AND title='专项'",
                [],
                |r| r.get::<_, String>(0),
            )
            .unwrap()
    };
    let next = if enabled(&req, "create_work_session") {
        match id {
            None if body.contains("start-first") => Some((
                "missing-dependency",
                "create_work_session",
                json!({"title":"依赖未就绪","specialist":{"name":"待配备","source":{"type":"personal"}}}),
            )),
            Some("missing-dependency") => {
                assert!(body.contains("依赖"), "{body}");
                Some((
                    "make",
                    "create_work_session",
                    json!({"title":"专项","specialist":{"name":"核价","source":{"type":"personal"}}}),
                ))
            }
            Some("make") => Some((
                "begin",
                "send_to_work_session",
                json!({"session_id":work(),"message":"hold-this-run"}),
            )),
            None if body.contains("queue-and-redirect") => Some((
                "queue",
                "send_to_work_session",
                json!({"session_id":work(),"message":"queued-later"}),
            )),
            Some("queue") => Some((
                "redirect",
                "send_to_work_session",
                json!({"session_id":work(),"message":"redirect-first","interrupt":true}),
            )),
            Some("redirect") => {
                assert!(body.contains("prioritized"), "{body}");
                None
            }
            None if body.contains("prepare-archive") => Some((
                "final-work",
                "send_to_work_session",
                json!({"session_id":work(),"message":"hold-for-archive"}),
            )),
            None if body.contains("archive-now") => Some((
                "archive",
                "archive_work_session",
                json!({"session_id":work()}),
            )),
            _ => None,
        }
    } else {
        if goal_finished(&req) {
            return ([("content-type", "text/event-stream")], silent_response());
        }
        assert!(
            messages
                .iter()
                .filter(|m| m["role"] == "system")
                .any(|m| m["content"].to_string().contains("PRICE_SPECIALIST"))
        );
        assert!(!enabled(&req, "shell") && !enabled(&req, "publish_message"));
        // 恢复同一 Goal 时上下文会带上原目标，先匹配新送达的任务。
        let task = [
            "redirect-first",
            "queued-later",
            "hold-for-archive",
            "hold-this-run",
        ]
        .into_iter()
        .find(|m| body.contains(m))
        .expect("work task");
        if task == "hold-this-run" {
            assert!(enabled(&req, "call_mcp_tool") && enabled(&req, "discover_mcp_tools"));
            let history = req["messages"].to_string();
            assert!(history.contains("permitted") && !history.contains("excluded"));
        } else {
            assert!(!enabled(&req, "call_mcp_tool") && !enabled(&req, "discover_mcp_tools"));
        }
        started
            .send((
                task,
                req["model"].as_str().unwrap().to_owned(),
                enabled(&req, "write_file"),
            ))
            .unwrap();
        if task == "hold-this-run" {
            gate.notified().await;
        } else if task == "hold-for-archive" {
            archive_gate.notified().await;
        }
        return (
            [("content-type", "text/event-stream")],
            finish_goal_response(),
        );
    };
    let data = match next {
        Some((id, name, args)) => support::named_tool_response(id, id, name, args),
        None => silent_response(),
    };
    ([("content-type", "text/event-stream")], data)
}

#[test]
fn specialist_redirects_running_work_and_inherits_the_new_model() {
    let home = home();
    let path = home.path().to_owned();
    let (started, worker) = mpsc::channel();
    let release = Arc::new(tokio::sync::Notify::new());
    let gate = release.clone();
    let archived = Arc::new(tokio::sync::Notify::new());
    let archive_gate = archived.clone();
    let provider = FakeProvider::with_router(Router::new().route(
        "/v1/chat/completions",
        post(move |Json(request): Json<Value>| {
            specialist_response(
                path.clone(),
                started.clone(),
                gate.clone(),
                archive_gate.clone(),
                request,
            )
        }),
    ));
    support::write_config(home.path(), provider.endpoint(), "offline");
    capabilities::configure_mcp_fixture(home.path());
    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    capabilities::wait_for_mcp_fixture(&mut client);
    let db = read_db(home.path());
    client.runtime("save_personal_agent",json!({"expected_revision":null,"config":{"name":"核价","description":"报价核对","prompt":"PRICE_SPECIALIST","skills":[],"mcp":[]}}));
    client.runtime("save_personal_agent",json!({"expected_revision":null,"config":{"name":"待配备","description":"缺失技能的夹具","prompt":"unused","skills":[{"name":"missing-work-skill"}],"mcp":[]}}));
    let assistant = client.runtime(
        "create_assistant",
        json!({
            "idempotency_key":"specialist-owner",
            "name":"采购",
            "specialist_agents":[{"name":"核价","source":{"type":"personal"}},{"name":"待配备","source":{"type":"personal"}}],
            "capabilities":{"deny_shell":true,"deny_file_access":false,"mcp_allowlist":["permitted"]}
        }),
    )["assistant_id"].clone();
    let main = controller(&db, &assistant);
    let first = send(
        &mut client,
        &assistant,
        "start",
        "start-first",
        vec![],
        None,
    );
    wait_turn(&mut client, &db, &main, &first);
    let (task, old_model, writes) = worker.recv_timeout(Duration::from_secs(12)).unwrap();
    assert_eq!(task, "hold-this-run");
    assert!(writes);
    assert_ne!(old_model, "offline-alternate");
    let mut model = client.runtime("get_model_settings", json!({}))["default_model"].clone();
    model["model_id"] = json!("offline-alternate");
    client.runtime(
        "update_assistant",
        json!({
            "assistant_id":assistant, "model_selection":model,
            "capabilities":{"deny_shell":true,"deny_file_access":true,
                            "mcp_allowlist":[],"plugin_allowlist":["another-source"]}
        }),
    );
    let redirect = send(
        &mut client,
        &assistant,
        "redirect",
        "queue-and-redirect",
        vec![],
        None,
    );
    wait_turn(&mut client, &db, &main, &redirect);
    release.notify_one();
    for expected in ["redirect-first", "queued-later"] {
        let (task, model, writes) = worker.recv_timeout(Duration::from_secs(12)).unwrap();
        assert_eq!(task, expected);
        assert_eq!(model, "offline-alternate");
        assert!(!writes);
    }
    let work: String = db
        .query_row(
            "SELECT session_id FROM sessions WHERE title='专项'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let visible = client.runtime("list_sessions", json!({}));
    assert!(!visible.to_string().contains(&work));
    let command = json!({
        "request_id":"check-visibility",
        "command":{"scope":"runtime","payload":{"type":"get_session","payload":{"session_id":work}}}
    });
    let response = http()
        .post(format!("{}/commands", host.base_url()))
        .bearer_auth(host.access_token())
        .json(&command)
        .send()
        .unwrap()
        .text()
        .unwrap();
    assert!(response.contains("session_not_found"), "{response}");
    // 单独指定工作模型后，工作会话不再跟随聊天模型。
    let chat_model = model.clone();
    model["model_id"] = json!(old_model);
    let saved = client.runtime(
        "update_assistant",
        json!({"assistant_id":assistant, "work_model_selection":model}),
    );
    assert_eq!(saved["model_selection"], chat_model);
    assert_eq!(saved["work_model_selection"], model);
    let last = send(
        &mut client,
        &assistant,
        "before-archive",
        "prepare-archive",
        vec![],
        None,
    );
    wait_turn(&mut client, &db, &main, &last);
    let (task, work_model, _) = worker.recv_timeout(Duration::from_secs(12)).unwrap();
    assert_eq!(task, "hold-for-archive");
    assert_eq!(work_model, old_model);
    let archive = send(
        &mut client,
        &assistant,
        "archive",
        "archive-now",
        vec![],
        None,
    );
    wait_turn(&mut client, &db, &main, &archive);
    archived.notify_one();
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        let contents = std::fs::read_to_string(
            home.path()
                .join("users/_personal/data/sessions")
                .join(&main)
                .join("conversation.1.jsonl"),
        )
        .unwrap();
        if contents
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .any(|record| {
                record["history"]["inputs"]
                    .as_array()
                    .is_some_and(|inputs| {
                        inputs.iter().any(|i| {
                            i["cross_session"]["binding"]["source_run_status"] == "cancelled"
                        })
                    })
            })
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "archived work did not report cancellation"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    // 主控先写入汇报历史，再结束消费该汇报的 Run。
    let deadline = Instant::now() + Duration::from_secs(12);
    while count(
        &db,
        "SELECT (SELECT count(*) FROM runs) + (SELECT count(*) FROM inputs)",
    ) != 0
    {
        assert!(
            Instant::now() < deadline,
            "cancellation report Run did not settle"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM sessions WHERE title='专项' AND lifecycle='archived' AND json_extract(custom_agent_json,'$.config.name')='核价'"
        ),
        1
    );
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM assistant_chat_messages WHERE owner_failed=1"
        ),
        0
    );
}
