//! v0.35.0 F01 M1：正式 Host 连接假钉钉服务，验证连接管理（A1）与自动重连（A10）。
//!
//! Host 通过测试专用环境变量把钉钉入口指向本地假服务；Runtime Home 建在 `.runtime-test/` 下。
#[path = "support/dingtalk.rs"]
mod dingtalk;
mod support;

use std::time::{Duration, Instant};

use dingtalk::FakeDingTalk;
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use support::{Client, HostProcess};

const CLIENT_ID: &str = "ding-fake-app";
const SECRET: &str = "fixture-dingtalk-secret";
const OWNER: &str = "064907000000000001";
const WAIT: Duration = Duration::from_secs(15);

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

fn start(home: &std::path::Path, base_url: &str) -> HostProcess {
    HostProcess::start_with_env(home, &[("EZ_ASSISTANT_DINGTALK_BASE_URL", base_url)])
}

fn channel(client: &mut Client, command_type: &str, payload: Value) -> Result<Value, (u16, Value)> {
    client
        .try_request(json!({
            "scope": "assistant_channel",
            "payload": {"type": command_type, "payload": payload},
        }))
        .map(|result| {
            assert_eq!(result["scope"], "assistant_channel");
            assert_eq!(result["payload"]["type"], command_type);
            result["payload"]["payload"].clone()
        })
        .map_err(|(status, body)| (status.as_u16(), body))
}

fn list(client: &mut Client, assistant_id: &Value) -> Vec<Value> {
    channel(client, "list", json!({"assistant_id": assistant_id})).unwrap()["channels"]
        .as_array()
        .unwrap()
        .clone()
}

fn connect(client: &mut Client, assistant_id: &Value, secret: &str) -> Result<Value, (u16, Value)> {
    channel(
        client,
        "connect",
        json!({
            "assistant_id": assistant_id,
            "credentials": {"platform": "dingtalk", "client_id": CLIENT_ID, "client_secret": secret},
        }),
    )
}

fn create_assistant(client: &mut Client, name: &str) -> Value {
    client.runtime(
        "create_assistant",
        json!({"name": name, "idempotency_key": format!("create-{name}")}),
    )["assistant_id"]
        .clone()
}

