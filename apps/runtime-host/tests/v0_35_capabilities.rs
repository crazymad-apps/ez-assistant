//! v0.35.0 F02 M1：助理能力白名单拆为独立 MCP、独立 Skill、插件三项，以及 v0.34.0 助理升级后
//! 的一次性补全。所有产品操作走 HTTP；只用只读或隔离库模拟“刚升级、尚未补全”的标记。
mod support;

use rusqlite::Connection;
use serde_json::{Value, json};
use support::HostProcess;

fn home(prefix: &str) -> tempfile::TempDir {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.runtime-test");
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

fn capabilities(client: &mut support::Client, assistant_id: &Value) -> Value {
    client.runtime("list_assistants", json!({}))["assistants"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| &item["assistant_id"] == assistant_id)
        .unwrap()["capabilities"]
        .clone()
}

#[test]
fn upgraded_assistants_receive_installed_standalone_skills_exactly_once() {
    let home = home("v0350-capability-backfill-");
    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    let upgraded = client.runtime(
        "create_assistant",
        json!({"name": "升级前", "idempotency_key": "upgraded",
               "capabilities": {"mcp_allowlist": ["files"]}}),
    )["assistant_id"]
        .clone();
    let fresh = client.runtime(
        "create_assistant",
        json!({"name": "新建", "idempotency_key": "fresh", "capabilities": {}}),
    )["assistant_id"]
        .clone();
    let (status, rejected) = client
        .try_request(
            json!({"scope": "runtime", "payload": {"type": "create_assistant", "payload":
            {"name": "非法", "idempotency_key": "invalid",
             "capabilities": {"plugin_allowlist": ["Not A Plugin"]}}}}),
        )
        .unwrap_err();
    assert_eq!(status.as_u16(), 400);
    assert_eq!(rejected["error"]["code"], "invalid_request");
    drop(client);
    host.kill();

    // 模拟 v0_35_0 迁移刚为既有助理写下的补全标记。
    let db_path = home.path().join("users/_personal/data/runtime.sqlite3");
    Connection::open(&db_path)
        .unwrap()
        .execute(
            "INSERT INTO assistant_capability_backfill(assistant_id) VALUES (?1)",
            [upgraded.as_str().unwrap()],
        )
        .unwrap();

    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    let mut expected: Vec<String> = client.runtime("list_skills", json!({}))["snapshot"]["skills"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|skill| skill["plugin_name"].is_null() && skill["enabled"] == true)
        .map(|skill| skill["name"].as_str().unwrap().to_owned())
        .collect();
    expected.sort();
    assert!(expected.iter().any(|name| name == "skill-creator"));
    let upgraded_caps = capabilities(&mut client, &upgraded);
    let mut skills: Vec<String> =
        serde_json::from_value(upgraded_caps["skill_allowlist"].clone()).unwrap();
    skills.sort();
    assert_eq!(
        skills, expected,
        "v0.34.0 中不受限的独立 Skill 升级后仍可用"
    );
    assert_eq!(upgraded_caps["mcp_allowlist"], json!(["files"]));
    assert_eq!(
        capabilities(&mut client, &fresh)["skill_allowlist"],
        json!([]),
        "未带标记的助理不补全"
    );
    let pending: i64 = Connection::open(&db_path)
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM assistant_capability_backfill",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(pending, 0, "补全只做一次");

    // 主人收窄后再次重启，不会被补全覆盖。
    client.runtime(
        "update_assistant",
        json!({"assistant_id": upgraded, "capabilities": {"mcp_allowlist": ["files"]}}),
    );
    drop(client);
    host.kill();
    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    assert_eq!(
        capabilities(&mut client, &upgraded),
        json!({"deny_shell": false, "deny_file_access": false, "mcp_allowlist": ["files"],
               "skill_allowlist": [], "plugin_allowlist": []})
    );
}

/// 助理的系统提示只列名单内的 Skill；名单修改后随下一条输入通知一次，不改系统提示。
#[test]
fn assistant_prompt_lists_only_allowed_skills_and_follows_changes() {
    let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let provider = support::FakeProvider::with_router(axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post({
            let requests = requests.clone();
            move |axum::Json(request): axum::Json<Value>| {
                let requests = requests.clone();
                async move {
                    let mut requests = requests.lock().unwrap();
                    requests.push(request["messages"].to_string());
                    let id = format!("reply-{}", requests.len());
                    (
                        [("content-type", "text/event-stream")],
                        support::chat_text_response(&id, "NO_REPLY"),
                    )
                }
            }
        }),
    ));
    let home = home("v0350-capability-prompt-");
    support::write_config(home.path(), provider.endpoint(), "offline");
    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    client.runtime("reload_config", json!({}));
    let assistant = client.runtime(
        "create_assistant",
        json!({"name": "日常", "idempotency_key": "daily",
               "capabilities": {"skill_allowlist": ["skill-creator"]}}),
    )["assistant_id"]
        .clone();
    let prompt_for = |client: &mut support::Client, text: &str| -> String {
        client.runtime(
            "send_assistant_message",
            json!({"assistant_id": assistant, "idempotency_key": text,
                   "parts": [{"type": "text", "text": text}]}),
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            if let Some(found) = requests.lock().unwrap().iter().find(|r| r.contains(text)) {
                return found.clone();
            }
            assert!(
                std::time::Instant::now() < deadline,
                "no request for {text}"
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    };
    let listed = |prompt: &str, name: &str| prompt.contains(&format!("<skill name=\\\"{name}\\\""));
    let first = prompt_for(&mut client, "第一轮");
    assert!(listed(&first, "skill-creator"), "{first}");
    assert!(
        !listed(&first, "ez-assistant-guide"),
        "名单外的 Skill 不进入提示"
    );

    client.runtime(
        "update_assistant",
        json!({"assistant_id": assistant, "capabilities": {"skill_allowlist": ["ez-assistant-guide"]}}),
    );
    let second = prompt_for(&mut client, "第二轮");
    let parts = |prompt: &str| -> (String, String) {
        let messages: Vec<Value> = serde_json::from_str(prompt).unwrap();
        (
            messages[0].to_string(),
            messages.last().unwrap().to_string(),
        )
    };
    let (first_system, _) = parts(&first);
    let (system, input) = parts(&second);
    assert_eq!(system, first_system, "系统提示保持冻结");
    assert!(listed(&input, "ez-assistant-guide") && !listed(&input, "skill-creator"));

    // 名单没有再变化时不重复追加。
    let (_, input) = parts(&prompt_for(&mut client, "第三轮"));
    assert!(!input.contains("skill_directory"), "{input}");
}
