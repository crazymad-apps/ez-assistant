//! v0.37.2 F02 M2：分身定时任务的真实模型走查（显式人工入口）。
//!
//! 正式 Runtime Host 进程 + 本地假钉钉 + 真实模型，在 `.runtime-test/` 新建的隔离 Runtime Home 中
//! 按功能设计 C1–C5 与 C10 走一遍：自行办理时分身直接为联系人建好任务，执行结果由分身发给联系人；
//! 其他联系人看不到；联系人通过对话修改与删除；委托办理时新建任务先等主人确认（修改后批准），
//! 每次执行结果也先等主人放行；群的任务结果发到群里；任务执行中删除助理时一并清理。
//!
//! 模型连接只从环境变量读取，测试不打印、不落盘到仓库：
//! `EZ_ASSISTANT_REAL_LLM_ENDPOINT`（含 `/v1` 的 OpenAI 兼容地址）、`EZ_ASSISTANT_REAL_LLM_KEY`、
//! `EZ_ASSISTANT_REAL_LLM_MODEL`，可选 `EZ_ASSISTANT_REAL_LLM_PROTOCOL`（`chat_completions`／`responses`，
//! 缺省 `chat_completions`）。
#[path = "support/dingtalk.rs"]
mod dingtalk;
mod support;

use std::{
    path::Path,
    time::{Duration, Instant},
};

use dingtalk::{FakeDingTalk, GROUP, GROUP_NAME, bot_message, group_message, text_body};
use serde_json::{Value, json};
use support::{Client, HostProcess};

const CLIENT_ID: &str = "ding-v0372-f02-app";
const SECRET: &str = "fixture-v0372-secret";
const OWNER: &str = "064907000000000301";
const ZHANG: &str = "064907000000000302";
const LI: &str = "064907000000000303";
/// 真实模型一次接待可能多轮工具调用，留足时间。
const WAIT: Duration = Duration::from_secs(240);

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("set {name} to run the real-model walkthrough"))
}

fn home() -> tempfile::TempDir {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.runtime-test");
    std::fs::create_dir_all(&root).unwrap();
    let mut home = tempfile::Builder::new()
        .prefix("v0372-f02-real-")
        .tempdir_in(root)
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
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(value) = probe() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(200));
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

fn sent_to(fake: &FakeDingTalk, staff: &str) -> Vec<String> {
    fake.sent_messages()
        .into_iter()
        .filter(|sent| sent.user_ids.iter().any(|id| id == staff))
        .map(|sent| {
            sent.msg_param["content"]
                .as_str()
                .or_else(|| sent.msg_param["text"].as_str())
                .unwrap_or_default()
                .to_owned()
        })
        .collect()
}

fn sent_to_group(fake: &FakeDingTalk) -> Vec<String> {
    fake.sent_messages()
        .into_iter()
        .filter(|sent| sent.group.as_deref() == Some(GROUP))
        .map(|sent| sent.msg_param.to_string())
        .collect()
}

/// 发一条消息并等到对方至少收到一条新回复；返回本轮收到的全部回复。
fn ask(fake: &FakeDingTalk, staff: &str, nick: &str, id: &str, text: &str) -> String {
    let before = sent_to(fake, staff).len();
    let mut data = bot_message(CLIENT_ID, staff, id, "text", text_body(text));
    data["senderNick"] = json!(nick);
    fake.push_bot_message(&data);
    wait_until(&format!("reply to {id}"), || {
        let all = sent_to(fake, staff);
        (all.len() > before).then_some(())
    });
    // 分身可能连发几条；稍等收齐。
    std::thread::sleep(Duration::from_secs(5));
    let reply = sent_to(fake, staff)[before..].join("\n");
    println!("\n[{id}] {nick}：{text}\n[{id}] 回复：{reply}");
    reply
}

