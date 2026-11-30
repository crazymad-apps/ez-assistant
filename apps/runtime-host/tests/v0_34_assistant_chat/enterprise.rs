//! 在两个企业成员各自的登录态内，验证同事名册和消息准入。
use super::*;
use std::sync::mpsc;

pub(super) async fn check(url: &str, alice: &str, bob: &str) {
    let (url, alice, bob) = (url.to_owned(), alice.to_owned(), bob.to_owned());
    tokio::task::spawn_blocking(move || check_members(url, alice, bob))
        .await
        .unwrap();
}

fn check_members(url: String, alice: String, bob: String) {
    let mut clients = [
        support::Client::connect(url.clone(), alice),
        support::Client::connect(url, bob),
    ];
    let assistants: Vec<[Value; 2]> = clients
        .iter_mut()
        .enumerate()
        .map(|(i, c)| {
            ["control", "peer"].map(|role| {
                c.runtime(
                    "create_assistant",
                    json!({"name":format!("member-{i}-{role}"),"idempotency_key":role}),
                )["assistant_id"]
                    .clone()
            })
        })
        .collect();
    let (tx, rx) = mpsc::channel();
    let router = Router::new().route("/v1/chat/completions", post({
        let assistants = assistants.clone();
        move |Json(req): Json<Value>| {
            let assistants = assistants.clone();
            let tx = tx.clone();
            async move {
                let messages = req["messages"].as_array().unwrap();
                let member = usize::from(messages.iter().any(|message| {
                    message["role"] == "user" && message["content"].to_string().contains("inspect-member-1")
                }));
                let last = messages.last().unwrap();
                let body = last["content"].to_string();
                let response = match last["tool_call_id"].as_str() {
                    Some("roster") => {
                        assert!(body.contains(assistants[member][1].as_str().unwrap()), "{body}");
                        assert!(!body.contains(assistants[member][0].as_str().unwrap()));
                        for foreign in &assistants[1-member] {
                            assert!(!body.contains(foreign.as_str().unwrap()));
                        }
                        support::named_tool_response("foreign","foreign","send_to_assistant",
                            json!({"assistant_id":assistants[1-member][1],"message":"cross member"}))
                    }
                    Some("foreign") => {
                        assert!(body.contains("peer_unavailable"), "{body}");
                        tx.send(member).unwrap();
                        support::chat_text_response("done","NO_REPLY")
                    }
                    _ => support::named_tool_response("roster","roster","list_assistants",json!({})),
                };
                ([("content-type", "text/event-stream")], response)
            }
        }
    }));
    let provider = support::FakeProvider::with_router(router);
    let fixture = support::provider_fixture(
        provider.endpoint(),
        "fixture",
        "local",
        "chat_completions",
        vec![
            json!({"model_id":"offline-model","parameters":support::model_parameters(false,false,"unsupported")}),
        ],
    );
    for (member, client) in clients.iter_mut().enumerate() {
        let provider_id = client.install_provider_fixture(&fixture);
        let assistant = &assistants[member][0];
        client.runtime("update_assistant", json!({"assistant_id":assistant,"model_selection":{"provider_instance_id":provider_id,"model_id":"offline-model"}}));
        client.runtime("send_assistant_message", json!({"assistant_id":assistant,"parts":[{"type":"text","text":format!("inspect-member-{member}")}],"idempotency_key":"lookup"}));
        assert_eq!(rx.recv_timeout(Duration::from_secs(15)).unwrap(), member);
    }

    // F03：右侧栏的文件、查找、计划与免打扰只对本成员可见、可改。
    let own = assistants[0][0].clone();
    clients[0].runtime(
        "update_assistant",
        json!({"assistant_id":own,"notifications_muted":true}),
    );
    let found = clients[0].runtime(
        "search_assistant_chat",
        json!({"assistant_id":own,"query":"inspect-member-0"}),
    );
    assert_eq!(found["hits"].as_array().unwrap().len(), 1, "{found}");
    for (command, payload) in [
        (
            "list_assistant_chat_files",
            json!({"assistant_id":own,"images_only":false}),
        ),
        (
            "search_assistant_chat",
            json!({"assistant_id":own,"query":"inspect"}),
        ),
        (
            "update_assistant",
            json!({"assistant_id":own,"notifications_muted":false}),
        ),
    ] {
        let failure = foreign_failure(&mut clients[1], command, payload);
        assert_eq!(failure, "assistant_not_found", "{command}");
    }
    let foreign_plans = clients[1].try_request(json!({"scope":"runtime","payload":{
        "type":"list_schedules",
        "payload":{"owner":{"kind":"assistant","assistant_id":own},"page":{"offset":0,"limit":10}}
    }}));
    if let Ok(result) = foreign_plans {
        assert!(
            result["payload"]["payload"]["schedules"]
                .as_array()
                .unwrap()
                .is_empty(),
            "{result}"
        );
    }
    let listed = clients[0].runtime("list_assistants", json!({}));
    let mine = listed["assistants"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["assistant_id"] == own)
        .unwrap();
    assert_eq!(mine["notifications_muted"], true);
}

fn foreign_failure(client: &mut support::Client, command: &str, payload: Value) -> String {
    let request = json!({"scope":"runtime","payload":{"type":command,"payload":payload}});
    match client.try_request(request) {
        Ok(result) => panic!("{command} crossed members: {result}"),
        Err((_status, body)) => body["error"]["code"].as_str().unwrap().to_owned(),
    }
}
