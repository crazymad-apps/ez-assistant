//! v0.36.0 F05 M1：委托办理由接待聊天自行安排后台工作（C1、C4）。
//!
//! 正式 Runtime Host 进程 + 本地假钉钉 + 可编排假模型，在 `.runtime-test/` 隔离目录验证：
//! 任务经关卡一放行后才送达工作会话（派工那一轮已结束），汇报经关卡二放行后以确认后的内部输入
//! 回到接待聊天并答复联系人；主人聊天不经手这件事。
#[path = "support/dingtalk.rs"]
mod dingtalk;
mod support;

use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{Json, Router, routing::post};
use dingtalk::{FakeDingTalk, bot_message, text_body};
use serde_json::{Value, json};
use support::{Client, FakeProvider, HostProcess};

const CLIENT_ID: &str = "ding-f05-app";
const SECRET: &str = "fixture-f05-secret";
const OWNER: &str = "064907000000000501";
const ZHANG: &str = "064907000000000502";
const WAIT: Duration = Duration::from_secs(30);
const TASK: &str = "TASK-整理报价表";
const RESULT: &str = "RESULT-报价表已整理";

fn home(prefix: &str) -> tempfile::TempDir {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.runtime-test");
    std::fs::create_dir_all(&root).unwrap();
    let mut home = tempfile::Builder::new()
        .prefix(prefix)
        .tempdir_in(root)
        .unwrap();
    if std::env::var_os("EZ_ASSISTANT_KEEP_TEST_FIXTURES").is_some() {
        home.disable_cleanup(true);
    }
    home
}

