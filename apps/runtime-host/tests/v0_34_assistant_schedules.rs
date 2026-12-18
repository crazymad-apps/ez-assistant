//! v0.34.0 F03 计划归属与升级清理的正式 Host 回归。每个场景使用新建的隔离 Runtime Home。

mod support;

use std::{
    thread,
    time::{Duration, Instant},
};

use rusqlite::Connection;
use serde_json::json;
use support::HostProcess;

/// 升级迁移只给旧计划写删除标记；执行记录、归档目录和临时会话由 Host 启动后的计划维护续删。
///
/// 这里用与迁移相同的 `UPDATE` 模拟「升级后首次启动」：迁移 SQL 本身由存储层测试覆盖，
/// 本测试验证的是带执行记录和目录的旧计划在重启后被完整清理，以及新建计划不受影响。
#[cfg(unix)]
#[test]
fn plans_marked_for_deletion_by_upgrade_are_cleaned_after_restart() {
    let home = support::test_directory();
    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    let plan = |client: &mut support::Client, name: &str| {
        client.runtime(
            "create_schedule",
            json!({
                "name":name,"enabled":true,"report_target":{"kind":"none"},
                "rule":{"type":"daily","time":"09:00"},
                "action":{"type":"script","command":"printf 'legacy output\\n'"},
            }),
        )["schedule_id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let executed = plan(&mut client, "legacy with history");
    let idle = plan(&mut client, "legacy idle");
    let run = client.runtime(
        "run_schedule_now",
        json!({"schedule_id":executed,"idempotency_key":"legacy-run"}),
    );
    let execution = run["execution"]["execution_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let detail = client.runtime("get_schedule_execution", json!({"execution_id":execution}));
        if detail["status"] == "succeeded" && detail["result_finalized"] == true {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "execution did not finish: {detail}"
        );
        thread::sleep(Duration::from_millis(80));
    }
    let plan_directory = home
        .path()
        .join("users/_personal/data/schedules")
        .join(&executed);
    assert!(plan_directory.is_dir());
    client.runtime("shutdown_runtime", json!({}));
    assert!(host.wait().status.success());

    let database = home.path().join("users/_personal/data/runtime.sqlite3");
    let db = Connection::open(&database).unwrap();
    assert_eq!(
        db.execute(
            "UPDATE schedules SET deleting = 1, next_due_at_ms = NULL",
            []
        )
        .unwrap(),
        2
    );
    drop(db);

    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let listed = client.runtime("list_schedules", json!({}));
        if listed["page"]["total"] == 0 {
            break;
        }
        assert!(Instant::now() < deadline, "legacy plans remain: {listed}");
        thread::sleep(Duration::from_millis(80));
    }
    assert!(!plan_directory.exists());
    // 升级后新建的计划不带删除标记，照常可用。
    let fresh = plan(&mut client, "after upgrade");
    let listed = client.runtime("list_schedules", json!({}));
    assert_eq!(listed["page"]["total"], 1);
    assert_eq!(listed["schedules"][0]["schedule_id"], fresh);
    assert_eq!(listed["schedules"][0]["deleting"], false);
    assert_eq!(listed["schedules"][0]["owner"], json!({"kind":"user"}));
    client.runtime("shutdown_runtime", json!({}));
    assert!(host.wait().status.success());

    let db = Connection::open(&database).unwrap();
    for (table, expected) in [
        ("schedules", 1),
        ("schedule_executions", 0),
        ("schedule_deliveries", 0),
    ] {
        assert_eq!(
            db.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            expected,
            "{table}"
        );
    }
    assert!(
        !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM schedules WHERE schedule_id IN (?1, ?2))",
            [&executed, &idle],
            |row| row.get::<_, bool>(0),
        )
        .unwrap()
    );
}

/// 免打扰随助理资料持久化，重启后仍然生效；未提供该字段的更新不改动它。
#[test]
fn assistant_mute_setting_persists_and_partial_updates_keep_it() {
    let home = support::test_directory();
    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    let created = client.runtime(
        "create_assistant",
        json!({"name":"采购助理","idempotency_key":"mute-fixture"}),
    );
    assert_eq!(created["notifications_muted"], false);
    let id = created["assistant_id"].clone();
    let muted = client.runtime(
        "update_assistant",
        json!({"assistant_id":id,"notifications_muted":true}),
    );
    assert_eq!(muted["notifications_muted"], true);
    let renamed = client.runtime(
        "update_assistant",
        json!({"assistant_id":id,"name":"采购助理 2"}),
    );
    assert_eq!(renamed["notifications_muted"], true);
    client.runtime("shutdown_runtime", json!({}));
    assert!(host.wait().status.success());

    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    let listed = client.runtime("list_assistants", json!({}));
    let item = &listed["assistants"][0];
    assert_eq!(item["assistant_id"], id);
    assert_eq!(item["notifications_muted"], true);
    client.runtime("shutdown_runtime", json!({}));
    assert!(host.wait().status.success());
}

