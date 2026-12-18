//! 正式 Host、独立用户域、本地可控 Provider。数据库只读核对和故障注入都限定在新建的夹具。
#[path = "v0_34_assistant_chat/browse.rs"]
mod browse;
#[path = "v0_34_assistant_chat/capabilities.rs"]
mod capabilities;
#[path = "v0_34_assistant_chat/failure_isolation.rs"]
mod failure_isolation;
#[path = "v0_34_assistant_chat/lifecycle.rs"]
mod lifecycle;
#[path = "v0_34_assistant_chat/parts.rs"]
mod parts;
#[path = "v0_34_assistant_chat/peer_deletion.rs"]
mod peer_deletion;
#[path = "v0_34_assistant_chat/peers.rs"]
mod peers;
#[path = "v0_34_assistant_chat/questions.rs"]
mod questions;
#[path = "v0_34_assistant_chat/reasoning.rs"]
mod reasoning;
#[path = "v0_34_assistant_chat/reply_style.rs"]
mod reply_style;
mod support;
#[path = "v0_34_assistant_chat/work.rs"]
mod work;
use axum::{Json, Router, routing::post};
use reqwest::blocking::{
    Client as Http,
    multipart::{Form, Part},
};
use rusqlite::{Connection, OpenFlags, params};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use support::{Client, FakeProvider, HostProcess};

fn home() -> tempfile::TempDir {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.runtime-test");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let temp = std::env::temp_dir();
    let mut home = tempfile::Builder::new()
        .prefix("v0340-chat-")
        .tempdir_in(if temp.starts_with(&root) { temp } else { root })
        .unwrap();
    if std::env::var_os("EZ_ASSISTANT_KEEP_TEST_FIXTURES").is_some() {
        home.disable_cleanup(true);
    }
    home
}
fn db_path(home: &Path) -> PathBuf {
    home.join("users/_personal/data/runtime.sqlite3")
}
fn read_db(home: &Path) -> Connection {
    Connection::open_with_flags(db_path(home), OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap()
}
// 本组验证已入队任务在进程强退后的接续。取得写锁后再强退，固定在两次 SQLite 写事务之间。
fn kill_between_commits(host: HostProcess, home: &Path) {
    let mut db =
        Connection::open_with_flags(db_path(home), OpenFlags::SQLITE_OPEN_READ_WRITE).unwrap();
    let tx = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .unwrap();
    host.kill();
    tx.rollback().unwrap();
}
fn http() -> Http {
    Http::builder()
        .no_proxy()
        .default_headers(support::compatibility_headers())
        .timeout(Duration::from_secs(18))
        .build()
        .unwrap()
}
fn page(c: &mut Client, a: &Value) -> Value {
    c.runtime("get_assistant_chat", json!({"assistant_id":a}))
}
fn send(
    c: &mut Client,
    a: &Value,
    key: &str,
    body: &str,
    files: Vec<Value>,
    reply: Option<&Value>,
) -> Value {
    let mut parts = vec![json!({"type":"text","text":body})];
    parts.extend(
        files
            .into_iter()
            .map(|id| json!({"type":"file","file_id":id})),
    );
    c.runtime(
        "send_assistant_message",
        json!({"assistant_id":a,"idempotency_key":key,"parts":parts,"reply_to_message_id":reply}),
    )
}
fn upload(h: &HostProcess, a: &Value, bytes: &'static [u8]) -> Value {
    upload_named(h, a, "quote.txt", bytes)
}
fn upload_named(h: &HostProcess, a: &Value, name: &'static str, bytes: &'static [u8]) -> Value {
    http()
        .post(format!(
            "{}/assistants/{}/chat/files",
            h.base_url(),
            a.as_str().unwrap()
        ))
        .bearer_auth(h.access_token())
        .multipart(Form::new().part("file", Part::bytes(bytes).file_name(name)))
        .send()
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .unwrap()
}
fn await_bound(db: &Connection, message: &Value) -> String {
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        let binding: Option<String> = db
            .query_row(
                "SELECT controller_input_id FROM assistant_chat_messages WHERE message_id=?1",
                [message["message_id"].as_str().unwrap()],
                |r| r.get(0),
            )
            .unwrap();
        if let Some(id) = binding {
            return id;
        }
        assert!(Instant::now() < deadline, "IM input pending: {message}");
        std::thread::sleep(Duration::from_millis(20));
    }
}
fn wait_turn(client: &mut Client, db: &Connection, session: &str, msg: &Value) {
    let input = await_bound(db, msg);
    let run = client.wait_for_input_run(session, &input);
    client.wait_for_status(
        "chat delivery",
        session,
        run["run_id"].as_str().unwrap(),
        &["completed"],
    );
}
fn create(client: &mut Client, key: &str) -> Value {
    client.runtime(
        "create_assistant",
        json!({"name":key,"idempotency_key":key}),
    )["assistant_id"]
        .clone()
}
fn controller(db: &Connection, a: &Value) -> String {
    db.query_row(
        "SELECT session_id FROM sessions WHERE assistant_id=?1 AND role='controller'",
        [a.as_str().unwrap()],
        |r| r.get(0),
    )
    .unwrap()
}

