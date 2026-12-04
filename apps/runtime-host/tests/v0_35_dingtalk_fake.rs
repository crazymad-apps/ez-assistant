//! v0.35.0 F01 M0：校验测试用假钉钉服务与 M0 实测的真实平台行为一致。
//!
//! 这里用最朴素的同步 HTTP／WebSocket 客户端直接驱动假服务，不经过 Host；
//! 后续里程碑的 Host 集成测试依赖这些行为，因此平台形状变化时应先在此更新。
#[path = "support/dingtalk.rs"]
mod dingtalk;

use std::{net::TcpStream, time::Duration};

use dingtalk::{FakeDingTalk, SendFault, bot_message, text_body};
use reqwest::blocking::{Client, multipart};
use serde_json::{Value, json};
use tungstenite::{Message, WebSocket, stream::MaybeTlsStream};

const CLIENT_ID: &str = "ding-fake-app";
const SECRET: &str = "fake-secret";
const OWNER: &str = "064907000000000001";
const WAIT: Duration = Duration::from_secs(5);

fn http() -> Client {
    Client::builder()
        .timeout(Duration::from_secs(2))
        .build()
        .expect("HTTP client")
}

fn post(client: &Client, url: String, body: Value) -> (u16, Value) {
    let response = client.post(url).json(&body).send().expect("POST");
    let status = response.status().as_u16();
    (status, response.json().unwrap_or(Value::Null))
}

fn token(fake: &FakeDingTalk, client: &Client) -> String {
    let (status, body) = post(
        client,
        format!("{}/v1.0/oauth2/accessToken", fake.base_url()),
        json!({"appKey": CLIENT_ID, "appSecret": SECRET}),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["expireIn"], 7200);
    body["accessToken"].as_str().expect("token").to_owned()
}

fn open(fake: &FakeDingTalk, client: &Client, secret: &str) -> (u16, Value) {
    post(
        client,
        format!("{}/v1.0/gateway/connections/open", fake.base_url()),
        json!({
            "clientId": CLIENT_ID,
            "clientSecret": secret,
            "subscriptions": [{"type": "CALLBACK", "topic": "/v1.0/im/bot/messages/get"}],
        }),
    )
}

fn connect(endpoint: &str, ticket: &str) -> WebSocket<MaybeTlsStream<TcpStream>> {
    let (socket, _) =
        tungstenite::connect(format!("{endpoint}?ticket={ticket}")).expect("WebSocket connect");
    if let MaybeTlsStream::Plain(stream) = socket.get_ref() {
        stream.set_read_timeout(Some(WAIT)).expect("read timeout");
    }
    socket
}

fn read_frame(socket: &mut WebSocket<MaybeTlsStream<TcpStream>>) -> Value {
    loop {
        match socket.read().expect("read Stream frame") {
            Message::Text(text) => return serde_json::from_str(&text).expect("frame JSON"),
            Message::Close(_) => return Value::Null,
            _ => {}
        }
    }
}

fn respond(socket: &mut WebSocket<MaybeTlsStream<TcpStream>>, frame: &Value, data: Value) {
    let response = json!({
        "code": 200,
        "headers": {"messageId": frame["headers"]["messageId"], "contentType": "application/json"},
        "message": "OK",
        "data": data.to_string(),
    });
    socket
        .send(Message::Text(response.to_string().into()))
        .expect("send response");
}

