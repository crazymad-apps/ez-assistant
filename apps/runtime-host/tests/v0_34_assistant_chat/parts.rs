use super::*;

#[test]
fn rich_content_and_old_png_files_keep_their_meaning_across_restart() {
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
    let a = create(&mut client, "parts");
    let png = include_bytes!("../../../desktop/src-tauri/icons/32x32.png");
    let image = upload_named(&host, &a, "plot.png", png);
    let file = upload_named(&host, &a, "plot.png", png);
    let legacy_file = upload_named(&host, &a, "plot.png", png);
    let legacy = send(
        &mut client,
        &a,
        "legacy",
        "旧报价",
        vec![legacy_file["file_id"].clone()],
        None,
    );
    let request = json!({"assistant_id":a,"idempotency_key":"ordered","reply_to_message_id":legacy["message_id"],
        "parts":[{"type":"text","text":"趋势"},{"type":"image","file_id":image["file_id"]},
                 {"type":"text","text":"原件"},{"type":"file","file_id":file["file_id"]}]});
    let accepted = client.runtime("send_assistant_message", request.clone());
    let expected = json!([{"type":"text","text":"趋势"},{"type":"image","file":image},
                          {"type":"text","text":"原件"},{"type":"file","file":file}]);
    assert_eq!(accepted["parts"], expected);
    let invalid = upload_named(&host, &a, "invalid.png", b"not an image");
    let send_invalid = json!({"assistant_id":a,"idempotency_key":"invalid","parts":[{"type":"image","file_id":invalid["file_id"]}]});
    let response = http().post(format!("{}/commands", host.base_url())).bearer_auth(host.access_token())
        .json(&json!({"request_id":"invalid-image","command":{"scope":"runtime","payload":{"type":"send_assistant_message","payload":send_invalid}}})).send().unwrap();
    assert!(!response.status().is_success());
    assert!(response.text().unwrap().contains("图片无法解码"));
    // 同一上传仍可作为文件发送，拒收图片没有消耗文件身份。
    send(
        &mut client,
        &a,
        "as-file",
        "",
        vec![invalid["file_id"].clone()],
        None,
    );
    let db = read_db(home.path());
    await_bound(&db, &accepted);
    drop(db);
    drop(client);
    kill_between_commits(host, home.path());
    // 在一次性隔离库还原一行升级前的表示，保留其原文件 ID 与绑定。
    let fixture = Connection::open(db_path(home.path())).unwrap();
    assert_eq!(fixture.execute("UPDATE assistant_chat_messages SET parts_json=NULL,body_text='旧报价' WHERE message_id=?1",
        [legacy["message_id"].as_str().unwrap()]).unwrap(), 1);
    drop(fixture);
    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    let history = page(&mut client, &a);
    assert_eq!(history["messages"].as_array().unwrap().len(), 3);
    assert_eq!(
        history["messages"][2]["parts"],
        json!([{"type":"text","text":"旧报价"},{"type":"file","file":legacy_file}])
    );
    assert_eq!(
        client.runtime("send_assistant_message", request)["message_id"],
        accepted["message_id"]
    );
    assert_eq!(history["messages"][1]["parts"], expected);
    assert_eq!(
        history["messages"][1]["reply_to_message_id"],
        legacy["message_id"]
    );
    let downloaded = http()
        .get(format!(
            "{}/assistants/{}/chat/files/{}/download",
            host.base_url(),
            a.as_str().unwrap(),
            legacy_file["file_id"].as_str().unwrap()
        ))
        .bearer_auth(host.access_token())
        .send()
        .unwrap()
        .error_for_status()
        .unwrap()
        .bytes()
        .unwrap();
    assert_eq!(&downloaded[..], png);
    let db = read_db(home.path());
    for (sql, expected) in [
        ("SELECT COUNT(*) FROM assistant_chat_messages", 3),
        (
            "SELECT COUNT(*) FROM assistant_chat_files WHERE message_id IS NOT NULL",
            4,
        ),
        ("SELECT COUNT(*) FROM attachment_blobs", 2),
    ] {
        assert_eq!(
            db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap(),
            expected
        );
    }
}