/// 结果按冻结的目标送达：汇报给助理时进入其主控；执行途中目标会话被归档时不投递，
/// 执行标为目标失效并照常收尾，计划本身改为不汇报。
#[cfg(unix)]
#[test]
fn results_follow_the_report_target_and_skip_invalidated_ones() {
    let home = support::test_directory();
    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    let assistant = client.runtime(
        "create_assistant",
        json!({"name":"跟进助理","idempotency_key":"report-target"}),
    )["assistant_id"]
        .clone();
    let reports =
        client.runtime("create_session", json!({"title":"汇报会话"}))["session"]["session_id"]
            .clone();
    let plan =
        |client: &mut support::Client, name: &str, target: serde_json::Value, command: &str| {
            client.runtime(
                "create_schedule",
                json!({
                    "name":name,"enabled":false,"report_target":target,
                    "rule":{"type":"daily","time":"09:00"},
                    "action":{"type":"script","command":command},
                }),
            )["schedule_id"]
                .as_str()
                .unwrap()
                .to_owned()
        };
    let wait = |client: &mut support::Client, id: &str| {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let detail = client.runtime("get_schedule_execution", json!({"execution_id":id}));
            if detail["result_finalized"] == true {
                return detail;
            }
            assert!(
                Instant::now() < deadline,
                "execution did not finish: {detail}"
            );
            thread::sleep(Duration::from_millis(80));
        }
    };
    let run = |client: &mut support::Client, plan: &str, key: &str| {
        client.runtime(
            "run_schedule_now",
            json!({"schedule_id":plan,"idempotency_key":key}),
        )["execution"]["execution_id"]
            .as_str()
            .unwrap()
            .to_owned()
    };

    let to_assistant = plan(
        &mut client,
        "to assistant",
        json!({"kind":"assistant","assistant_id":assistant}),
        "printf 'assistant report\\n'",
    );
    let id = run(&mut client, &to_assistant, "to-assistant");
    let delivered = wait(&mut client, &id);
    let database = home.path().join("users/_personal/data/runtime.sqlite3");
    let controller: String = Connection::open(&database)
        .unwrap()
        .query_row(
            "SELECT session_id FROM sessions WHERE assistant_id=?1 AND role='controller'",
            [assistant.as_str().unwrap()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(delivered["delivery"]["session_id"], controller);

    // 执行途中归档目标会话：结果不投递，执行标为目标失效。
    let gated = plan(
        &mut client,
        "to archived session",
        json!({"kind":"session","session_id":reports}),
        "n=0; while [ ! -f release ] && [ \"$n\" -lt 300 ]; do n=$((n+1)); sleep 0.05; done; printf done",
    );
    let id = run(&mut client, &gated, "to-archived");
    let release = home
        .path()
        .join("users/_personal/data/schedules")
        .join(&gated)
        .join("release");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !release.parent().unwrap().is_dir() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(25));
    }
    client.runtime("archive_session", json!({"session_id":reports}));
    let invalidated = client.runtime("get_schedule", json!({"schedule_id":gated}));
    assert_eq!(
        invalidated["settings"]["report_target"],
        json!({"kind":"none"})
    );
    assert_eq!(invalidated["settings"]["report_target_invalidated"], true);
    std::fs::write(&release, "").unwrap();
    let finished = wait(&mut client, &id);
    assert_eq!(finished["status"], "succeeded");
    assert!(finished["delivery"].is_null());
    assert_eq!(
        finished["settings"]["report_target"],
        json!({"kind":"none"})
    );
    assert_eq!(finished["settings"]["report_target_invalidated"], true);
    client.runtime("shutdown_runtime", json!({}));
    assert!(host.wait().status.success());
}