fn wait_until<T>(what: &str, mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(value) = probe() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn channel(client: &mut Client, command_type: &str, payload: Value) -> Value {
    client
        .try_request(json!({
            "scope": "assistant_channel",
            "payload": {"type": command_type, "payload": payload}
        }))
        .unwrap_or_else(|(status, body)| panic!("{command_type} failed ({status}): {body}"))
        ["payload"]["payload"]
        .clone()
}

fn send_dingtalk_text(fake: &FakeDingTalk, staff: &str, nick: &str, msg_id: &str, content: &str) {
    let mut data = bot_message(CLIENT_ID, staff, msg_id, "text", text_body(content));
    data["senderNick"] = json!(nick);
    fake.push_bot_message(&data);
}

fn sent_to(fake: &FakeDingTalk, staff: &str) -> Vec<String> {
    fake.sent_messages()
        .into_iter()
        .filter(|sent| sent.user_ids.iter().any(|id| id == staff))
        .map(|sent| {
            sent.msg_param["content"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        })
        .collect()
}

fn confirmations(client: &mut Client, assistant: &Value) -> Vec<Value> {
    client.runtime(
        "list_assistant_confirmations",
        json!({"assistant_id": assistant}),
    )["confirmations"]
        .as_array()
        .unwrap()
        .clone()
}

fn tool_names(request: &Value) -> Vec<String> {
    let mut names: Vec<String> = request["tools"]
        .as_array()
        .map(|tools| {
            tools
                .iter()
                .filter_map(|t| t["function"]["name"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

fn last_message(request: &Value) -> Value {
    request["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .clone()
}

/// 提取 OpenAI Chat Completions 消息的非转义正文，兼容字符串与分段数组两种编码。
fn message_text(message: &Value) -> String {
    match &message["content"] {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        other => other.to_string(),
    }
}

/// OpenAI `role="tool"` 消息只带 `tool_call_id`，从前序 assistant `tool_calls` 反查工具名。
fn last_tool_name(request: &Value) -> Option<String> {
    let messages = request["messages"].as_array()?;
    let last = messages.last()?;
    let call_id = last["tool_call_id"].as_str()?;
    for msg in messages.iter().rev().skip(1) {
        if let Some(calls) = msg["tool_calls"].as_array() {
            for call in calls {
                if call["id"].as_str() == Some(call_id) {
                    return call["function"]["name"].as_str().map(str::to_owned);
                }
            }
        }
    }
    None
}

fn connect_and_pair(
    client: &mut Client,
    fake: &FakeDingTalk,
    assistant: &Value,
    reception: Value,
) -> Value {
    channel(
        client,
        "connect",
        json!({
            "assistant_id": assistant,
            "credentials": {
                "platform": "dingtalk",
                "client_id": CLIENT_ID,
                "client_secret": SECRET
            }
        }),
    );
    fake.wait_connections(1, WAIT);
    let listed = channel(client, "list", json!({"assistant_id": assistant}));
    let channel_id = listed["channels"][0]["channel_id"].clone();
    let code = channel(client, "start_pairing", json!({"channel_id": channel_id}))["code"]
        .as_str()
        .unwrap()
        .to_owned();
    send_dingtalk_text(fake, OWNER, "陈主人", "pair-owner", &code);
    fake.wait_sent(1, WAIT);
    channel(
        client,
        "update_reception",
        json!({"channel_id": channel_id, "reception": reception}),
    );
    channel_id
}

fn scripted_provider(
    handler: impl Fn(usize, &Value) -> String + Send + Sync + 'static,
) -> (FakeProvider, Arc<Mutex<Vec<Value>>>) {
    let requests = Arc::new(Mutex::new(Vec::<Value>::new()));
    let logged = requests.clone();
    let handler = Arc::new(handler);
    let provider = FakeProvider::with_router(Router::new().route(
        "/v1/chat/completions",
        post(move |Json(request): Json<Value>| {
            let logged = logged.clone();
            let handler = handler.clone();
            async move {
                let n = {
                    let mut guard = logged.lock().unwrap();
                    guard.push(request.clone());
                    guard.len()
                };
                let body = handler(n, &request);
                ([("content-type", "text/event-stream")], body)
            }
        }),
    ));
    (provider, requests)
}

fn is_reception(tools: &[String]) -> bool {
    tools.iter().any(|t| t == "send_to_work_session")
        && tools.iter().any(|t| t == "delegate_to_owner_assistant")
}

fn is_work(tools: &[String]) -> bool {
    tools.iter().any(|t| t == "ask_user") && !tools.iter().any(|t| t == "publish_message")
}

#[test]
fn delegated_work_passes_both_gates_and_answers_in_the_original_chat() {
    let (provider, requests) = scripted_provider(|n, request| {
        let tools = tool_names(request);
        let last = last_message(request);
        let last_text = message_text(&last);
        let last_tool = last_tool_name(request);
        // 工作会话按 Goal 执行：交付结果，再完成 Goal；最终回复不转交（v0.37.1 F02）。
        if is_work(&tools) {
            match last_tool.as_deref() {
                Some("update_goal") => {
                    return support::chat_text_response(&format!("w-{n}"), "done");
                }
                Some("report_to_controller") => {
                    return support::named_tool_response(
                        &format!("w-{n}"),
                        &format!("goal-{n}"),
                        "update_goal",
                        json!({"status": "complete", "summary": "done"}),
                    );
                }
                _ if last_text.contains(TASK) => {
                    return support::named_tool_response(
                        &format!("w-{n}"),
                        &format!("report-{n}"),
                        "report_to_controller",
                        json!({"message": RESULT}),
                    );
                }
                _ => {}
            }
        }
        if is_reception(&tools) {
            match last_tool.as_deref() {
                Some("create_work_session") => {
                    let id: Value = serde_json::from_str(&last_text).unwrap();
                    return support::named_tool_response(
                        &format!("r-{n}"),
                        &format!("c-{n}"),
                        "send_to_work_session",
                        json!({"session_id": id, "message": TASK}),
                    );
                }
                Some(_) => return support::chat_text_response(&format!("r-{n}"), "NO_REPLY"),
                None => {}
            }
            if last_text.contains("请整理报价表") {
                return support::named_tool_response(
                    &format!("r-{n}"),
                    &format!("c-{n}"),
                    "create_work_session",
                    json!({"title": "整理报价"}),
                );
            }
            if last_text.contains("Report from your background work") && last_text.contains(RESULT)
            {
                return support::named_tool_response(
                    &format!("r-{n}"),
                    &format!("c-{n}"),
                    "publish_message",
                    json!({"parts": [{"type": "text", "text": "报价表已整理好"}]}),
                );
            }
        }
        support::chat_text_response(&format!("idle-{n}"), "NO_REPLY")
    });

    let fake = FakeDingTalk::start(CLIENT_ID, SECRET, &[OWNER, ZHANG]);
    let home = home("v0360-f05-delegate-");
    support::write_config(home.path(), provider.endpoint(), "offline");
    let host = HostProcess::start_with_env(
        home.path(),
        &[("EZ_ASSISTANT_DINGTALK_BASE_URL", fake.base_url())],
    );
    let mut client = host.connect();
    client.runtime("reload_config", json!({}));
    let assistant = client.runtime(
        "create_assistant",
        json!({"name": "报价助理", "idempotency_key": "f05-delegate"}),
    )["assistant_id"]
        .clone();
    connect_and_pair(
        &mut client,
        &fake,
        &assistant,
        json!({
            "enabled": true,
            "mode": "delegate",
            "confirm_delegation": true,
            "confirm_delivery": true,
            "permissions": {
                "deny_shell": false,
                "deny_file_access": false,
                "mcp_allowlist": [],
                "skill_allowlist": [],
                "plugin_allowlist": []
            }
        }),
    );

    send_dingtalk_text(&fake, ZHANG, "张三", "f05-ask", "请整理报价表");
    let task = wait_until("task waits for the owner", || {
        confirmations(&mut client, &assistant)
            .into_iter()
            .find(|c| c["purpose"] == "work")
    });
    assert_eq!(task["kind"], "delegation");
    assert!(task["message"].as_str().unwrap().contains(TASK));
    // 派工那一轮已结束，放行后任务仍能送达工作会话。
    wait_until("reception turn finished", || {
        requests
            .lock()
            .unwrap()
            .iter()
            .any(|r| {
                is_reception(&tool_names(r))
                    && message_text(&last_message(r)).contains("pending_owner_confirmation")
            })
            .then_some(())
    });
    std::thread::sleep(Duration::from_millis(300));
    client.runtime(
        "resolve_assistant_confirmation",
        json!({
            "confirmation_id": task["confirmation_id"],
            "action": {"type": "approve"}
        }),
    );

    let report = wait_until("result waits for the owner", || {
        confirmations(&mut client, &assistant)
            .into_iter()
            .find(|c| c["purpose"] == "work_result")
    });
    assert_eq!(report["kind"], "delivery");
    assert!(report["message"].as_str().unwrap().contains(RESULT));
    assert!(
        sent_to(&fake, ZHANG)
            .iter()
            .all(|text| !text.contains("报价表已整理好"))
    );
    client.runtime(
        "resolve_assistant_confirmation",
        json!({
            "confirmation_id": report["confirmation_id"],
            "action": {"type": "send"}
        }),
    );
    wait_until("contact receives the answer", || {
        sent_to(&fake, ZHANG)
            .into_iter()
            .find(|text| text.contains("报价表已整理好"))
    });

    let owner_saw_work = requests.lock().unwrap().iter().any(|r| {
        tool_names(r).iter().any(|t| t == "deliver_to_contact")
            && message_text(&last_message(r)).contains("请整理报价表")
    });
    assert!(
        !owner_saw_work,
        "the owner chat must not handle delegated work"
    );
    assert!(confirmations(&mut client, &assistant).is_empty());
    drop(client);
    host.kill();
}

#[test]
fn digest_interval_is_saved_with_the_assistant() {
    let (provider, _) =
        scripted_provider(|n, _| support::chat_text_response(&format!("idle-{n}"), "NO_REPLY"));
    let home = home("v0360-f05-digest-");
    support::write_config(home.path(), provider.endpoint(), "offline");
    let listed = |client: &mut Client| {
        client.runtime("list_assistants", json!({}))["assistants"][0]["digest_interval_minutes"]
            .clone()
    };
    {
        let host = HostProcess::start(home.path());
        let mut client = host.connect();
        let created = client.runtime(
            "create_assistant",
            json!({"name": "汇总助理", "idempotency_key": "f05-digest", "digest_interval_minutes": 30}),
        );
        assert_eq!(created["digest_interval_minutes"], 30);
        let updated = client.runtime(
            "update_assistant",
            json!({"assistant_id": created["assistant_id"], "digest_interval_minutes": 0}),
        );
        assert_eq!(updated["digest_interval_minutes"], 0);
        client.runtime("shutdown_runtime", json!({}));
        assert!(host.wait().status.success());
    }
    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    assert_eq!(listed(&mut client), 0, "kept across restarts");
    client.runtime("shutdown_runtime", json!({}));
    assert!(host.wait().status.success());
}
