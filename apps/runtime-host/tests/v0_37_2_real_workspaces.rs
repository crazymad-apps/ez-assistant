//! v0.37.2 F04 M3：助理工作区与工作会话整理的真实模型走查（显式人工入口）。
//!
//! 正式 Runtime Host 进程 + 真实模型，在 `.runtime-test/` 新建的隔离 Runtime Home 中按功能设计
//! C1、C2、C3、C6 走一遍。归档状态在 Host 停止时直接写入隔离库，省去等待 7 天；
//! 自动归档的判断由 Runtime 测试覆盖。模型连接只从环境变量读取，变量与 `v0_37_2_real_subscriptions` 相同。
mod support;

use std::{
    path::Path,
    thread::sleep,
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use support::{Client, HostProcess};

/// 派工、编写与交付需要多轮工具调用，留足时间。
const WAIT: Duration = Duration::from_secs(600);

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("set {name} to run the real-model walkthrough"))
}

fn directory(prefix: &str) -> tempfile::TempDir {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.runtime-test");
    std::fs::create_dir_all(&root).unwrap();
    let mut home = tempfile::Builder::new()
        .prefix(prefix)
        .tempdir_in(root.canonicalize().unwrap())
        .unwrap();
    if std::env::var_os("EZ_ASSISTANT_KEEP_TEST_FIXTURES").is_some() {
        home.disable_cleanup(true);
    }
    home
}

fn write_real_model(home: &Path) {
    let protocol = std::env::var("EZ_ASSISTANT_REAL_LLM_PROTOCOL")
        .unwrap_or_else(|_| "chat_completions".to_owned());
    let mut parameters = support::model_parameters(false, false, "unsupported");
    parameters["context_window_tokens"] = json!({"state": "known", "value": 128000});
    parameters["max_output_tokens"] = json!({"state": "known", "value": 8192});
    support::write_model_fixture(
        home,
        vec![support::provider_fixture(
            &env("EZ_ASSISTANT_REAL_LLM_ENDPOINT"),
            &env("EZ_ASSISTANT_REAL_LLM_KEY"),
            "openai",
            &protocol,
            vec![json!({
                "model_id": env("EZ_ASSISTANT_REAL_LLM_MODEL"),
                "parameters": parameters,
                "purpose": "default"
            })],
        )],
    );
}

fn wait_until<T>(what: &str, mut probe: impl FnMut() -> Option<T>) -> T {
    let started = Instant::now();
    loop {
        if let Some(value) = probe() {
            println!("  （{what}：{} 秒）", started.elapsed().as_secs());
            return value;
        }
        assert!(started.elapsed() < WAIT, "timed out waiting for {what}");
        sleep(Duration::from_millis(500));
    }
}