/// 升级后首次启动删除旧主控：会话行与目录一并删除，被它代理的协作会话保留并解除代理，
/// 重复启动不再有变化。用一个普通会话改写为旧主控形态来模拟升级前的数据。
#[test]
fn legacy_controller_is_retired_on_startup_and_proxied_sessions_are_kept() {
    let home = support::test_directory();
    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    let legacy =
        client.runtime("create_session", json!({"title":"旧主控"}))["session"]["session_id"]
            .as_str()
            .unwrap()
            .to_owned();
    let proxied =
        client.runtime("create_session", json!({"title":"被代理"}))["session"]["session_id"]
            .as_str()
            .unwrap()
            .to_owned();
    client.runtime("shutdown_runtime", json!({}));
    assert!(host.wait().status.success());

    let database = home.path().join("users/_personal/data/runtime.sqlite3");
    let db = Connection::open(&database).unwrap();
    db.execute(
        "UPDATE sessions SET role='controller' WHERE session_id=?1",
        [&legacy],
    )
    .unwrap();
    db.execute(
        "UPDATE sessions SET proxy_controller_session_id=?1, proxy_changed_at_ms=1 WHERE session_id=?2",
        [&legacy, &proxied],
    )
    .unwrap();
    drop(db);
    let legacy_directory = home
        .path()
        .join("users/_personal/data/sessions")
        .join(&legacy);
    assert!(legacy_directory.is_dir());

    for _ in 0..2 {
        let host = HostProcess::start(home.path());
        let mut client = host.connect();
        let sessions = client.runtime("list_sessions", json!({"filter":"all"}));
        let ids = sessions["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["session_id"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        assert_eq!(ids, std::slice::from_ref(&proxied));
        assert!(sessions["sessions"][0]["proxy"].is_null());
        client.runtime("shutdown_runtime", json!({}));
        assert!(host.wait().status.success());
    }
    assert!(!legacy_directory.exists());
    let db = Connection::open(&database).unwrap();
    let count = |sql: &str| db.query_row(sql, [], |row| row.get::<_, i64>(0)).unwrap();
    assert_eq!(
        count("SELECT COUNT(*) FROM sessions WHERE role='controller' AND assistant_id IS NULL"),
        0
    );
    assert_eq!(
        count("SELECT COUNT(*) FROM sessions WHERE proxy_controller_session_id IS NOT NULL"),
        0
    );
}

/// 删除助理时，确认框给出计划影响；删除后名下计划被清理，以它为目标的主人计划改为不汇报。
#[test]
fn deleting_an_assistant_removes_its_plans_and_invalidates_reporting_plans() {
    let home = support::test_directory();
    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    let assistant = client.runtime(
        "create_assistant",
        json!({"name":"将被删除","idempotency_key":"delete-plans"}),
    )["assistant_id"]
        .clone();
    let plan = |client: &mut support::Client, name: &str, target: serde_json::Value| {
        client.runtime(
            "create_schedule",
            json!({
                "name":name,"enabled":true,"report_target":target,
                "rule":{"type":"daily","time":"09:00"},
                "action":{"type":"script","command":"echo plan"},
            }),
        )["schedule_id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let owned = plan(&mut client, "assistant plan", json!({"kind":"none"}));
    let reporting = plan(
        &mut client,
        "reports to assistant",
        json!({"kind":"assistant","assistant_id":assistant}),
    );
    // 助理计划只能由助理主控的计划工具建立；这里直接写归属列模拟。
    let database = home.path().join("users/_personal/data/runtime.sqlite3");
    Connection::open(&database)
        .unwrap()
        .execute(
            "UPDATE schedules SET owner_assistant_id=?1 WHERE schedule_id=?2",
            [assistant.as_str().unwrap(), owned.as_str()],
        )
        .unwrap();

    let prepared = client.runtime(
        "prepare_delete_assistant",
        json!({"assistant_id":assistant}),
    );
    assert_eq!(prepared["impact"]["schedule_count"], 1);
    assert_eq!(prepared["impact"]["reporting_schedule_count"], 1);
    client.runtime(
        "delete_assistant",
        json!({"assistant_id":assistant,"confirmation_token":prepared["confirmation_token"]}),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let assistants = client.runtime("list_assistants", json!({}));
        let gone = assistants["assistants"].as_array().unwrap().is_empty();
        let owned_left: bool = Connection::open(&database)
            .unwrap()
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM schedules WHERE schedule_id=?1)",
                [&owned],
                |row| row.get(0),
            )
            .unwrap();
        if gone && !owned_left {
            break;
        }
        assert!(Instant::now() < deadline, "assistant or its plan remains");
        thread::sleep(Duration::from_millis(80));
    }
    let kept = client.runtime("get_schedule", json!({"schedule_id":reporting}));
    assert_eq!(kept["settings"]["report_target"], json!({"kind":"none"}));
    assert_eq!(kept["settings"]["report_target_invalidated"], true);
    client.runtime("shutdown_runtime", json!({}));
    assert!(host.wait().status.success());
}

/// 助理删除受理后进程退出：重启续办同样清理名下计划，并把以它为目标的主人计划改为不汇报。
#[test]
fn interrupted_assistant_deletion_cleans_plans_on_restart() {
    let home = support::test_directory();
    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    let assistant = client.runtime(
        "create_assistant",
        json!({"name":"中断删除","idempotency_key":"interrupted-delete"}),
    )["assistant_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let plan = |client: &mut support::Client, name: &str, target: serde_json::Value| {
        client.runtime(
            "create_schedule",
            json!({
                "name":name,"enabled":true,"report_target":target,
                "rule":{"type":"daily","time":"09:00"},
                "action":{"type":"script","command":"echo plan"},
            }),
        )["schedule_id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let owned = plan(&mut client, "owned", json!({"kind":"none"}));
    let reporting = plan(
        &mut client,
        "reporting",
        json!({"kind":"assistant","assistant_id":assistant}),
    );
    client.runtime("shutdown_runtime", json!({}));
    assert!(host.wait().status.success());
    let database = home.path().join("users/_personal/data/runtime.sqlite3");
    let db = Connection::open(&database).unwrap();
    db.execute(
        "UPDATE schedules SET owner_assistant_id=?1 WHERE schedule_id=?2",
        [&assistant, &owned],
    )
    .unwrap();
    db.execute(
        "UPDATE assistants SET deleting_at_ms=updated_at_ms WHERE assistant_id=?1",
        [&assistant],
    )
    .unwrap();
    drop(db);

    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    assert!(
        client.runtime("list_assistants", json!({}))["assistants"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let kept = client.runtime("get_schedule", json!({"schedule_id":reporting}));
    assert_eq!(kept["settings"]["report_target"], json!({"kind":"none"}));
    assert_eq!(kept["settings"]["report_target_invalidated"], true);
    client.runtime("shutdown_runtime", json!({}));
    assert!(host.wait().status.success());
    let db = Connection::open(&database).unwrap();
    let left: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM schedules WHERE schedule_id=?1)
               OR EXISTS(SELECT 1 FROM assistants WHERE assistant_id=?2)",
            [&owned, &assistant],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!left);
}

/// 计划正在执行时也能删除助理：执行被取消，计划、执行记录与执行会话一并清理（v0.37.2 F02 验收）。
#[test]
fn deleting_an_assistant_cancels_its_running_plan() {
    // 模型列表正常应答；对话请求接受后从不响应，让执行停在模型请求上。
    let provider = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/v1", provider.local_addr().unwrap());
    thread::spawn(move || {
        use std::io::{Read, Write};
        let mut held = Vec::new();
        for stream in provider.incoming().flatten() {
            let mut stream = stream;
            let mut head = [0_u8; 2048];
            let read = stream.read(&mut head).unwrap_or(0);
            if String::from_utf8_lossy(&head[..read]).contains("/chat/completions") {
                held.push(stream);
                continue;
            }
            let body = r#"{"object":"list","data":[{"id":"fixture-model","object":"model"}]}"#;
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    let home = support::test_directory();
    support::write_model_fixture(
        home.path(),
        vec![support::provider_fixture(
            &endpoint,
            "fixture-key",
            "openai",
            "chat_completions",
            vec![json!({
                "model_id":"fixture-model",
                "parameters":support::model_parameters(false, false, "unsupported"),
                "purpose":"default",
            })],
        )],
    );
    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    client.runtime("reload_config", json!({}));
    let assistant = client.runtime(
        "create_assistant",
        json!({"name":"执行中删除","idempotency_key":"delete-running-plan"}),
    )["assistant_id"]
        .clone();
    let plan = client.runtime(
        "create_schedule",
        json!({
            "name":"running plan","enabled":true,"report_target":{"kind":"none"},
            "rule":{"type":"daily","time":"09:00"},
            "action":{"type":"agent","instructions":"hang","approval_mode":"auto"},
        }),
    )["schedule_id"]
        .clone();
    let database = home.path().join("users/_personal/data/runtime.sqlite3");
    Connection::open(&database)
        .unwrap()
        .execute(
            "UPDATE schedules SET owner_assistant_id=?1 WHERE schedule_id=?2",
            [assistant.as_str().unwrap(), plan.as_str().unwrap()],
        )
        .unwrap();
    client.runtime(
        "run_schedule_now",
        json!({"schedule_id":plan,"idempotency_key":"running-delete"}),
    );
    let count = |sql: &str| {
        Connection::open(&database)
            .unwrap()
            .query_row(sql, [], |row| row.get::<_, i64>(0))
            .unwrap()
    };
    let running = "SELECT COUNT(*) FROM runs WHERE status='running'";
    let deadline = Instant::now() + Duration::from_secs(20);
    while count(running) == 0 {
        assert!(Instant::now() < deadline, "plan did not start running");
        thread::sleep(Duration::from_millis(50));
    }
    let prepared = client.runtime(
        "prepare_delete_assistant",
        json!({"assistant_id":assistant}),
    );
    assert_eq!(prepared["impact"]["has_active_work"], true);
    let deleted = client.try_request(json!({
        "scope":"runtime",
        "payload":{"type":"delete_assistant","payload":{
            "assistant_id":assistant,"confirmation_token":prepared["confirmation_token"]}},
    }));
    if let Err((status, body)) = deleted {
        let output = host.kill();
        panic!(
            "delete failed ({status}): {body}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let left =
        "SELECT (SELECT COUNT(*) FROM schedules) + (SELECT COUNT(*) FROM schedule_executions)
        + (SELECT COUNT(*) FROM sessions) + (SELECT COUNT(*) FROM assistants)";
    let deadline = Instant::now() + Duration::from_secs(20);
    while count(left) != 0 {
        assert!(Instant::now() < deadline, "assistant data is still present");
        thread::sleep(Duration::from_millis(80));
    }
}

/// 收到过定时结果的会话与助理都能删除：投递回执随会话移除，只靠回执保留的结果文件一并清理
/// （v0.37.2 F02 验收）。
#[test]
fn sessions_and_assistants_that_received_reports_can_be_deleted() {
    let home = support::test_directory();
    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    let session =
        client.runtime("create_session", json!({"title":"收到汇报"}))["session"]["session_id"]
            .as_str()
            .unwrap()
            .to_owned();
    let data = home.path().join("users/_personal/data");
    let db = Connection::open(data.join("runtime.sqlite3")).unwrap();
    // 计划已删除、会话仍保留结果的状态：只剩回执与结果目录。
    let orphan = |execution: &str, session: &str| {
        db.execute(
            "INSERT INTO schedule_deliveries(execution_id,session_id,message_id,files_json)
             VALUES(?1,?2,?1,'[]')",
            [execution, session],
        )
        .unwrap();
        let results = data.join("scheduled-runs").join(execution);
        std::fs::create_dir_all(&results).unwrap();
        results
    };
    let results = orphan("scheduled_session_report", &session);
    client.runtime("archive_session", json!({"session_id":session}));
    let prepared = client.runtime("prepare_delete_session", json!({"session_id":session}));
    client.runtime(
        "delete_session",
        json!({"session_id":session,"confirmation_token":prepared["confirmation_token"]}),
    );
    assert!(!results.exists());

    let assistant = client.runtime(
        "create_assistant",
        json!({"name":"收到汇报","idempotency_key":"delete-reported"}),
    )["assistant_id"]
        .clone();
    let controller =
        client.runtime("create_session", json!({"title":"主控"}))["session"]["session_id"]
            .as_str()
            .unwrap()
            .to_owned();
    // 主控在首次来信时建立；这里把普通会话改写为它的工作会话来模拟。
    db.execute(
        "UPDATE sessions SET assistant_id=?1 WHERE session_id=?2",
        [assistant.as_str().unwrap(), &controller],
    )
    .unwrap();
    let results = orphan("scheduled_assistant_report", &controller);
    let prepared = client.runtime(
        "prepare_delete_assistant",
        json!({"assistant_id":assistant}),
    );
    client.runtime(
        "delete_assistant",
        json!({"assistant_id":assistant,"confirmation_token":prepared["confirmation_token"]}),
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    while results.exists() {
        assert!(
            Instant::now() < deadline,
            "report results are still present"
        );
        thread::sleep(Duration::from_millis(80));
    }
    let left: i64 = db
        .query_row(
            "SELECT (SELECT COUNT(*) FROM schedule_deliveries) + (SELECT COUNT(*) FROM assistants)",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(left, 0);
}
