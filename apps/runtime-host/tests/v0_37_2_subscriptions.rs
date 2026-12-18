//! v0.37.2 F03 M1：推送接口、令牌边界与重启恢复。每个场景使用新建的隔离 Runtime Home。

mod support;

use std::{
    path::Path,
    thread,
    time::{Duration, Instant},
};

use reqwest::{
    blocking::{Client as HttpClient, RequestBuilder},
    header::HeaderMap,
};
use rusqlite::Connection;
use serde_json::{Value, json};
use support::{FakeProvider, HostProcess};

fn http() -> HttpClient {
    HttpClient::builder().no_proxy().build().unwrap()
}

fn create(client: &mut support::Client, interval: u32) -> (Value, String, String) {
    let assistant = client.runtime(
        "create_assistant",
        json!({"name":"盯盘助理","idempotency_key":"subscriptions"}),
    )["assistant_id"]
        .clone();
    let created = client.runtime(
        "create_subscription",
        json!({"assistant_id":assistant,"name":"盯盘","interval_minutes":interval}),
    );
    let text = |value: &Value| value.as_str().unwrap().to_owned();
    (
        created["subscription"].clone(),
        text(&created["subscription"]["endpoint"]),
        text(&created["token"]),
    )
}

fn status(request: RequestBuilder) -> (u16, HeaderMap) {
    let response = request.send().unwrap();
    (response.status().as_u16(), response.headers().clone())
}

fn database(home: &Path) -> Connection {
    Connection::open(home.join("users/_personal/data/runtime.sqlite3")).unwrap()
}

/// 助理会话历史中的事件消息数；处理完的输入会移出数据库，只留在会话历史里。
fn delivered(home: &Path) -> usize {
    in_history(home, "Subscription events: ")
}

fn in_history(home: &Path, text: &str) -> usize {
    let sessions = home.join("users/_personal/data/sessions");
    std::fs::read_dir(sessions)
        .into_iter()
        .flatten()
        .flat_map(|session| std::fs::read_dir(session.unwrap().path()).unwrap())
        .map(|file| file.unwrap().path())
        .filter(|path| path.extension().is_some_and(|kind| kind == "jsonl"))
        .map(|path| {
            std::fs::read_to_string(path)
                .unwrap()
                .lines()
                .filter(|line| line.contains(text))
                .count()
        })
        .sum()
}