#[test]
fn incoming_during_compaction_is_delivered_in_order_and_recovered_once() {
    let (started_tx, started) = mpsc::sync_channel(2);
    let release = Arc::new(tokio::sync::Notify::new());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let provider = FakeProvider::with_router(Router::new().route(
        "/v1/chat/completions",
        post({
            let release = release.clone();
            let seen = seen.clone();
            let seq = Arc::new(AtomicUsize::new(0));
            move |Json(request): Json<Value>| {
                let release = release.clone();
                let started = started_tx.clone();
                let seen = seen.clone();
                let n = seq.fetch_add(1, Ordering::Relaxed);
                async move {
                    let summary = request.to_string().contains(
                        "Summarize the earlier conversation for use as context in future turns.",
                    );
                    if summary {
                        started.send(()).unwrap();
                        release.notified().await;
                    } else {
                        let inputs: Vec<String> = request["messages"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .filter(|m| m["role"] == "user")
                            .map(|m| m["content"].to_string())
                            .collect();
                        seen.lock().unwrap().push(inputs);
                    }
                    (
                        [("content-type", "text/event-stream")],
                        support::chat_text_response(
                            &format!("chat-{n}"),
                            if summary {
                                "compact summary"
                            } else {
                                "NO_REPLY"
                            },
                        ),
                    )
                }
            }
        }),
    ));
    let home = home();
    support::write_config(home.path(), provider.endpoint(), "offline-key");
    let host = HostProcess::start(home.path());
    let mut c = host.connect();
    let a = create(&mut c, "private");
    let db = read_db(home.path());
    let session = controller(&db, &a);
    for n in 0..4 {
        let body = format!(
            "baseline {n} {}",
            "remember the individual constraints. ".repeat(24)
        );
        let m = send(&mut c, &a, &format!("base-{n}"), &body, vec![], None);
        wait_turn(&mut c, &db, &session, &m);
    }
    let url = format!("{}/commands", host.base_url());
    let token = host.access_token().to_owned();
    let target = session.clone();
    let compact = std::thread::spawn(move || {
        http().post(url).bearer_auth(token).json(&json!({"request_id":"compact","command":{"scope":"runtime","payload":{"type":"compact_session","payload":{"session_id":target,"operation_id":"chat-compact","expected_generation":1}}}})).send().unwrap().error_for_status().unwrap().json::<Value>().unwrap()
    });
    started
        .recv_timeout(Duration::from_secs(10))
        .expect("manual compaction reached Provider");
    let first = send(&mut c, &a, "deferred-A", "deferred A", vec![], None);
    let next = send(&mut c, &a, "deferred-B", "deferred B", vec![], None);
    assert_eq!(
        first,
        send(&mut c, &a, "deferred-A", "deferred A", vec![], None)
    );
    assert_eq!(page(&mut c, &a)["messages"].as_array().unwrap().len(), 6);
    let pending = || {
        db.query_row("SELECT COUNT(*) FROM assistant_chat_messages WHERE controller_input_id IS NULL AND owner_failed=0",[],|r|r.get::<_,i64>(0)).unwrap()
    };
    assert_eq!(pending(), 2);
    release.notify_one();
    assert!(compact.join().unwrap().to_string().contains("compacted"));
    wait_turn(&mut c, &db, &session, &next);
    let input = await_bound(&db, &first);
    assert_ne!(input, await_bound(&db, &next));
    let requests = seen.lock().unwrap().clone();
    let inputs = requests.last().unwrap();
    let deferred: Vec<_> = inputs
        .iter()
        .filter(|text| text.contains("deferred "))
        .collect();
    assert_eq!(
        deferred.len(),
        2,
        "the second Run must see both owner inputs"
    );
    assert!(deferred[0].contains("deferred A"));
    assert!(deferred[1].contains("deferred B"));
    assert_eq!(pending(), 0);
    let newest = c.runtime("get_assistant_chat", json!({"assistant_id":a,"limit":2}));
    assert_eq!(newest["messages"][0]["message_id"], next["message_id"]);
    let older = c.runtime(
        "get_assistant_chat",
        json!({"assistant_id":a,"before_sequence":newest["next_cursor"],"limit":10}),
    );
    assert_eq!(older["messages"].as_array().unwrap().len(), 4);
    drop(db);
    drop(c);
    host.kill();
    // 模拟 IM 提交后进程退出，并把一条已接纳的输入置回待转交，验证两种重启窗口。
    let fixture = Connection::open(db_path(home.path())).unwrap();
    fixture
        .execute(
            "UPDATE assistant_chat_messages SET controller_input_id=NULL WHERE message_id=?1",
            [first["message_id"].as_str().unwrap()],
        )
        .unwrap();
    fixture.execute("INSERT INTO assistant_chat_messages(message_id,assistant_id,sender,body_text,client_idempotency_key,created_at_ms) VALUES('im_cold',?1,'owner','recovered once','cold',99)",[a.as_str().unwrap()]).unwrap();
    drop(fixture);
    let host = HostProcess::start(home.path());
    let mut c = host.connect();
    let db = read_db(home.path());
    wait_turn(&mut c, &db, &session, &json!({"message_id":"im_cold"}));
    assert_eq!(await_bound(&db, &first), input);
    assert_eq!(page(&mut c, &a)["messages"].as_array().unwrap().len(), 7);
    // 没有未结束工作会话的主控在 Host 重启后不收重启内插，只处理冷启动恢复的来信。
    let deadline = Instant::now() + Duration::from_secs(12);
    let recovered_requests = loop {
        let new = seen.lock().unwrap()[requests.len()..].to_vec();
        if !new.is_empty() {
            break new;
        }
        assert!(Instant::now() < deadline, "missing cold owner input");
        std::thread::sleep(Duration::from_millis(20));
    };
    let is_reminder = |messages: &&Vec<String>| {
        messages
            .last()
            .is_some_and(|text| text.contains("The Runtime Host has restarted"))
    };
    assert_eq!(recovered_requests.iter().filter(is_reminder).count(), 0);
    assert_eq!(recovered_requests.len(), 1);
    let restored = recovered_requests
        .iter()
        .find(|messages| {
            messages
                .last()
                .is_some_and(|text| text.contains("recovered once"))
        })
        .expect("cold owner message processed");
    for marker in ["deferred A", "deferred B", "recovered once"] {
        assert_eq!(restored.iter().filter(|m| m.contains(marker)).count(), 1);
    }
    eprintln!(
        "verified compaction and restart {} {}",
        host.base_url(),
        home.path().display()
    );
}

#[test]
fn attachments_publication_interruption_and_cross_chat_references() {
    let (entered_tx, entered) = mpsc::channel();
    let observed = Arc::new(Mutex::new(Vec::new()));
    let provider = FakeProvider::with_router(Router::new().route(
        "/v1/chat/completions",
        post({
            let seq = Arc::new(AtomicUsize::new(0));
            let observed = observed.clone();
            move |Json(request): Json<Value>| {
                let n = seq.fetch_add(1, Ordering::Relaxed);
                let tx = entered_tx.clone();
                let observed = observed.clone();
                async move {
                    let messages = request["messages"].as_array().unwrap();
                    let last = messages.last().unwrap();
                    observed.lock().unwrap().push(request.clone());
                    let id = format!("im-reply-{n}");
                    let result = if last["role"] == "tool" {
                        tx.send(()).ok();
                        std::future::pending::<String>().await
                    } else if last["content"].to_string().contains("please-publish") {
                        assert!(
                            request["tools"]
                                .as_array()
                                .unwrap()
                                .iter()
                                .any(|t| t["function"]["name"] == "publish_message")
                        );
                        support::named_tool_response(
                            &id,
                            "call-im-publish",
                            "publish_message",
                            json!({"parts":[{"type":"text","text":"正式交付"},{"type":"file","path":"quote.txt"}]}),
                        )
                    } else {
                        support::chat_text_response(&id, "NO_REPLY")
                    };
                    ([("content-type", "text/event-stream")], result)
                }
            }
        }),
    ));
    let home = home();
    support::write_config(home.path(), provider.endpoint(), "offline");
    let host = HostProcess::start(home.path());
    let mut c = host.connect();
    let a = create(&mut c, "first");
    let b = create(&mut c, "other");
    let db = read_db(home.path());
    let session = controller(&db, &a);
    let private: String = db
        .query_row(
            "SELECT private_directory FROM session_resources WHERE session_id=?1",
            [&session],
            |r| r.get(0),
        )
        .unwrap();
    std::fs::write(Path::new(&private).join("quote.txt"), b"original").unwrap();
    let file = upload(&host, &a, b"original");
    let owner = send(
        &mut c,
        &a,
        "one",
        "please-publish",
        vec![file["file_id"].clone()],
        None,
    );
    entered
        .recv_timeout(Duration::from_secs(12))
        .expect("model resumed after publish tool");
    let snapshot = page(&mut c, &a);
    assert_eq!(snapshot["typing"], true);
    let published = &snapshot["messages"][0];
    assert_eq!(published["parts"][0]["text"], "正式交付");
    assert_eq!(published["sender"], "assistant");
    let file2 = upload(&host, &a, b"replacement");
    let second = send(
        &mut c,
        &a,
        "two",
        "运费单列",
        vec![file2["file_id"].clone()],
        Some(&published["message_id"]),
    );
    wait_turn(&mut c, &db, &session, &second);
    let snapshot = page(&mut c, &a);
    assert_eq!(snapshot["typing"], false);
    assert_eq!(snapshot["messages"][2]["owner_status"], "delivered");
    assert_eq!(snapshot["messages"][1], *published);
    assert_eq!(snapshot["messages"].as_array().unwrap().len(), 3);
    let mut stmt=db.prepare("SELECT agent_readable_path FROM attachments WHERE session_id=?1 ORDER BY created_at_ms,attachment_id").unwrap();
    let paths = stmt
        .query_map([&session], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(paths.len(), 2);
    let original = paths
        .iter()
        .find(|p| std::fs::read(p).unwrap() == b"original")
        .unwrap();
    assert!(
        observed
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .to_string()
            .contains(original)
    );
    let count = |table: &str| {
        db.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap()
    };
    assert_eq!(
        (
            count("attachment_blobs"),
            count("assistant_chat_files"),
            count("assistant_chat_messages")
        ),
        (2, 3, 3)
    );
    let download = |a: &Value| {
        http()
            .get(format!(
                "{}/assistants/{}/chat/files/{}/download",
                host.base_url(),
                a.as_str().unwrap(),
                published["parts"][1]["file"]["file_id"].as_str().unwrap()
            ))
            .bearer_auth(host.access_token())
            .send()
            .unwrap()
    };
    assert_eq!(
        download(&a)
            .error_for_status()
            .unwrap()
            .bytes()
            .unwrap()
            .as_ref(),
        b"original"
    );
    assert!(!download(&b).status().is_success());
    let invalid=http().post(format!("{}/commands",host.base_url())).bearer_auth(host.access_token()).json(&json!({"request_id":"foreign","command":{"scope":"runtime","payload":{"type":"send_assistant_message","payload":{"assistant_id":b,"idempotency_key":"foreign","parts":[{"type":"text","text":"x"}],"reply_to_message_id":owner["message_id"]}}}})).send().unwrap();
    assert_eq!(invalid.status().as_u16(), 400);
    assert_eq!(page(&mut c, &b)["messages"], json!([]));
    let published_id:String=db.query_row("SELECT message_id FROM assistant_chat_messages WHERE assistant_id=?1 AND source_tool_call_id GLOB 'exchange_*/0'",[a.as_str().unwrap()],|r|r.get(0)).unwrap();
    assert_eq!(published_id, published["message_id"]);
    eprintln!(
        "verified publication {} {}",
        host.base_url(),
        home.path().display()
    );
}

#[test]
fn failed_run_keeps_original_owner_message_and_processing_status_on_restart() {
    let provider = FakeProvider::with_router(Router::new().route(
        "/v1/chat/completions",
        post(|| async { (axum::http::StatusCode::BAD_REQUEST, "fixture failure") }),
    ));
    let home = home();
    support::write_config(home.path(), provider.endpoint(), "offline");
    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    let assistant = create(&mut client, "failure");
    let db = read_db(home.path());
    let session = controller(&db, &assistant);
    let events = http()
        .get(format!("{}/events", host.base_url()))
        .bearer_auth(host.access_token())
        .send()
        .unwrap()
        .error_for_status()
        .unwrap();
    let owner = send(&mut client, &assistant, "first", "keep this", vec![], None);
    assert_eq!(owner["owner_status"], "delivered");
    let input = await_bound(&db, &owner);
    let run = client.wait_for_input_run(&session, &input);
    client.wait_for_status(
        "failed provider",
        &session,
        run["run_id"].as_str().unwrap(),
        &["failed"],
    );
    assert_eq!(
        page(&mut client, &assistant)["messages"][0]["owner_status"],
        "failed"
    );
    use std::io::BufRead;
    let mut typing = Vec::new();
    let mut changed = Vec::new();
    for line in std::io::BufReader::new(events).lines() {
        let line = line.unwrap();
        let Some(data) = line.strip_prefix("data: ") else {
            continue;
        };
        let envelope: Value = serde_json::from_str(data).unwrap();
        let event = &envelope["event"];
        if event["assistant_id"] != assistant {
            continue;
        }
        match event["type"].as_str() {
            Some("assistant_typing") => typing.push(event["typing"].as_bool().unwrap()),
            Some("assistant_chat_changed") => changed.push(event["sequence"].as_i64().unwrap()),
            _ => {}
        }
        if typing.len() == 2 && changed.len() == 2 {
            break;
        }
    }
    assert_eq!(typing, [true, false]);
    assert_eq!(changed, [owner["sequence"].as_i64().unwrap(); 2]);
    drop(db);
    drop(client);
    host.kill();
    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    // 重启内插也会启动主控 Run。「正在输入」在这次真实执行结束后才应消失。
    let db = read_db(home.path());
    let deadline = Instant::now() + Duration::from_secs(10);
    while db.query_row("SELECT (SELECT count(*) FROM inputs WHERE session_id=?1)+(SELECT count(*) FROM runs WHERE session_id=?1)",
        [&session], |r|r.get::<_,u32>(0)).unwrap() != 0 {
        assert!(Instant::now() < deadline,"restart check did not settle");
        std::thread::sleep(Duration::from_millis(20));
    }
    let restored = page(&mut client, &assistant);
    assert_eq!(restored["typing"], false);
    assert_eq!(restored["messages"].as_array().unwrap().len(), 1);
    assert_eq!(restored["messages"][0]["message_id"], owner["message_id"]);
    assert_eq!(restored["messages"][0]["owner_status"], "failed");
    assert_eq!(restored["messages"][0]["parts"][0]["text"], "keep this");
    eprintln!(
        "verified failed run {} {}",
        host.base_url(),
        home.path().display()
    );
}