#[test]
fn stream_connection_pushes_acknowledges_pings_and_disconnects() {
    let fake = FakeDingTalk::start(CLIENT_ID, SECRET, &[OWNER]);
    let client = http();

    let (status, body) = post(
        &client,
        format!("{}/v1.0/oauth2/accessToken", fake.base_url()),
        json!({"appKey": CLIENT_ID, "appSecret": "wrong"}),
    );
    assert_eq!(
        (status, body["code"].as_str()),
        (400, Some("invalidClientIdOrSecret"))
    );
    let (status, body) = open(&fake, &client, "wrong");
    assert_eq!((status, body["code"].as_str()), (401, Some("authFailed")));

    let (status, body) = open(&fake, &client, SECRET);
    assert_eq!(status, 200, "{body}");
    let endpoint = body["endpoint"].as_str().expect("endpoint").to_owned();
    let ticket = body["ticket"].as_str().expect("ticket").to_owned();
    let mut socket = connect(&endpoint, &ticket);
    fake.wait_connections(1, WAIT);

    // ticket 只能使用一次。
    assert!(tungstenite::connect(format!("{endpoint}?ticket={ticket}")).is_err());

    let data = bot_message(CLIENT_ID, OWNER, "msg-1", "text", text_body("你好"));
    let stream_id = fake.push_bot_message(&data);
    let frame = read_frame(&mut socket);
    assert_eq!(frame["type"], "CALLBACK");
    assert_eq!(frame["headers"]["topic"], "/v1.0/im/bot/messages/get");
    let pushed: Value =
        serde_json::from_str(frame["data"].as_str().expect("data string")).expect("data JSON");
    assert_eq!(pushed["conversationType"], "1");
    assert_eq!(pushed["senderStaffId"], OWNER);
    assert_eq!(pushed["robotCode"], CLIENT_ID);
    assert_eq!(pushed["text"]["content"], "你好");
    respond(&mut socket, &frame, json!({"response": null}));
    assert_eq!(fake.wait_response(&stream_id, WAIT)["code"], 200);

    let ping_id = fake.ping();
    let frame = read_frame(&mut socket);
    assert_eq!(
        (frame["type"].as_str(), frame["headers"]["topic"].as_str()),
        (Some("SYSTEM"), Some("ping"))
    );
    let opaque: Value =
        serde_json::from_str(frame["data"].as_str().expect("ping data")).expect("ping JSON");
    respond(&mut socket, &frame, opaque.clone());
    let echoed = fake.wait_response(&ping_id, WAIT);
    assert_eq!(
        serde_json::from_str::<Value>(echoed["data"].as_str().expect("echo")).expect("echo JSON"),
        opaque
    );

    fake.disconnect_all("server maintenance");
    let frame = read_frame(&mut socket);
    assert_eq!(frame["headers"]["topic"], "disconnect");
    assert!(
        read_frame(&mut socket).is_null(),
        "server closes after disconnect"
    );
    assert_eq!(fake.connection_count(), 0);
    assert_eq!(fake.open_requests(), 2);
}