#[test]
fn push_endpoint_accepts_only_local_programs_holding_the_current_token() {
    let provider = FakeProvider::start();
    let home = support::test_directory();
    support::write_config(home.path(), provider.endpoint(), "fixture-key");
    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    let (subscription, endpoint, token) = create(&mut client, 60);
    let id = subscription["subscription_id"].as_str().unwrap().to_owned();
    assert_eq!(
        endpoint,
        format!("{}/subscriptions/personal/{id}/events", host.base_url())
    );
    let http = http();
    let body = json!({"text":"库存不足"});
    let send = |token: &str| http.post(&endpoint).bearer_auth(token).json(&body);

    assert_eq!(status(http.post(&endpoint).json(&body)).0, 401);
    assert_eq!(status(send("ezs_wrong")).0, 401);
    // 登录凭据不能用来推送，订阅令牌也不能调用其他接口。
    assert_eq!(status(send(host.access_token())).0, 401);
    let mut stranger = support::Client::connect(host.base_url().to_owned(), token.clone());
    let (code, _) = stranger
        .try_request(json!({"scope":"runtime","payload":{"type":"list_assistants","payload":{}}}))
        .unwrap_err();
    assert_eq!(code.as_u16(), 401);
    let missing = endpoint.replace(&id, "sub_missing");
    assert_eq!(
        status(http.post(missing).bearer_auth(&token).json(&body)).0,
        401
    );

    for origin in [host.base_url(), "https://example.com", "null"] {
        let (code, headers) = status(send(&token).header("origin", origin));
        assert_eq!(code, 403, "{origin}");
        assert!(!headers.contains_key("access-control-allow-origin"));
    }
    let port = host.base_url().rsplit(':').next().unwrap();
    assert_eq!(
        status(send(&token).header("host", format!("runtime.test:{port}"))).0,
        403
    );
    let unloaded = endpoint.replace("/personal/", "/0123456789abcdef01234567/");
    let (code, headers) = status(http.post(unloaded).bearer_auth(&token).json(&body));
    assert_eq!(code, 503);
    assert!(headers.contains_key("retry-after"));

    let raw = |body: String| status(http.post(&endpoint).bearer_auth(&token).body(body)).0;
    assert_eq!(raw("not json".into()), 400);
    assert_eq!(raw(json!({"text":"a","extra":1}).to_string()), 400);
    assert_eq!(
        raw(json!({"text":"a","occurred_at":"昨天"}).to_string()),
        400
    );
    assert_eq!(raw(json!({"text":"a".repeat(40_000)}).to_string()), 400);

    let tagged =
        json!({"text":"库存不足","event_id":"e1","occurred_at":"2026-12-15T09:00:00+08:00"});
    let tagged = || http.post(&endpoint).bearer_auth(&token).json(&tagged);
    assert_eq!(status(tagged()).0, 202);
    assert_eq!(status(tagged()).0, 200);

    // 首条送达后 60 分钟内不再送达，待送达满额即拒绝。
    let deadline = Instant::now() + Duration::from_secs(20);
    while delivered(home.path()) == 0 {
        assert!(Instant::now() < deadline, "event was not delivered");
        thread::sleep(Duration::from_millis(100));
    }
    for _ in 0..100 {
        assert_eq!(status(send(&token)).0, 202);
    }
    let (code, headers) = status(send(&token));
    assert_eq!(code, 429);
    assert!(headers.contains_key("retry-after"));

    client.runtime(
        "set_subscription_enabled",
        json!({"subscription_id":id,"enabled":false}),
    );
    assert_eq!(status(send(&token)).0, 409);
    let renewed = client.runtime("reset_subscription_token", json!({"subscription_id":id}));
    assert_eq!(status(send(&token)).0, 401);
    assert_eq!(status(send(renewed["token"].as_str().unwrap())).0, 409);
    assert_eq!(delivered(home.path()), 1);

    client.runtime("shutdown_runtime", json!({}));
    let output = host.wait();
    assert!(output.status.success());
    // 明文令牌与事件正文不写入日志；令牌不落库。
    let log = String::from_utf8_lossy(&output.stderr);
    assert!(log.contains("event=subscription_push "));
    assert!(!log.contains(&token) && !log.contains("库存不足"));
    let stored: String = database(home.path())
        .query_row(
            "SELECT token_digest FROM assistant_subscriptions",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!stored.contains("ezs_") && stored.len() == 64);
}

/// 已答复“已接收”的事件在 Host 被强制结束后仍会送达，且只送达一次；重启后提醒助理检查脚本。
#[test]
fn accepted_events_survive_a_crash_and_are_delivered_once() {
    let provider = FakeProvider::start();
    let home = support::test_directory();
    support::write_config(home.path(), provider.endpoint(), "fixture-key");
    let host = HostProcess::start(home.path());
    let (_, endpoint, token) = create(&mut host.connect(), 1);
    let code = status(
        http()
            .post(&endpoint)
            .bearer_auth(&token)
            .json(&json!({"text":"重启前的事件"})),
    )
    .0;
    assert_eq!(code, 202);
    host.kill();
    assert_eq!(delivered(home.path()), 0);

    let host = HostProcess::start(home.path());
    let deadline = Instant::now() + Duration::from_secs(20);
    while delivered(home.path()) == 0 {
        if Instant::now() >= deadline {
            panic!(
                "event was not delivered: {}",
                String::from_utf8_lossy(&host.kill().stderr)
            );
        }
        thread::sleep(Duration::from_millis(100));
    }
    host.kill();
    let host = HostProcess::start(home.path());
    thread::sleep(Duration::from_secs(7));
    assert_eq!(delivered(home.path()), 1);
    // 没有工作会话，但有启用中的订阅，两次重启各提醒一次。
    assert_eq!(
        in_history(home.path(), "You also have enabled subscriptions"),
        2
    );
    host.connect().runtime("shutdown_runtime", json!({}));
    assert!(host.wait().status.success());
}
