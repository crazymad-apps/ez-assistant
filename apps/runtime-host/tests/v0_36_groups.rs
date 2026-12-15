//! v0.36.0 F02 M0/M1：内置群经正式 Host 命令建群、发言（含群文件）、转交并在群里回复，
//! 重启后保留，解散释放群文件。
//!
//! 正式 Runtime Host 进程 + 可编排假模型，在 `.runtime-test/` 隔离目录验证。
mod support;

use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{Json, Router, routing::post};
use reqwest::blocking::{
    Client as Http,
    multipart::{Form, Part},
};
use serde_json::{Value, json};
use support::{Client, FakeProvider, HostProcess};

const WAIT: Duration = Duration::from_secs(30);

fn home(prefix: &str) -> tempfile::TempDir {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.runtime-test");
    std::fs::create_dir_all(&root).unwrap();
    tempfile::Builder::new()
        .prefix(prefix)
        .tempdir_in(root)
        .unwrap()
}

fn http() -> Http {
    Http::builder()
        .no_proxy()
        .default_headers(support::compatibility_headers())
        .timeout(Duration::from_secs(18))
        .build()
        .unwrap()
}

fn file_url(host: &HostProcess, group: &Value, file: &Value) -> String {
    format!(
        "{}/assistant-groups/{}/files/{}/download",
        host.base_url(),
        group.as_str().unwrap(),
        file.as_str().unwrap()
    )
}

/// 群来信用 `publish_message` 回复一次，其余静默；记录群来信正文供断言。
fn provider(seen: Arc<Mutex<Vec<String>>>) -> FakeProvider {
    let count = Arc::new(Mutex::new(0_usize));
    FakeProvider::with_router(Router::new().route(
        "/v1/chat/completions",
        post(move |Json(request): Json<Value>| {
            let count = count.clone();
            let seen = seen.clone();
            async move {
                let n = {
                    let mut guard = count.lock().unwrap();
                    *guard += 1;
                    *guard
                };
                let last = request["messages"]
                    .as_array()
                    .and_then(|m| m.last())
                    .cloned()
                    .unwrap_or_default();
                let body = if last["role"] == "user" && last.to_string().contains("群「") {
                    seen.lock().unwrap().push(last.to_string());
                    support::named_tool_response(
                        &format!("r-{n}"),
                        &format!("c-{n}"),
                        "publish_message",
                        json!({"parts": [{"type": "text", "text": "收到"}]}),
                    )
                } else {
                    support::chat_text_response(&format!("idle-{n}"), "NO_REPLY")
                };
                ([("content-type", "text/event-stream")], body)
            }
        }),
    ))
}

fn assistant_replies(client: &mut Client, group: &Value) -> usize {
    client.runtime(
        "get_assistant_group_chat",
        json!({"group_id": group, "limit": 50}),
    )["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["sender"]["type"] == "assistant")
        .count()
}

#[test]
fn group_messages_reach_every_assistant_and_survive_restart() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let provider = provider(seen.clone());
    let home = home("v0360-f02-groups-");
    support::write_config(home.path(), provider.endpoint(), "offline");
    let (group, file) = {
        let host = HostProcess::start(home.path());
        let mut client = host.connect();
        let ids: Vec<Value> = ["甲", "乙"]
            .iter()
            .map(|name| {
                client.runtime(
                    "create_assistant",
                    json!({"name": name, "idempotency_key": format!("f02-{name}")}),
                )["assistant_id"]
                    .clone()
            })
            .collect();
        let group = client.runtime(
            "create_assistant_group",
            json!({"assistant_ids": ids, "idempotency_key": "f02-group"}),
        );
        assert_eq!(group["name"], "甲、乙");
        let group_id = group["group_id"].clone();
        let uploaded: Value = http()
            .post(format!(
                "{}/assistant-groups/{}/files",
                host.base_url(),
                group_id.as_str().unwrap()
            ))
            .bearer_auth(host.access_token())
            .multipart(Form::new().part(
                "file",
                Part::bytes(&b"group brief"[..]).file_name("brief.txt"),
            ))
            .send()
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .unwrap();
        let file = uploaded["file_id"].clone();
        let sent = client.runtime(
            "send_assistant_group_message",
            json!({
                "group_id": group_id,
                "parts": [
                    {"type": "text", "text": "大家好"},
                    {"type": "file", "file_id": file}
                ],
                "idempotency_key": "f02-hello"
            }),
        );
        assert_eq!(sent["sender"]["type"], "owner");
        assert_eq!(sent["parts"][1]["file"]["original_name"], "brief.txt");
        let deadline = Instant::now() + WAIT;
        while assistant_replies(&mut client, &group_id) < 2 {
            assert!(
                Instant::now() < deadline,
                "both assistants reply in the group"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        {
            let seen = seen.lock().unwrap();
            assert!(
                seen.len() >= 2 && seen.iter().all(|t| t.contains("文件 brief.txt：")),
                "each member receives the group file: {seen:?}"
            );
        }
        client.runtime("shutdown_runtime", json!({}));
        assert!(host.wait().status.success());
        (group_id, file)
    };
    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    let listed = client.runtime("list_assistant_groups", json!({}));
    assert_eq!(listed["groups"][0]["group_id"], group);
    assert_eq!(listed["groups"][0]["members"].as_array().unwrap().len(), 2);
    assert_eq!(
        assistant_replies(&mut client, &group),
        2,
        "kept across restarts"
    );
    let body = http()
        .get(file_url(&host, &group, &file))
        .bearer_auth(host.access_token())
        .send()
        .unwrap()
        .error_for_status()
        .unwrap()
        .bytes()
        .unwrap();
    assert_eq!(
        body.as_ref(),
        b"group brief",
        "group file kept across restarts"
    );
    client.runtime("delete_assistant_group", json!({"group_id": group}));
    let gone = http()
        .get(file_url(&host, &group, &file))
        .bearer_auth(host.access_token())
        .send()
        .unwrap();
    assert!(
        !gone.status().is_success(),
        "dissolving releases group files"
    );
    assert!(
        client.runtime("list_assistant_groups", json!({}))["groups"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    client.runtime("shutdown_runtime", json!({}));
    assert!(host.wait().status.success());
}
