//! 个人版 Host M0。用只读 SQLite 查出内部主控作为执行夹具，所有产品操作均走 HTTP。
mod support;

use axum::{Json, Router, routing::post};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::{
    sync::{Arc, mpsc},
    time::Duration,
};
use support::{Client, FakeProvider, HostProcess};

fn run(client: &mut Client, session: &str, key: &str) -> String {
    client.submit_started_input(
        json!({"session_id":session,"message":key,"variant":"build","idempotency_key":key}),
    )["run"]["run_id"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn assistants_keep_private_controllers_and_apply_saved_models_at_run_boundaries() {
    let (send, received) = mpsc::channel();
    let release = Arc::new(tokio::sync::Notify::new());
    let provider = FakeProvider::with_router(Router::new().route(
        "/v1/chat/completions",
        post({
            let release = release.clone();
            let sequence = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            move |Json(request): Json<Value>| {
                let response_id = format!(
                    "assistant-test-{}",
                    sequence.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                );
                let send = send.clone();
                let release = release.clone();
                async move {
                    let model = request["model"].as_str().unwrap();
                    let messages = request["messages"].as_array().unwrap();
                    let text = messages.last().unwrap()["content"].to_string();
                    // 两个主控在重启后都会自检，本用例只观察显式提交的输入。
                    if !text.contains("The Runtime Host has restarted") {
                        send.send(model.to_owned()).unwrap();
                    }
                    if text.contains("hold-first") || text.contains("hold-queued") {
                        release.notified().await;
                    }
                    (
                        [("content-type", "text/event-stream")],
                        support::chat_text_response(&response_id, "done"),
                    )
                }
            }
        }),
    ));
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.runtime-test");
    std::fs::create_dir_all(&root).unwrap();
    let mut home = tempfile::Builder::new()
        .prefix("v0340-assistant-http-")
        .tempdir_in(root)
        .unwrap();
    if std::env::var_os("EZ_ASSISTANT_KEEP_TEST_FIXTURES").is_some() {
        home.disable_cleanup(true);
    }
    support::write_config(home.path(), provider.endpoint(), "fixture-key");
    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    client.runtime("reload_config", json!({}));
    // F03 起不再自动创建旧主控；用一个协作会话作为协作侧唯一可见会话的对照。
    let old =
        client.runtime("create_session", json!({"title":"协作对照"}))["session"]["session_id"]
            .clone();
    let before = client.runtime("list_sessions", json!({}));
    let default_model = client.runtime("get_model_settings", json!({}))["default_model"].clone();
    let mut alternate = default_model.clone();
    alternate["model_id"] = json!("offline-alternate");
    let create = json!({"name":" 采购 ","idempotency_key":"create-a"});
    let a = client.runtime("create_assistant", create.clone());
    assert_eq!(a["name"], "采购");
    assert_eq!(a, client.runtime("create_assistant", create.clone()));
    assert!(a.get("controller_session_id").is_none());
    let b = client.runtime(
        "create_assistant",
        json!({"name":"采购","model_selection":default_model,"idempotency_key":"create-b"}),
    );
    assert_ne!(a["assistant_id"], b["assistant_id"]);
    assert_eq!(before, client.runtime("list_sessions", json!({})));
    assert_eq!(
        client.runtime("list_assistants", json!({}))["assistants"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let db = Connection::open_with_flags(
        home.path().join("users/_personal/data/runtime.sqlite3"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let main = |a: &Value| {
        db.query_row(
            "SELECT session_id FROM sessions WHERE assistant_id=?1 AND role='controller'",
            [a["assistant_id"].as_str().unwrap()],
            |r| r.get::<_, String>(0),
        )
        .unwrap()
    };
    let session = main(&a);
    let b_session = main(&b);
    assert_ne!(session, b_session);
    let first = run(&mut client, &session, "hold-first");
    let observed = || received.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(observed(), "offline-model");
    client.runtime(
        "update_assistant",
        json!({"assistant_id":a["assistant_id"],"model_selection":alternate}),
    );
    client.runtime(
        "update_assistant",
        json!({"assistant_id":a["assistant_id"],"model_selection":null}),
    );
    let settings = json!({"deny_shell":true,"deny_file_access":true,"mcp_allowlist":[],"skill_allowlist":[],"plugin_allowlist":["p"]});
    let updated = client.runtime(
        "update_assistant",
        json!({
            "assistant_id": a["assistant_id"],
            "name": "新名称",
            "model_selection": alternate,
            "capabilities": settings,
        }),
    );
    assert_eq!(updated["model_selection"], alternate);
    assert_eq!(updated["capabilities"], settings);
    let active_model: Option<String> = db
        .query_row(
            "SELECT model_id FROM sessions WHERE session_id=?1",
            [&session],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(active_model, None);
    release.notify_one();
    client.wait_for_status("first model", &session, &first, &["completed"]);
    drop(db);
    drop(client);
    host.kill();

    // 先前已保存的选择在重启后仍可读；冷装配从完整历史应用，协作侧只看到对照会话。
    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    assert_eq!(client.runtime("create_assistant", create), updated);
    let visible = client.runtime("list_sessions", json!({}))["sessions"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0]["session_id"], old);
    let search = client.runtime(
        "search_conversation_history",
        json!({"session_id":old,"query":"hold-first","scope":"global","offset":0,"limit":10}),
    );
    assert_eq!(search["items"], json!([]));
    // 冷启动后读取之前保存的模型。在 Run 活动时先排入下一条输入，再改回跟随默认。
    let held = run(&mut client, &session, "hold-queued");
    assert_eq!(observed(), "offline-alternate");
    let queued = client.runtime(
        "submit_input",
        json!({
            "session_id": session, "message": "next in queue", "variant": "build",
            "idempotency_key": "next-queued",
        }),
    );
    assert!(queued["run"].is_null());
    client.runtime(
        "update_assistant",
        json!({"assistant_id":a["assistant_id"],"model_selection":null}),
    );
    release.notify_one();
    client.wait_for_status("preexisting run", &session, &held, &["completed"]);
    let claimed = client.wait_for_input_run(&session, queued["input_id"].as_str().unwrap());
    assert_eq!(observed(), "offline-model");
    client.wait_for_status(
        "queued run",
        &session,
        claimed["run_id"].as_str().unwrap(),
        &["completed"],
    );
    client.runtime("set_default_model", json!({"selection":alternate}));
    let changed = run(&mut client, &session, "changed-default");
    assert_eq!(observed(), "offline-alternate");
    client.wait_for_status("changed default", &session, &changed, &["completed"]);
    let id = run(&mut client, &b_session, "pinned-model");
    assert_eq!(observed(), "offline-model");
    client.wait_for_status("pinned", &b_session, &id, &["completed"]);
    eprintln!(
        "verified Host {} home {}",
        host.base_url(),
        home.path().display()
    );
}