/// 轮询连接列表，直到唯一连接满足条件；返回满足时的快照。
fn wait_channel(
    client: &mut Client,
    assistant_id: &Value,
    ready: impl Fn(&Value) -> bool,
) -> Value {
    let deadline = Instant::now() + WAIT;
    loop {
        let channels = list(client, assistant_id);
        if let [only] = channels.as_slice()
            && ready(only)
        {
            return only.clone();
        }
        assert!(
            Instant::now() < deadline,
            "channel did not reach state: {channels:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn wait_for(what: &str, ready: impl Fn() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !ready() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn connect_verifies_credentials_hides_secret_and_enforces_one_app_per_assistant() {
    let fake = FakeDingTalk::start(CLIENT_ID, SECRET, &[OWNER]);
    let home = home("v0350-channels-connect-");
    let host = start(home.path(), fake.base_url());
    let mut client = host.connect();
    let a = create_assistant(&mut client, "采购");
    let b = create_assistant(&mut client, "行政");

    let (status, body) = connect(&mut client, &a, "wrong-secret").unwrap_err();
    assert_eq!(status, 400);
    assert_eq!(
        body["error"]["code"],
        "assistant_channel_credentials_invalid"
    );
    assert!(
        list(&mut client, &a).is_empty(),
        "rejected credentials are not saved"
    );

    let connected = connect(&mut client, &a, SECRET).unwrap();
    assert!(
        !connected.to_string().contains(SECRET),
        "secret never leaves the Host"
    );
    let channels = connected["channels"].as_array().unwrap();
    assert_eq!(channels.len(), 1);
    assert_eq!(channels[0]["platform"], "dingtalk");
    assert_eq!(channels[0]["client_id"], CLIENT_ID);
    assert!(channels[0]["owner"].is_null());
    let snapshot = wait_channel(&mut client, &a, |c| c["status"] == "connected");
    assert!(snapshot["last_connected_at_ms"].is_i64());
    assert!(!snapshot.to_string().contains(SECRET));
    fake.wait_connections(1, WAIT);

    let (status, body) = connect(&mut client, &b, SECRET).unwrap_err();
    assert_eq!(
        (status, body["error"]["code"].as_str()),
        (409, Some("conflict"))
    );
    let (status, _) = connect(&mut client, &a, SECRET).unwrap_err();
    assert_eq!(status, 409, "one DingTalk connection per assistant");
    assert!(list(&mut client, &b).is_empty());

    let db = Connection::open_with_flags(
        home.path().join("users/_personal/data/runtime.sqlite3"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let rows: i64 = db
        .query_row("SELECT COUNT(*) FROM assistant_channels", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(rows, 1);

    // 断开只停用（F02 改定）：连接与主人绑定保留，停止平台连接，重复断开不改变状态。
    let channel_id = snapshot["channel_id"].clone();
    let after = channel(&mut client, "disconnect", json!({"channel_id": channel_id})).unwrap();
    let kept = after["channels"].as_array().unwrap();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0]["status"], "stopped");
    wait_for("platform connection closed", || {
        fake.connection_count() == 0
    });
    let again = channel(&mut client, "disconnect", json!({"channel_id": channel_id})).unwrap();
    assert_eq!(again["channels"][0]["status"], "stopped");
    // 停用期间应用仍属于原助理。
    let (status, _) = connect(&mut client, &b, SECRET).unwrap_err();
    assert_eq!(status, 409);
    let (status, _) = channel(
        &mut client,
        "start_pairing",
        json!({"channel_id": channel_id}),
    )
    .unwrap_err();
    assert_eq!(status, 400, "a stopped channel cannot pair");

    // 停用状态跨 Host 重启保持；重新连接沿用已保存的凭据。
    drop(client);
    host.kill();
    Connection::open(home.path().join("users/_personal/data/runtime.sqlite3"))
        .unwrap()
        .execute(
            "UPDATE assistant_channels SET owner_account='staff', owner_display_name='主人', owner_bound_at_ms=1",
            [],
        )
        .unwrap();
    let host = start(home.path(), fake.base_url());
    let mut client = host.connect();
    assert_eq!(list(&mut client, &a)[0]["status"], "stopped");
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(fake.connection_count(), 0, "stopped channels stay offline");
    channel(&mut client, "reconnect", json!({"channel_id": channel_id})).unwrap();
    let resumed = wait_channel(&mut client, &a, |c| c["status"] == "connected");
    assert_eq!(resumed["owner"]["display_name"], "主人");
    fake.wait_connections(1, WAIT);

    // 断开后可以换用另一个应用：沿用原连接，主人需要重新配对。
    channel(&mut client, "disconnect", json!({"channel_id": channel_id})).unwrap();
    fake.switch_app("ding-new-app", "new-secret");
    channel(
        &mut client,
        "connect",
        json!({
            "assistant_id": a,
            "credentials": {"platform": "dingtalk", "client_id": "ding-new-app", "client_secret": "new-secret"},
        }),
    )
    .unwrap();
    let switched = wait_channel(&mut client, &a, |c| c["status"] == "connected");
    assert_eq!(switched["channel_id"], channel_id);
    assert_eq!(switched["client_id"], "ding-new-app");
    assert!(switched["owner"].is_null());
}

#[test]
fn unreachable_platform_is_reported_without_saving() {
    let home = home("v0350-channels-unreachable-");
    // 端口 1 在 loopback 上没有服务，连接立即被拒绝。
    let host = start(home.path(), "http://127.0.0.1:1");
    let mut client = host.connect();
    let a = create_assistant(&mut client, "采购");
    let (status, body) = connect(&mut client, &a, SECRET).unwrap_err();
    assert_eq!(status, 502);
    assert_eq!(body["error"]["code"], "assistant_channel_unreachable");
    assert!(list(&mut client, &a).is_empty());
}

#[test]
fn connection_reconnects_after_drops_and_restarts_and_stops_on_rejected_secret() {
    let fake = FakeDingTalk::start(CLIENT_ID, SECRET, &[OWNER]);
    let home = home("v0350-channels-reconnect-");
    let host = start(home.path(), fake.base_url());
    let mut client = host.connect();
    let a = create_assistant(&mut client, "采购");
    connect(&mut client, &a, SECRET).unwrap();
    let first = wait_channel(&mut client, &a, |c| c["status"] == "connected");
    assert!(first["last_disconnected_at_ms"].is_null());

    // 网络中断：不发系统帧直接断开。
    fake.drop_all_connections();
    let dropped = wait_channel(&mut client, &a, |c| {
        c["status"] == "connected" && c["last_disconnected_at_ms"].is_i64()
    });
    assert!(
        dropped["last_connected_at_ms"].as_i64() >= dropped["last_disconnected_at_ms"].as_i64()
    );
    fake.wait_connections(1, WAIT);

    // 平台主动下线：先发 disconnect 系统帧。
    let opens = fake.open_requests();
    fake.disconnect_all("server maintenance");
    wait_for("reconnect after platform disconnect", || {
        fake.open_requests() > opens && fake.connection_count() == 1
    });

    // Host 重启后连接随用户域自动恢复。
    drop(client);
    host.kill();
    wait_for("connection closed with Host", || {
        fake.connection_count() == 0
    });
    let host = start(home.path(), fake.base_url());
    let mut client = host.connect();
    wait_channel(&mut client, &a, |c| c["status"] == "connected");
    fake.wait_connections(1, WAIT);

    // 主人在开放平台重置了 Secret：下一次重连被拒后停止重连，等待主人处理。
    fake.rotate_secret("rotated-secret");
    fake.drop_all_connections();
    wait_channel(&mut client, &a, |c| c["status"] == "credentials_invalid");
    let opens = fake.open_requests();
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(
        fake.open_requests(),
        opens,
        "rejected credentials are not retried"
    );
    assert_eq!(fake.connection_count(), 0);

    // 主人断开后用同一应用的新 Secret 重新连接：连接恢复且仍是原来那一条。
    let channel_id = list(&mut client, &a)[0]["channel_id"].clone();
    channel(&mut client, "disconnect", json!({"channel_id": channel_id})).unwrap();
    let resumed = connect(&mut client, &a, "rotated-secret").unwrap();
    assert_eq!(resumed["channels"].as_array().unwrap().len(), 1);
    assert_eq!(resumed["channels"][0]["channel_id"], channel_id);
    wait_channel(&mut client, &a, |c| c["status"] == "connected");
    fake.wait_connections(1, WAIT);
}
