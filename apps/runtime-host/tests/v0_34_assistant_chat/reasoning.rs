//! 助理的聊天与工作思考强度（2026-12-16 用户要求）：实际请求、降档、续用与重启后保留。
use super::*;

/// 收到的每个请求按“工作会话／聊天”与强度记录；聊天先建工作会话再派工。
/// 回复与工具调用 ID 在会话内不得重复。
fn respond(seen: &Mutex<Vec<(bool, Value)>>, request: &Value) -> String {
    let has = |name: &str| {
        request["tools"]
            .as_array()
            .is_some_and(|tools| tools.iter().any(|tool| tool["function"]["name"] == name))
    };
    let work = has("report_to_controller");
    if work || has("create_work_session") {
        seen.lock()
            .unwrap()
            .push((work, request["reasoning_effort"].clone()));
    }
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let last = request["messages"].as_array().unwrap().last().unwrap();
    let id = last["tool_call_id"].as_str().unwrap_or_default();
    let call = |id: &str, name: &str, args: Value| {
        support::named_tool_response(&format!("r-{n}"), &format!("{id}-{n}"), name, args)
    };
    if work {
        return if id.starts_with("goal") {
            support::chat_text_response(&format!("r-{n}"), "done")
        } else {
            call(
                "goal",
                "update_goal",
                json!({"status":"complete","summary":"done"}),
            )
        };
    }
    if id.starts_with("create") {
        let created: Value = serde_json::from_str(last["content"].as_str().unwrap()).unwrap();
        return call(
            "send",
            "send_to_work_session",
            json!({"session_id":created,"message":"核对"}),
        );
    }
    if last["role"] == "user" && last["content"].to_string().contains("DISPATCH") {
        return call("create", "create_work_session", json!({"title":"核对"}));
    }
    support::chat_text_response(&format!("r-{n}"), "NO_REPLY")
}

#[test]
fn chat_and_work_requests_use_the_selected_reasoning_effort() {
    let home = home();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let provider = FakeProvider::with_router(Router::new().route(
        "/v1/chat/completions",
        post(move |Json(request): Json<Value>| {
            let body = respond(&log, &request);
            async move { ([("content-type", "text/event-stream")], body) }
        }),
    ));
    let parameters = |efforts: Value| {
        let mut value = support::model_parameters(false, true, "unsupported");
        value["context_window_tokens"]["value"] = json!(65536);
        value["reasoning_efforts"] = efforts;
        value["default_reasoning_effort"] = json!("low");
        value
    };
    support::write_model_fixture(
        home.path(),
        vec![support::provider_fixture(
            provider.endpoint(),
            "offline",
            "local",
            "chat_completions",
            vec![
                json!({"model_id":"offline-model","purpose":"default",
                    "parameters":parameters(json!({"low":"low","high":"high","max":"max"}))}),
                json!({"model_id":"offline-alternate",
                    "parameters":parameters(json!({"low":"low","medium":"medium"}))}),
            ],
        )],
    );
    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    let db = Connection::open(db_path(home.path())).unwrap();
    let assistant = create(&mut client, "reasoning");
    let main = controller(&db, &assistant);
    let turn = |client: &mut Client, key: &str, text: &str, work: bool| -> Vec<Value> {
        seen.lock().unwrap().clear();
        let sent = send(client, &assistant, key, text, vec![], None);
        wait_turn(client, &db, &main, &sent);
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            let found: Vec<Value> = seen
                .lock()
                .unwrap()
                .iter()
                .filter(|(is_work, _)| *is_work == work)
                .map(|(_, effort)| effort.clone())
                .collect();
            if !found.is_empty() {
                return found;
            }
            assert!(Instant::now() < deadline, "no request for {key}");
            std::thread::sleep(Duration::from_millis(30));
        }
    };
    let all = |efforts: Vec<Value>, expected: Value| {
        assert!(
            efforts.iter().all(|e| *e == expected),
            "{efforts:?} != {expected}"
        );
    };

    all(turn(&mut client, "default", "hello", false), json!("low"));
    // 只改强度也在下一条消息生效；未单独选择工作模型时，工作会话跟随聊天强度。
    let saved = client.runtime(
        "update_assistant",
        json!({"assistant_id":assistant,"reasoning_effort":"max","work_reasoning_effort":"low"}),
    );
    assert_eq!(saved["reasoning_effort"], "max");
    all(turn(&mut client, "chat", "hello", false), json!("max"));
    all(turn(&mut client, "work", "DISPATCH", true), json!("max"));

    // 工作模型单独选择强度；聊天模型换成不支持 max 的模型时取较低档位，保存值不变。
    let mut model = client.runtime("get_model_settings", json!({}))["default_model"].clone();
    let original = model.clone();
    model["model_id"] = json!("offline-alternate");
    let saved = client.runtime(
        "update_assistant",
        json!({"assistant_id":assistant,"model_selection":model,
               "work_model_selection":original,"work_reasoning_effort":"high"}),
    );
    assert_eq!(saved["reasoning_effort"], "max");
    all(turn(&mut client, "lower", "hello", false), json!("medium"));
    all(turn(&mut client, "own", "DISPATCH", true), json!("high"));

    // 重启后保留；显式 null 恢复模型默认。
    drop(host);
    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    let saved = client.runtime("list_assistants", json!({}))["assistants"][0].clone();
    assert_eq!(saved["reasoning_effort"], "max");
    assert_eq!(saved["work_reasoning_effort"], "high");
    client.runtime(
        "update_assistant",
        json!({"assistant_id":assistant,"reasoning_effort":null}),
    );
    // 重启提醒可能先用旧设置执行一轮，只看本条消息的请求。
    let efforts = turn(&mut client, "reset", "hello", false);
    assert_eq!(efforts.last(), Some(&json!("low")), "{efforts:?}");
}
