//! F03 助理右侧栏：私聊文件与图片列表、查找聊天内容。只读新建夹具中的私聊。
use super::*;

#[test]
fn side_panel_lists_files_by_message_and_searches_text_and_file_names() {
    let home = home();
    let provider = FakeProvider::with_router(Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            (
                [("content-type", "text/event-stream")],
                work::silent_response(),
            )
        }),
    ));
    support::write_config(home.path(), provider.endpoint(), "offline");
    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    let a = create(&mut client, "browse");
    let other = create(&mut client, "other");
    let png = include_bytes!("../../../desktop/src-tauri/icons/32x32.png");

    let quote = upload_named(&host, &a, "报价表.xlsx", b"quote");
    let first = send(
        &mut client,
        &a,
        "first",
        "这是报价，运费另算",
        vec![quote["file_id"].clone()],
        None,
    );
    let image = upload_named(&host, &a, "trend.png", png);
    let notes = upload_named(&host, &a, "notes.md", b"notes");
    let second = client.runtime(
        "send_assistant_message",
        json!({"assistant_id":a,"idempotency_key":"second","parts":[
            {"type":"text","text":"Shipping 50%_OFF 的说明"},
            {"type":"image","file_id":image["file_id"]},
            {"type":"file","file_id":notes["file_id"]}]}),
    );
    let foreign = upload_named(&host, &other, "报价表.xlsx", b"quote");
    send(
        &mut client,
        &other,
        "foreign",
        "运费也在这里",
        vec![foreign["file_id"].clone()],
        None,
    );

    // 文件按消息倒序、消息内按位置排列；分页游标不会截断同一条消息的后续文件。
    let page = client.runtime(
        "list_assistant_chat_files",
        json!({"assistant_id":a,"limit":1}),
    );
    assert_eq!(page["files"].as_array().unwrap().len(), 1);
    assert_eq!(page["files"][0]["file"]["file_id"], image["file_id"]);
    assert_eq!(page["files"][0]["message_id"], second["message_id"]);
    let cursor = page["next_cursor"].clone();
    let rest = client.runtime(
        "list_assistant_chat_files",
        json!({"assistant_id":a,"before":cursor,"limit":10}),
    );
    let names: Vec<_> = rest["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["file"]["original_name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(names, ["notes.md", "报价表.xlsx"]);
    assert_eq!(rest["files"][1]["message_id"], first["message_id"]);
    assert!(rest["next_cursor"].is_null());
    let images = client.runtime(
        "list_assistant_chat_files",
        json!({"assistant_id":a,"images_only":true}),
    );
    assert_eq!(images["files"].as_array().unwrap().len(), 1);
    assert_eq!(images["files"][0]["file"]["file_id"], image["file_id"]);

    // 搜索文字片段（不区分 ASCII 大小写）、通配符按字面匹配、文件名命中，且不跨助理。
    let search = |client: &mut Client, query: &str| {
        client.runtime(
            "search_assistant_chat",
            json!({"assistant_id":a,"query":query}),
        )["hits"]
            .as_array()
            .unwrap()
            .clone()
    };
    let freight = search(&mut client, "运费");
    assert_eq!(freight.len(), 1);
    assert_eq!(freight[0]["message_id"], first["message_id"]);
    assert_eq!(freight[0]["excerpt"], "这是报价，运费另算");
    let shipping = search(&mut client, "shipping 50%_off");
    assert_eq!(shipping.len(), 1);
    assert_eq!(shipping[0]["message_id"], second["message_id"]);
    assert!(search(&mut client, "50%x").is_empty());
    let by_name = search(&mut client, "报价表");
    assert_eq!(by_name.len(), 1);
    // 命中附件带完整文件信息，客户端据此显示缩略图或文件卡片。
    assert_eq!(by_name[0]["file"]["file_id"], quote["file_id"]);
    assert_eq!(by_name[0]["file"]["original_name"], "报价表.xlsx");
    assert_eq!(by_name[0]["file"]["size_bytes"], 5);
    assert!(by_name[0]["excerpt"].is_null());
    let by_image = search(&mut client, "TREND");
    assert_eq!(by_image.len(), 1);
    assert_eq!(by_image[0]["file"]["file_id"], image["file_id"]);
    assert_eq!(by_image[0]["file"]["media_type"], "image/png");
    assert!(by_image[0]["excerpt"].is_null());
    assert_eq!(
        command_status(&host, json!({"assistant_id":a,"query":"   "})),
        400
    );
}

fn command_status(host: &HostProcess, payload: Value) -> u16 {
    http()
        .post(format!("{}/commands", host.base_url()))
        .bearer_auth(host.access_token())
        .json(&json!({
            "request_id":"browse-test",
            "command": {"scope":"runtime","payload":{"type":"search_assistant_chat","payload":payload}}
        }))
        .send()
        .unwrap()
        .status()
        .as_u16()
}