#[test]
fn openapi_send_upload_download_and_faults_match_platform() {
    let fake = FakeDingTalk::start(CLIENT_ID, SECRET, &[OWNER]);
    let client = http();
    let tk = token(&fake, &client);
    let base = fake.base_url().to_owned();
    let send = |user: &str, key: &str, param: Value| {
        let response = client
            .post(format!("{base}/v1.0/robot/oToMessages/batchSend"))
            .header("x-acs-dingtalk-access-token", &tk)
            .json(&json!({"robotCode": CLIENT_ID, "userIds": [user], "msgKey": key, "msgParam": param.to_string()}))
            .send();
        response.map(|r| {
            (
                r.status().as_u16(),
                r.json::<Value>().unwrap_or(Value::Null),
            )
        })
    };

    let file = multipart::Form::new().part(
        "media",
        multipart::Part::bytes(b"# report".to_vec()).file_name("report.md"),
    );
    let uploaded: Value = client
        .post(format!("{base}/media/upload?access_token={tk}&type=file"))
        .multipart(file)
        .send()
        .expect("upload")
        .json()
        .expect("upload JSON");
    assert_eq!(uploaded["errcode"], 0);
    let media_id = uploaded["media_id"].as_str().expect("media id").to_owned();
    assert_eq!(fake.uploads()[0].file_name, "report.md");

    let (status, body) = send(
        OWNER,
        "sampleFile",
        json!({"mediaId": media_id, "fileName": "report.md", "fileType": "md"}),
    )
    .expect("send file");
    assert_eq!(status, 200, "{body}");
    let key = body["processQueryKey"]
        .as_str()
        .expect("process query key")
        .to_owned();
    assert_eq!(fake.sent_messages()[0].msg_param["fileName"], "report.md");

    let (status, body) = send(
        OWNER,
        "sampleFile",
        json!({"mediaId": media_id, "fileName": "README", "fileType": ""}),
    )
    .expect("send");
    assert_eq!(
        (status, body["code"].as_str()),
        (400, Some("miss.param.file"))
    );
    let (status, body) = send("someone-else", "sampleText", json!({"content": "x"})).expect("send");
    assert_eq!(
        (status, body["code"].as_str()),
        (400, Some("staffId.notExisted"))
    );
    let (status, body) = send(OWNER, "sampleNope", json!({})).expect("send");
    assert_eq!(
        (status, body["code"].as_str()),
        (400, Some("invalidParameter.msgKey.invalid"))
    );

    fake.inject_send_fault(SendFault::FlowControlled);
    let (status, body) = send(OWNER, "sampleText", json!({"content": "限流"})).expect("send");
    assert_eq!(status, 200);
    assert_eq!(body["flowControlledStaffIdList"], json!([OWNER]));
    assert!(body.get("processQueryKey").is_none());
    fake.inject_send_fault(SendFault::ServerError);
    assert_eq!(
        send(OWNER, "sampleText", json!({"content": "500"}))
            .expect("send")
            .0,
        500
    );
    fake.inject_send_fault(SendFault::Hang);
    assert!(
        send(OWNER, "sampleText", json!({"content": "未知"})).is_err(),
        "response is never sent"
    );
    let sent = fake.sent_messages();
    assert_eq!(
        sent.len(),
        2,
        "flow-controlled send is not delivered, hung send is"
    );
    assert_eq!(sent[1].msg_param["content"], "未知");

    let status: Value = client
        .get(format!(
            "{base}/v1.0/robot/oToMessages/readStatus?robotCode={CLIENT_ID}&processQueryKey={key}"
        ))
        .header("x-acs-dingtalk-access-token", &tk)
        .send()
        .expect("read status")
        .json()
        .expect("status JSON");
    assert_eq!(status["sendStatus"], "SUCCESS");

    let code = fake.register_download(b"incoming bytes".to_vec());
    let download = |code: &str| {
        let response = client
            .post(format!("{base}/v1.0/robot/messageFiles/download"))
            .header("x-acs-dingtalk-access-token", &tk)
            .json(&json!({"robotCode": CLIENT_ID, "downloadCode": code}))
            .send()
            .expect("download URL");
        (
            response.status().as_u16(),
            response.json::<Value>().expect("download JSON"),
        )
    };
    let (status, body) = download(&code);
    assert_eq!(status, 200);
    let bytes = client
        .get(body["downloadUrl"].as_str().expect("download URL"))
        .send()
        .expect("download")
        .bytes()
        .expect("bytes");
    assert_eq!(&bytes[..], b"incoming bytes");
    let (status, body) = download("bogus");
    assert_eq!(
        (status, body["code"].as_str()),
        (400, Some("invalidParameter.robotCode.downloadCode"))
    );

    let big = multipart::Form::new().part(
        "media",
        multipart::Part::bytes(vec![0; dingtalk::UPLOAD_LIMIT_BYTES + 1]).file_name("big.bin"),
    );
    let response = http_long()
        .post(format!("{base}/media/upload?access_token={tk}&type=file"))
        .multipart(big)
        .send()
        .expect("oversize upload");
    assert_eq!(response.status().as_u16(), 413);

    fake.expire_tokens();
    let (status, body) = send(OWNER, "sampleText", json!({"content": "x"})).expect("send");
    assert_eq!(
        (status, body["code"].as_str()),
        (400, Some("InvalidAuthentication"))
    );
    let small = multipart::Form::new().part(
        "media",
        multipart::Part::bytes(b"x".to_vec()).file_name("a.txt"),
    );
    let body: Value = client
        .post(format!("{base}/media/upload?access_token={tk}&type=file"))
        .multipart(small)
        .send()
        .expect("upload")
        .json()
        .expect("upload JSON");
    assert_eq!(body["errcode"], 40014);
}

fn http_long() -> Client {
    Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .expect("HTTP client")
}