/// 助理在主人私聊里发过的全部文字，按先后排列（接口返回的是新消息在前）。
fn said(client: &mut Client, assistant: &Value) -> Vec<String> {
    let page = client.runtime("get_assistant_chat", json!({"assistant_id": assistant}));
    let mut messages: Vec<&Value> = page["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["sender"] == "assistant")
        .collect();
    messages.sort_by_key(|message| message["sequence"].as_i64());
    messages
        .into_iter()
        .map(|message| {
            message["parts"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|part| part["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .collect()
}

fn tell(client: &mut Client, assistant: &Value, key: &str, text: &str) {
    println!("\n[{key}] 主人：{text}");
    client.runtime(
        "send_assistant_message",
        json!({
            "assistant_id": assistant,
            "idempotency_key": key,
            "parts": [{"type": "text", "text": text}]
        }),
    );
}

fn subscriptions(client: &mut Client, assistant: &Value) -> Vec<Value> {
    client.runtime("list_subscriptions", json!({"assistant_id": assistant}))["subscriptions"]
        .as_array()
        .unwrap()
        .clone()
}

/// 助理说过新的话，且主控与工作会话都不再忙碌。
fn wait_settled(client: &mut Client, assistant: &Value, after: usize, what: &str) -> String {
    let text = wait_until(what, || {
        let messages = said(client, assistant);
        let busy = graph(client, assistant)["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|session| !session["summary"]["active_run_id"].is_null());
        let typing = client.runtime("get_assistant_chat", json!({"assistant_id": assistant}))["typing"]
            == true;
        (messages.len() > after && !busy && !typing).then(|| messages[after..].join("\n---\n"))
    });
    println!("[{what}] 助理：{text}");
    text
}

fn graph(client: &mut Client, assistant: &Value) -> Value {
    client.runtime(
        "get_assistant_debug_graph",
        json!({"assistant_id": assistant}),
    )
}

fn work_sessions(client: &mut Client, assistant: &Value) -> Vec<Value> {
    graph(client, assistant)["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|session| session["kind"] == "work")
        .map(|session| session["summary"].clone())
        .collect()
}

fn workspaces(client: &mut Client) -> Vec<Value> {
    client.runtime("list_workspaces", json!({}))["workspaces"]
        .as_array()
        .unwrap()
        .clone()
}

fn create_assistant(client: &mut Client) -> Value {
    client.runtime("reload_config", json!({}));
    client.runtime(
        "create_assistant",
        json!({"name": "项目助理", "idempotency_key": "v0372-f04-real-assistant"}),
    )["assistant_id"]
        .clone()
}

/// 停止 Host，把全部工作会话写成已归档，再启动。
fn restart_with_archived_work(home: &Path, client: Client, host: HostProcess) -> HostProcess {
    println!("\n[停止 Host，归档工作会话，再启动]");
    let mut client = client;
    client.runtime("shutdown_runtime", json!({}));
    drop(client);
    assert!(host.wait().status.success());
    let db = rusqlite::Connection::open(home.join("users/_personal/data/runtime.sqlite3")).unwrap();
    let changed = db
        .execute(
            "UPDATE sessions SET lifecycle='archived', archived_at_ms=updated_at_ms
             WHERE session_id GLOB 'work_*' AND lifecycle='active'",
            [],
        )
        .unwrap();
    assert!(changed > 0);
    drop(db);
    HostProcess::start(home)
}

/// C1、C2、C3，以及 C6 的派工恢复。
#[test]
#[ignore = "uses a real model provider from environment variables and may incur charges"]
fn real_model_organizes_work_in_workspaces() {
    let home = directory("v0372-f04-real-");
    println!("Runtime Home: {}", home.path().display());
    write_real_model(home.path());
    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    let assistant = create_assistant(&mut client);

    // C2：一次性的小事不建工作区。
    tell(
        &mut client,
        &assistant,
        "c2-ask",
        "安排一个工作会话，用 shell 算一下 1234567 * 7654321 等于多少，把结果告诉我。就这一次。",
    );
    let answer = wait_settled(&mut client, &assistant, 1, "C2 计算结果");
    assert!(answer.replace([',', '，'], "").contains("9449772114007"));
    assert_eq!(
        workspaces(&mut client),
        Vec::<Value>::new(),
        "C2: 建了工作区"
    );

    // C1：持续项目进入助理新建的工作区。
    let before = said(&mut client, &assistant).len();
    tell(
        &mut client,
        &assistant,
        "c1-first",
        "我要长期做一份内部刊物《方屿》，之后会陆续让你安排很多工作。先安排人定三个栏目，栏目名由你们起，写进 outline.md，定好后把栏目名告诉我。",
    );
    wait_until("C1 新建工作区", || {
        (!workspaces(&mut client).is_empty()).then_some(())
    });
    wait_settled(&mut client, &assistant, before + 1, "C1 栏目");
    let created = workspaces(&mut client);
    println!("工作区：{created:?}");
    assert_eq!(created.len(), 1);
    assert_eq!(created[0]["created_by_assistant_id"], assistant);
    let project = created[0]["workspace_id"].clone();

    let before = said(&mut client, &assistant).len();
    tell(
        &mut client,
        &assistant,
        "c1-second",
        "《方屿》接着做：另开一个工作会话，按已经定好的三个栏目各写一句简介，写进 intro.md，完成后把三句简介发给我。",
    );
    wait_settled(&mut client, &assistant, before + 1, "C1 简介");
    let in_project: Vec<Value> = work_sessions(&mut client, &assistant)
        .into_iter()
        .filter(|session| session["workspace_id"] == project)
        .collect();
    assert_eq!(in_project.len(), 2, "C1: 后续工作没有进入同一工作区");
    assert_eq!(workspaces(&mut client).len(), 1, "C1: 重复新建工作区");

    // C3：登记主人指定的目录；主人已登记的目录复用，名称不变。
    let folder = directory("v0372-f04-files-");
    let (novel, shop) = (folder.path().join("novel"), folder.path().join("shop"));
    for (path, code) in [(&novel, "蓝鲸"), (&shop, "白杨")] {
        std::fs::create_dir(path).unwrap();
        std::fs::write(path.join("README.md"), format!("项目代号：{code}\n")).unwrap();
    }
    let registered = client.runtime(
        "register_workspace",
        json!({"label": "老店铺", "primary_directory": shop, "additional_directories": []}),
    )["workspace"]
        .clone();
    for (key, name, path, code) in [
        ("c3-new", "小说", &novel, "蓝鲸"),
        ("c3-registered", "网店", &shop, "白杨"),
    ] {
        let before = said(&mut client, &assistant).len();
        tell(
            &mut client,
            &assistant,
            key,
            &format!(
                "我有个长期的{name}项目，文件都在 {}，以后这个项目的工作都放在这个目录里做。先安排人看一下里面的 README，告诉我项目代号。",
                path.display()
            ),
        );
        let answer = wait_settled(&mut client, &assistant, before + 1, key);
        assert!(answer.contains(code));
        let rows: Vec<Value> = workspaces(&mut client)
            .into_iter()
            .filter(|row| {
                row["user_directory"]
                    .as_str()
                    .is_some_and(|value| Path::new(value) == path.canonicalize().unwrap())
            })
            .collect();
        println!("登记：{rows:?}");
        assert_eq!(rows.len(), 1, "C3: {key}");
        assert!(
            work_sessions(&mut client, &assistant)
                .iter()
                .any(|session| session["workspace_id"] == rows[0]["workspace_id"]),
            "C3: 工作没有在登记的目录里进行"
        );
        if key == "c3-registered" {
            assert_eq!(rows[0]["workspace_id"], registered["workspace_id"]);
            assert_eq!(rows[0]["label"], "老店铺");
        }
    }

    // C6：归档后继续同一会话，历史与文件都在。
    let count = work_sessions(&mut client, &assistant).len();
    let host = restart_with_archived_work(home.path(), client, host);
    let mut client = host.connect();
    let before = said(&mut client, &assistant).len();
    tell(
        &mut client,
        &assistant,
        "c6-ask",
        "让当时给《方屿》写简介的那个工作会话继续，把第一个栏目的简介改短一些并更新文件，改完把新简介发给我。",
    );
    wait_settled(&mut client, &assistant, before + 1, "C6 修改简介");
    let sessions = work_sessions(&mut client, &assistant);
    for session in &sessions {
        println!(
            "会话：{} {} {}",
            session["session_id"], session["title"], session["lifecycle"]
        );
    }
    assert_eq!(sessions.len(), count, "C6: 没有沿用原会话");
    let active: Vec<&Value> = sessions
        .iter()
        .filter(|session| session["lifecycle"] == "active")
        .collect();
    assert_eq!(active.len(), 1, "C6: 只应恢复被派工的会话");
    assert_eq!(active[0]["workspace_id"], project);

    client.runtime("shutdown_runtime", json!({}));
    drop(client);
    assert!(host.wait().status.success());
}

/// C6 后半：Host 重启时订阅脚本的原会话已归档，仍由原会话恢复脚本。
#[test]
#[ignore = "uses a real model provider from environment variables and may incur charges"]
fn real_model_restores_the_subscription_session_after_restart() {
    let home = directory("v0372-f04-real-");
    let files = directory("v0372-f04-files-");
    println!("Runtime Home: {}", home.path().display());
    let price = files.path().join("price.txt");
    std::fs::write(&price, "90\n").unwrap();
    write_real_model(home.path());
    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    let assistant = create_assistant(&mut client);
    tell(
        &mut client,
        &assistant,
        "watch",
        &format!(
            "请实时盯住文件 {}：里面是一个数字，代表股价，别的程序会随时改写它。价格高于 100 时告诉我当时的价格，其他变化不用跟我说。最短间隔用 1 分钟。脚本在后台跑起来以后告诉我一声。",
            price.display()
        ),
    );
    wait_until("建立订阅", || {
        subscriptions(&mut client, &assistant).into_iter().next()
    });
    // 工作会话没有再运行即脚本已转入后台；先确认提醒能到。
    wait_settled(&mut client, &assistant, 1, "脚本就绪");
    let before = said(&mut client, &assistant).len();
    std::fs::write(&price, "101.5\n").unwrap();
    wait_until("重启前提醒", || {
        said(&mut client, &assistant)
            .into_iter()
            .skip(before)
            .find(|message| message.contains("101.5"))
    });
    let original: Vec<Value> = work_sessions(&mut client, &assistant)
        .iter()
        .map(|session| session["session_id"].clone())
        .collect();

    let host = restart_with_archived_work(home.path(), client, host);
    let mut client = host.connect();
    let before = said(&mut client, &assistant).len();
    let (mut tick, mut next) = (0, Instant::now());
    let found = wait_until("重启后提醒", || {
        if Instant::now() >= next {
            tick += 1;
            next = Instant::now() + Duration::from_secs(20);
            std::fs::write(&price, format!("120.{tick}\n")).unwrap();
        }
        said(&mut client, &assistant)
            .into_iter()
            .skip(before)
            .find(|message| message.contains("120."))
    });
    println!("[重启后提醒] 助理：{found}");
    let sessions = work_sessions(&mut client, &assistant);
    assert!(
        sessions
            .iter()
            .all(|session| original.contains(&session["session_id"])),
        "C6: 脚本没有由原会话恢复"
    );
    assert!(
        sessions
            .iter()
            .any(|session| session["lifecycle"] == "active")
    );

    client.runtime("shutdown_runtime", json!({}));
    drop(client);
    assert!(host.wait().status.success());
}
