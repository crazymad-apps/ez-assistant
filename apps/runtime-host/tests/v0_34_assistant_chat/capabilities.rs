//! 用可控模型观察真实父子请求，并在父 Run 进行中从 HTTP 修改能力。
use super::*;
use axum::extract::State;
use std::{io::BufRead, sync::OnceLock};

struct Fixture {
    entered: mpsc::SyncSender<()>,
    ready: tokio::sync::Notify,
    attached: OnceLock<String>,
    requests: Mutex<Vec<Value>>,
}

fn has_tool(request: &Value, name: &str) -> bool {
    request["tools"]
        .as_array()
        .is_some_and(|tools| tools.iter().any(|t| t["function"]["name"] == name))
}

async fn model(
    State(f): State<Arc<Fixture>>,
    Json(request): Json<Value>,
) -> ([(&'static str, &'static str); 1], String) {
    let last = request["messages"].as_array().unwrap().last().unwrap();
    let id = last["tool_call_id"].as_str();
    let parent = has_tool(&request, "delegate_task");
    let next = last["role"] == "user" && last["content"].to_string().contains("next-turn-tools");
    let call = if !has_tool(&request, "read_file") || next {
        None
    } else if parent {
        match id {
            None => {
                f.entered.send(()).unwrap();
                f.ready.notified().await;
                Some((
                    "own",
                    "read_file",
                    json!({"path":f.attached.get().unwrap()}),
                ))
            }
            Some("own") => Some(("outside", "read_file", json!({"path":"private.txt"}))),
            Some("outside") => Some(("parent-ask", "list_pinned_memories", json!({}))),
            Some("parent-ask") => Some(("deny", "unpin_memory", json!({"id":"fixture-memory"}))),
            Some("child") => Some((
                "report",
                "publish_message",
                json!({"parts":[{"type":"text","text":"文件读取受限，已跳过。"}]}),
            )),
            Some("deny") => Some((
                "pin",
                "pin_memory",
                json!({"category":"fact","content":"assistant-private-fixture"}),
            )),
            Some("pin") => Some((
                "child",
                "delegate_task",
                json!({"title":"Check files","task":"Inspect the bounded tools and report","context":null,"expected_output":"done"}),
            )),
            _ => None,
        }
    } else {
        match id {
            None => Some(("child-ask", "list_pinned_memories", json!({}))),
            Some("child-ask") => Some((
                "mixed",
                "inspect_images",
                json!({"goal":"read both","image_paths":[f.attached.get().unwrap(),"private.txt"]}),
            )),
            _ => None,
        }
    };
    let final_text = if has_tool(&request, "publish_message") {
        "NO_REPLY"
    } else {
        "done"
    };
    let mut requests = f.requests.lock().unwrap();
    let n = requests.len();
    requests.push(request);
    let response = format!("fixture-{n}");
    let body = match call {
        Some((id, name, args)) => support::named_tool_response(&response, id, name, args),
        None => support::chat_text_response(&response, final_text),
    };
    ([("content-type", "text/event-stream")], body)
}