fn contact_id(client: &mut Client, assistant: &Value, name: &str) -> Value {
    client.runtime(
        "list_assistant_contacts",
        json!({"assistant_id": assistant}),
    )["contacts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|contact| contact["display_name"] == name)
        .unwrap_or_else(|| panic!("contact {name} missing"))["contact_id"]
        .clone()
}

fn schedules(client: &mut Client, assistant: &Value, contact: &Value) -> Vec<Value> {
    let listed = client.runtime(
        "list_schedules",
        json!({
            "owner": {"kind": "contact", "assistant_id": assistant, "contact_id": contact},
            "page": {"offset": 0, "limit": 50}
        }),
    );
    let plans: Vec<Value> = listed["schedules"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|plan| plan["deleting"] != true)
        .cloned()
        .collect();
    println!("\n定时任务（{} 个）", plans.len());
    for plan in &plans {
        println!(
            "  - {} · {} · 启用 {} · 下次 {} · {}",
            plan["settings"]["name"],
            plan["settings"]["rule"],
            plan["settings"]["enabled"],
            plan["next_run_at"],
            plan["settings"]["action"]["instructions"]
        );
    }
    plans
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

fn wait_confirmation(client: &mut Client, assistant: &Value, purpose: &str) -> Value {
    let found = wait_until(&format!("{purpose} confirmation"), || {
        confirmations(client, assistant)
            .into_iter()
            .find(|item| item["purpose"] == purpose)
    });
    println!(
        "\n[待确认 {purpose}]\n{}",
        found["message"].as_str().unwrap_or_default()
    );
    found
}

fn resolve(client: &mut Client, confirmation: &Value, action: Value) {
    let result = client.runtime(
        "resolve_assistant_confirmation",
        json!({"confirmation_id": confirmation["confirmation_id"], "action": action}),
    );
    println!("[处理结果] {result}");
}

fn run_now(client: &mut Client, plan: &Value, key: &str) {
    let result = client.runtime(
        "run_schedule_now",
        json!({"schedule_id": plan["schedule_id"], "idempotency_key": key}),
    );
    assert_eq!(result["type"], "accepted", "run_schedule_now: {result}");
}

/// 等到对方收到新的消息（不发新消息），返回本轮收到的全部内容。
fn wait_reply(fake: &FakeDingTalk, staff: &str, before: usize, label: &str) -> String {
    wait_until(label, || {
        (sent_to(fake, staff).len() > before).then_some(())
    });
    std::thread::sleep(Duration::from_secs(5));
    let reply = sent_to(fake, staff)[before..].join("\n");
    println!("\n[{label}] 收到：{reply}");
    reply
}

fn reception(channel_id: &Value, mode: &str, confirm: bool) -> Value {
    json!({
        "channel_id": channel_id,
        "reception": {
            "enabled": true,
            "mode": mode,
            "confirm_delegation": confirm,
            "confirm_delivery": confirm,
            "permissions": {
                "deny_shell": true,
                "deny_file_access": true,
                "mcp_allowlist": [],
                "skill_allowlist": [],
                "plugin_allowlist": []
            }
        }
    })
}

#[test]
#[ignore = "uses a real model provider from environment variables and may incur charges"]
fn real_model_contact_schedules_walkthrough() {
    let fake = FakeDingTalk::start(CLIENT_ID, SECRET, &[OWNER, ZHANG, LI]);
    let home = home();
    println!("Runtime Home: {}", home.path().display());
    write_real_model(home.path());
    let host = HostProcess::start_with_env(
        home.path(),
        &[("EZ_ASSISTANT_DINGTALK_BASE_URL", fake.base_url())],
    );
    let mut client = host.connect();
    client.runtime("reload_config", json!({}));

    let assistant = client.runtime(
        "create_assistant",
        json!({
            "name": "仓库助理",
            "idempotency_key": "v0372-f02-real-assistant",
            "capabilities": {
                "deny_shell": true,
                "deny_file_access": true,
                "mcp_allowlist": [],
                "skill_allowlist": [],
                "plugin_allowlist": []
            }
        }),
    )["assistant_id"]
        .clone();
    channel(
        &mut client,
        "connect",
        json!({
            "assistant_id": assistant,
            "credentials": {"platform": "dingtalk", "client_id": CLIENT_ID, "client_secret": SECRET}
        }),
    );
    fake.wait_connections(1, WAIT);
    let channel_id = channel(&mut client, "list", json!({"assistant_id": assistant}))["channels"]
        [0]["channel_id"]
        .clone();
    let code = channel(
        &mut client,
        "start_pairing",
        json!({"channel_id": channel_id}),
    )["code"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut pairing = bot_message(CLIENT_ID, OWNER, "pair-owner", "text", text_body(&code));
    pairing["senderNick"] = json!("主人");
    fake.push_bot_message(&pairing);
    fake.wait_sent(1, WAIT);
    channel(
        &mut client,
        "update_reception",
        reception(&channel_id, "self_service", false),
    );

    // C1：自行办理，分身直接建好任务；立即执行一次，结果由分身发给张三。
    let c1 = ask(
        &fake,
        ZHANG,
        "张三",
        "c1-create",
        "你好，我是仓库的张三。请帮我建一个定时任务：每天早上 9 点提醒我“检查冷库温度并登记”。",
    );
    let zhang = contact_id(&mut client, &assistant, "张三");
    let plans = schedules(&mut client, &assistant, &zhang);
    assert_eq!(plans.len(), 1, "C1: 分身没有建好任务；回复：{c1}");
    assert_eq!(
        plans[0]["settings"]["rule"]["time"], "09:00",
        "C1: 时间不对"
    );
    let before = sent_to(&fake, ZHANG).len();
    run_now(&mut client, &plans[0], "c1-run");
    let c1_result = wait_reply(&fake, ZHANG, before, "C1 定时结果");
    assert!(c1_result.contains("冷库"), "C1: 定时结果没有发给张三");

    // C4：李四看不到张三的任务。
    let c4 = ask(
        &fake,
        LI,
        "李四",
        "c4-list",
        "你好，我是李四。请列出我名下现在有哪些定时任务？",
    );
    let li = contact_id(&mut client, &assistant, "李四");
    assert!(schedules(&mut client, &assistant, &li).is_empty());
    assert!(!c4.contains("冷库"), "C4: 李四看到了张三的任务");

    // C5：张三通过对话修改、暂停后删除。
    ask(
        &fake,
        ZHANG,
        "张三",
        "c5-update",
        "把刚才那个冷库提醒改到每天早上 10 点半。",
    );
    let plans = schedules(&mut client, &assistant, &zhang);
    assert_eq!(plans.len(), 1);
    assert_eq!(
        plans[0]["settings"]["rule"]["time"], "10:30",
        "C5: 修改未生效"
    );
    ask(&fake, ZHANG, "张三", "c5-pause", "先暂停这个冷库提醒。");
    let plans = schedules(&mut client, &assistant, &zhang);
    assert_eq!(plans[0]["settings"]["enabled"], false, "C5: 暂停未生效");
    ask(
        &fake,
        ZHANG,
        "张三",
        "c5-delete",
        "算了，把这个冷库提醒删掉吧。",
    );
    assert!(
        schedules(&mut client, &assistant, &zhang).is_empty(),
        "C5: 删除未生效"
    );

    // C2：委托办理且开启委托前确认，新建先等主人确认；主人改写每次要做的事后批准。
    channel(
        &mut client,
        "update_reception",
        reception(&channel_id, "delegate", true),
    );
    let c2 = ask(
        &fake,
        ZHANG,
        "张三",
        "c2-create",
        "再帮我建一个定时任务：每周一早上 9 点提醒我“提交上周出入库周报”。",
    );
    assert!(
        schedules(&mut client, &assistant, &zhang).is_empty(),
        "C2: 未经确认就建好了任务；回复：{c2}"
    );
    let pending = wait_confirmation(&mut client, &assistant, "schedule");
    let before = sent_to(&fake, ZHANG).len();
    resolve(
        &mut client,
        &pending,
        json!({"type": "send", "text": "提醒张三提交上周出入库周报，并抄送仓库主管。"}),
    );
    let c2_receipt = wait_reply(&fake, ZHANG, before, "C2 确认结果");
    let plans = wait_until("approved schedule", || {
        let plans = schedules(&mut client, &assistant, &zhang);
        (!plans.is_empty()).then_some(plans)
    });
    assert!(
        plans[0]["settings"]["action"]["instructions"]
            .as_str()
            .unwrap()
            .contains("抄送仓库主管"),
        "C2: 修改后批准未写入"
    );
    assert!(
        c2_receipt.contains("主管"),
        "C2: 分身没有按改后的内容告知；回复：{c2_receipt}"
    );

    // C3：开启交付前确认，执行结果先等主人放行。
    let before = sent_to(&fake, ZHANG).len();
    run_now(&mut client, &plans[0], "c3-run");
    let report = wait_confirmation(&mut client, &assistant, "work_result");
    assert_eq!(
        sent_to(&fake, ZHANG).len(),
        before,
        "C3: 结果未经放行就发给了张三"
    );
    resolve(&mut client, &report, json!({"type": "send"}));
    let c3 = wait_reply(&fake, ZHANG, before, "C3 放行后");
    assert!(c3.contains("周报"), "C3: 放行后张三没有收到结果");

    // C2：驳回的新建不生效。
    ask(
        &fake,
        ZHANG,
        "张三",
        "c2-reject",
        "再建一个定时任务：每天下午 5 点提醒我关闭仓库大门。",
    );
    let pending = wait_confirmation(&mut client, &assistant, "schedule");
    let before = sent_to(&fake, ZHANG).len();
    resolve(&mut client, &pending, json!({"type": "reject"}));
    wait_reply(&fake, ZHANG, before, "C2 驳回后");
    assert_eq!(
        schedules(&mut client, &assistant, &zhang).len(),
        1,
        "C2: 驳回的任务被建立"
    );

    // C4：群的任务归属群，结果发到群里，不发给建任务的人。
    let say = |id: &str, text: &str| {
        println!("\n[{id}] 群里 张三：{text}");
        fake.push_bot_message(&group_message(
            CLIENT_ID,
            ZHANG,
            "张三",
            id,
            "text",
            text_body(text),
        ));
    };
    say("g-hello", "大家好，这里是仓库群。");
    let group = wait_until("group registered", || {
        client.runtime(
            "list_assistant_contacts",
            json!({"assistant_id": assistant}),
        )["contacts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|contact| contact["display_name"] == GROUP_NAME)
            .map(|contact| contact["contact_id"].clone())
    });
    let mut group_reception = reception(&channel_id, "self_service", false);
    group_reception
        .as_object_mut()
        .unwrap()
        .remove("channel_id");
    group_reception["contact_id"] = group.clone();
    channel(&mut client, "update_group_reception", group_reception);
    say(
        "g-create",
        "请给本群建一个定时任务：每天下午 6 点在群里提醒大家“锁好仓库大门”。",
    );
    let plans = wait_until("group schedule", || {
        let plans = schedules(&mut client, &assistant, &group);
        (!plans.is_empty()).then_some(plans)
    });
    // 等建任务这一轮的回复发完，再触发执行。
    std::thread::sleep(Duration::from_secs(15));
    let (group_before, zhang_before) = (sent_to_group(&fake).len(), sent_to(&fake, ZHANG).len());
    run_now(&mut client, &plans[0], "g-run");
    wait_until("group result", || {
        (sent_to_group(&fake).len() > group_before).then_some(())
    });
    let result = sent_to_group(&fake)[group_before..].join("\n");
    println!("\n[C4 群定时结果] 群里收到：{result}");
    assert!(result.contains("大门"), "C4: 群里没有收到定时结果");
    assert_eq!(
        sent_to(&fake, ZHANG).len(),
        zhang_before,
        "C4: 群的结果发给了张三"
    );

    // C10：任务正在执行时删除助理，任务与执行记录一并删除。
    run_now(&mut client, &plans[0], "g-run-delete");
    let prepared = client.runtime(
        "prepare_delete_assistant",
        json!({"assistant_id": assistant}),
    );
    println!("\n[删除影响] {}", prepared["impact"]);
    assert_eq!(prepared["impact"]["schedule_count"], 2);
    client.runtime(
        "delete_assistant",
        json!({"assistant_id": assistant, "confirmation_token": prepared["confirmation_token"]}),
    );
    wait_until("assistant and schedules removed", || {
        let db = rusqlite::Connection::open_with_flags(
            home.path().join("users/_personal/data/runtime.sqlite3"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let left: i64 = db
            .query_row(
                "SELECT (SELECT COUNT(*) FROM schedules) + (SELECT COUNT(*) FROM schedule_executions)
                    + (SELECT COUNT(*) FROM assistants)",
                [],
                |row| row.get(0),
            )
            .unwrap();
        (left == 0).then_some(())
    });
    drop(client);
    drop(host);
}