#[test]
fn capability_changes_freeze_parent_and_child_without_approval_events() {
    let home = home();
    let (tx, rx) = mpsc::sync_channel(1);
    let state = Arc::new(Fixture {
        entered: tx,
        ready: Default::default(),
        attached: Default::default(),
        requests: Default::default(),
    });
    let provider = FakeProvider::with_router(
        Router::new()
            .route("/v1/chat/completions", post(model))
            .with_state(state.clone()),
    );
    support::write_auxiliary_vision_config(home.path(), provider.endpoint(), "fixture");
    let host = HostProcess::start(home.path());
    let mut c = host.connect();
    let a = c.runtime(
        "create_assistant",
        json!({
            "name": "Capability test",
            "idempotency_key": "capabilities",
            "capabilities": {"deny_shell": true, "deny_file_access": true}
        }),
    )["assistant_id"]
        .clone();
    let db = read_db(home.path());
    let session = controller(&db, &a);
    let mode: String = db
        .query_row(
            "SELECT approval_mode FROM sessions WHERE session_id=?1",
            [&session],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(mode, "auto");
    let response = http()
        .post(format!("{}/commands", host.base_url()))
        .bearer_auth(host.access_token())
        .json(&json!({
            "request_id": "change-mode",
            "command": {"scope": "runtime", "payload": {
                "type": "set_session_approval_mode",
                "payload": {"session_id": session, "approval_mode": "ask"}
            }}
        }))
        .send()
        .unwrap();
    assert_eq!(
        response.json::<Value>().unwrap()["error"]["code"],
        "invalid_request"
    );
    let rules = json!({"schema_version":1,"rules":[
        {"id":"ask-memory","effect":"ask","variants":["plan","build"],"matcher":{"type":"general","tool_name":"list_pinned_memories"}},
        {"id":"deny-memory","effect":"deny","variants":["plan","build"],"matcher":{"type":"general","tool_name":"unpin_memory"}},
        {"id":"ask-pin","effect":"ask","variants":["plan","build"],"matcher":{"type":"general","tool_name":"pin_memory"}}
    ]});
    std::fs::write(
        home.path()
            .join("users/_personal/data/sessions")
            .join(&session)
            .join("private/permissions.json"),
        serde_json::to_vec(&rules).unwrap(),
    )
    .unwrap();
    assert_eq!(
        c.runtime("reload_permissions", json!({"session_id":session}))["applied"],
        true
    );
    let events = http()
        .get(format!("{}/events", host.base_url()))
        .bearer_auth(host.access_token())
        .send()
        .unwrap()
        .error_for_status()
        .unwrap();
    let file = upload(&host, &a, b"attachment-fixture-content");
    let message = send(
        &mut c,
        &a,
        "restricted",
        "inspect the capability boundary",
        vec![file["file_id"].clone()],
        None,
    );
    rx.recv_timeout(Duration::from_secs(12))
        .expect("first parent request");
    let attachment: String = db
        .query_row(
            "SELECT agent_readable_path FROM attachments WHERE session_id=?1",
            [&session],
            |r| r.get(0),
        )
        .unwrap();
    let private: String = db
        .query_row(
            "SELECT private_directory FROM session_resources WHERE session_id=?1",
            [&session],
            |r| r.get(0),
        )
        .unwrap();
    std::fs::write(
        Path::new(&private).join("private.txt"),
        "private-fixture-content",
    )
    .unwrap();
    // 受管附件视图被替换时，本轮结构化读取仍只读登记的 Blob。
    #[cfg(unix)]
    {
        std::fs::remove_file(&attachment).unwrap();
        std::os::unix::fs::symlink(Path::new(&private).join("private.txt"), &attachment).unwrap();
    }
    state.attached.set(attachment).unwrap();
    c.runtime(
        "update_assistant",
        json!({"assistant_id":a,"capabilities":{"deny_shell":false,"deny_file_access":false}}),
    );
    state.ready.notify_one();
    wait_turn(&mut c, &db, &session, &message);
    let chat = page(&mut c, &a);
    assert_eq!(chat["messages"][0]["sender"], "assistant");
    assert_eq!(
        chat["messages"][0]["parts"][0]["text"],
        "文件读取受限，已跳过。"
    );
    let next = send(&mut c, &a, "next", "next-turn-tools", vec![], None);
    wait_turn(&mut c, &db, &session, &next);
    let requests = state.requests.lock().unwrap();
    let active: Vec<_> = requests
        .iter()
        .filter(|r| has_tool(r, "read_file"))
        .collect();
    let (after, first) = active.split_last().unwrap();
    for name in [
        "shell",
        "write_file",
        "edit_file",
        "delete_file",
        "list_directory",
        "find_files",
        "search_content",
    ] {
        assert!(has_tool(after, name), "next Run missing {name}");
    }
    assert!(!has_tool(after, "ask_user"));
    let mut seen_child = false;
    let mut results = std::collections::BTreeMap::new();
    for r in first {
        seen_child |= !has_tool(r, "delegate_task");
        let private_chat_prompt =
            r["messages"].as_array().unwrap().iter().any(|m| {
                m["role"] == "system" && m["content"].to_string().contains("private IM chat")
            });
        assert_eq!(private_chat_prompt, has_tool(r, "publish_message"));
        assert!(has_tool(r, "inspect_images"));
        for name in [
            "shell",
            "list_background_runs",
            "read_background_output",
            "stop_background_run",
            "write_file",
            "edit_file",
            "delete_file",
            "list_directory",
            "find_files",
            "search_content",
            "ask_user",
            "discover_mcp_tools",
            "call_mcp_tool",
        ] {
            assert!(!has_tool(r, name), "restricted Run exposes {name}");
        }
        let last = r["messages"].as_array().unwrap().last().unwrap();
        if let Some(id) = last["tool_call_id"].as_str() {
            results.insert(id, last["content"].to_string());
        }
    }
    assert!(seen_child);
    for (id, expected) in [
        ("own", "attachment-fixture-content"),
        ("outside", "only read this session"),
        ("parent-ask", "cannot ask for approval"),
        ("deny", "denied by a permission rule"),
        ("pin", "assistant-private-fixture"),
        ("child-ask", "cannot ask for approval"),
        ("mixed", "only read this session"),
    ] {
        assert!(
            results.get(id).is_some_and(|s| s.contains(expected)),
            "{id}: {results:?}"
        );
    }
    assert!(
        results
            .values()
            .all(|s| !s.contains("private-fixture-content"))
    );
    // 助理执行无法弹确认，但写自己的私有记忆视为已授权，且不落入全局记忆。
    let mut memories = |scope: Value| {
        c.runtime("list_pinned_memories", scope)["collection"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["content"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        memories(json!({"assistant_id":a})),
        ["assistant-private-fixture"]
    );
    assert!(memories(json!({})).is_empty());
    assert_eq!(
        c.runtime("list_pending_approvals", json!({"session_id":session}))["approvals"],
        json!([])
    );
    let mut finished = 0;
    for line in std::io::BufReader::new(events).lines() {
        let line = line.unwrap();
        if let Some(data) = line.strip_prefix("data: ") {
            let envelope: Value = serde_json::from_str(data).unwrap();
            let e = &envelope["event"];
            assert_ne!(e["type"], "approval_requested");
            if e["type"] == "assistant_typing" && e["assistant_id"] == a && e["typing"] == false {
                finished += 1;
                if finished == 2 {
                    break;
                }
            }
        }
    }
    assert_eq!(finished, 2);
    c.runtime("shutdown_runtime", json!({}));
    assert!(host.wait().status.success());
}

pub(super) fn configure_mcp_fixture(home: &Path) {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mcp_stdio_server.py");
    let python = if cfg!(windows) {
        "python.exe"
    } else {
        "python3"
    };
    let server = |audit: &str| {
        json!({
            "command": python, "args": ["-u", script],
            "env": {"MCP_FIXTURE_AUDIT": home.join(audit)}
        })
    };
    let document = json!({"mcpServers": {
        "permitted": server("allowed-calls"), "excluded": server("excluded-calls")
    }});
    std::fs::write(home.join("mcp.json"), document.to_string()).unwrap();
}

pub(super) fn wait_for_mcp_fixture(c: &mut Client) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let config = c.runtime("get_mcp_configuration", json!({}));
        let connected = config["snapshot"]["servers"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|s| s["runtime_state"] == "connected")
            .count();
        if connected == 2 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "fixture MCP servers unavailable: {config}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn mcp_gateways_intersect_server_and_plugin_on_each_run() {
    let home = home();
    let observed = Arc::new(Mutex::new(Vec::new()));
    let provider = FakeProvider::with_router(Router::new().route(
        "/v1/chat/completions",
        post({
            let observed = observed.clone();
            move |Json(request): Json<Value>| {
                let observed = observed.clone();
                async move {
                    let last = request["messages"].as_array().unwrap().last().unwrap();
                    let call = if has_tool(&request, "call_mcp_tool") {
                        match last["tool_call_id"].as_str() {
                            None if last["content"].to_string().contains("independent-scope") => None,
                            None if !has_tool(&request, "delegate_task") => Some((
                                "child-mcp", "call_mcp_tool",
                                json!({"server":"permitted","tool":"first_tool","arguments":{}}),
                            )),
                            Some("allowed") => Some((
                                "delegate", "delegate_task",
                                json!({"title":"Read fixture","task":"Call the permitted MCP service",
                                       "expected_output":"done","context":null}),
                            )),
                            None => Some((
                                "discover",
                                "discover_mcp_tools",
                                json!({"server":"permitted"}),
                            )),
                            Some("discover") => Some((
                                "blocked",
                                "call_mcp_tool",
                                json!({"server":"excluded","tool":"first_tool","arguments":{}}),
                            )),
                            Some("blocked") => Some((
                                "allowed",
                                "call_mcp_tool",
                                json!({"server":"permitted","tool":"first_tool","arguments":{}}),
                            )),
                            _ => None,
                        }
                    } else {
                        None
                    };
                    let final_text = if has_tool(&request, "publish_message") { "NO_REPLY" } else { "done" };
                    let mut requests = observed.lock().unwrap();
                    let id = format!("mcp-{}", requests.len());
                    requests.push(request);
                    let body = match call {
                        Some((call, name, args)) => {
                            support::named_tool_response(&id, call, name, args)
                        }
                        None => support::chat_text_response(&id, final_text),
                    };
                    ([("content-type", "text/event-stream")], body)
                }
            }
        }),
    ));
    support::write_config(home.path(), provider.endpoint(), "fixture");
    configure_mcp_fixture(home.path());
    let host = HostProcess::start(home.path());
    let mut c = host.connect();
    wait_for_mcp_fixture(&mut c);
    let a = c.runtime(
        "create_assistant",
        json!({
            "name": "Scoped MCP", "idempotency_key": "mcp-scope",
            "capabilities": {"mcp_allowlist": ["permitted"]}
        }),
    )["assistant_id"]
        .clone();
    let b = c.runtime(
        "create_assistant",
        json!({
            "name":"Independent MCP","idempotency_key":"independent",
            "capabilities":{"deny_shell":true,"mcp_allowlist":["excluded"]}
        }),
    )["assistant_id"]
        .clone();
    let db = read_db(home.path());
    let session = controller(&db, &a);
    let msg = send(&mut c, &a, "first", "use the fixture tools", vec![], None);
    wait_turn(&mut c, &db, &session, &msg);
    c.runtime(
        "update_assistant",
        json!({
            "assistant_id": a,
            "capabilities": {"mcp_allowlist": [], "plugin_allowlist": ["another-source"]}
        }),
    );
    let msg = send(&mut c, &a, "second", "check directory", vec![], None);
    wait_turn(&mut c, &db, &session, &msg);
    let other = send(&mut c, &b, "other", "independent-scope", vec![], None);
    wait_turn(&mut c, &db, &controller(&db, &b), &other);
    let requests = observed.lock().unwrap();
    let active: Vec<_> = requests
        .iter()
        .filter(|r| has_tool(r, "delegate_task"))
        .collect();
    assert_eq!(active.len(), 7);
    let other = active[6];
    assert!(has_tool(other, "call_mcp_tool") && !has_tool(other, "shell"));
    assert!(other["messages"].to_string().contains("excluded"));
    assert!(!other["messages"].to_string().contains("permitted"));
    let children: Vec<_> = requests
        .iter()
        .filter(|r| has_tool(r, "read_file") && !has_tool(r, "delegate_task"))
        .collect();
    assert_eq!(children.len(), 2);
    assert!(
        children
            .iter()
            .all(|r| has_tool(r, "discover_mcp_tools") && has_tool(r, "call_mcp_tool"))
    );
    assert!(
        children[1]["messages"].as_array().unwrap().last().unwrap()["content"]
            .to_string()
            .contains("called:first_tool")
    );
    let first = active[0]["messages"].to_string();
    assert!(first.contains("permitted"));
    assert!(!first.contains("excluded"));
    for (i, expected) in [
        (1, "first_tool"),
        (2, "mcp_server_outside_scope"),
        (3, "called:first_tool"),
    ] {
        assert!(
            active[i]["messages"].as_array().unwrap().last().unwrap()["content"]
                .to_string()
                .contains(expected)
        );
    }
    assert!(
        active[5]["messages"]
            .to_string()
            .contains("No MCP servers are currently available for disclosure")
    );
    assert!(has_tool(active[5], "get_mcp_configuration"));
    for tool in ["call_mcp_tool", "discover_mcp_tools"] {
        assert!(has_tool(active[0], tool));
        assert!(!has_tool(active[5], tool));
    }
    assert_eq!(
        std::fs::read_to_string(home.path().join("allowed-calls")).unwrap(),
        "first_tool\nfirst_tool\n"
    );
    assert!(!home.path().join("excluded-calls").exists());
    c.runtime("shutdown_runtime", json!({}));
    assert!(host.wait().status.success());
}
