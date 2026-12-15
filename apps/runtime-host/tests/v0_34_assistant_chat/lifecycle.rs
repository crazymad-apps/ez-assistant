//! 正式 HTTP 路径与真实用户域存储。仅在 Host 已停止的隔离夹具制造续删状态。
use super::*;

fn avatar_url(h: &HostProcess, id: &Value) -> String {
    format!(
        "{}/assistants/{}/avatar",
        h.base_url(),
        id.as_str().unwrap()
    )
}
fn post_file(
    h: &HostProcess,
    url: String,
    name: &str,
    bytes: Vec<u8>,
) -> reqwest::blocking::Response {
    http()
        .post(url)
        .bearer_auth(h.access_token())
        .multipart(Form::new().part("file", Part::bytes(bytes).file_name(name.to_owned())))
        .send()
        .unwrap()
}
fn get(h: &HostProcess, url: String) -> reqwest::blocking::Response {
    http()
        .get(url)
        .bearer_auth(h.access_token())
        .send()
        .unwrap()
}
fn command_response(h: &HostProcess, kind: &str, payload: Value) -> reqwest::blocking::Response {
    http()
        .post(format!("{}/commands", h.base_url()))
        .bearer_auth(h.access_token())
        .json(&json!({
            "request_id":"deletion-test",
            "command": {"scope":"runtime", "payload":{"type":kind, "payload":payload}}
        }))
        .send()
        .unwrap()
}
fn count(db: &Connection, table: &str) -> i64 {
    db.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}
fn file_path(home: &Path, db: &Connection, hash: &str) -> PathBuf {
    let relative: String = db
        .query_row(
            "SELECT relative_path FROM attachment_blobs WHERE blob_hash=?1",
            [hash],
            |r| r.get(0),
        )
        .unwrap();
    db_path(home).parent().unwrap().join(relative)
}
const PNG: &[u8] = b"\x89PNG\r\n\x1a\nfixture1";
const WEBP: &[u8] = b"RIFF\x20\x00\x00\x00WEBPVP8 fixture";
#[test]
fn confirmed_delete_cancels_busy_controller_and_keeps_shared_files() {
    let (reached, started) = mpsc::channel();
    let (registered, background) = mpsc::channel();
    let home = home();
    let path = home.path().to_owned();
    let provider = FakeProvider::with_router(Router::new().route(
        "/v1/chat/completions",
        post(move |Json(request): Json<Value>| {
            let reached = reached.clone();
            let registered = registered.clone();
            let path = path.clone();
            async move {
                let last = request["messages"].as_array().unwrap().last().unwrap();
                let response = if last["role"] == "user"
                    && last["content"].to_string().contains("setup-owned-work")
                {
                    support::named_tool_response(
                        "setup",
                        "make-owned",
                        "create_work_session",
                        json!({"title":"owned standard session"}),
                    )
                } else if last["tool_call_id"] == "make-owned" && cfg!(unix) {
                    let work: String = read_db(&path)
                        .query_row(
                            "SELECT session_id FROM sessions WHERE title='owned standard session'",
                            [],
                            |r| r.get(0),
                        )
                        .unwrap();
                    support::named_tool_response(
                        "seed",
                        "start-work",
                        "send_to_work_session",
                        json!({"session_id":work,"message":"background-work"}),
                    )
                } else if last["tool_call_id"] == "start-work"
                    || last["tool_call_id"] == "make-owned"
                    || (last["role"] == "user"
                        && last["content"].to_string().contains("Work session "))
                {
                    work::silent_response()
                } else if last["role"] == "user"
                    && last["content"].to_string().contains("background-work")
                {
                    support::named_tool_response(
                        "lifecycle-shell",
                        "shell-call",
                        "shell",
                        json!({"command": "sleep 45", "process_mode": "background", "wait_ms": 0}),
                    )
                } else if last["tool_call_id"] == "shell-call" {
                    assert!(
                        last["content"].to_string().contains("background_id"),
                        "{}",
                        last["content"]
                    );
                    registered.send(()).unwrap();
                    work::finish_goal_response()
                } else if work::goal_finished(&request) {
                    support::chat_text_response("work-end", "registered")
                } else {
                    let _ = reached.send(());
                    tokio::time::sleep(Duration::from_secs(20)).await;
                    support::chat_text_response("held-child", "done")
                };
                ([("content-type", "text/event-stream")], response)
            }
        }),
    ));
    support::write_config(home.path(), provider.endpoint(), "offline");
    let h = HostProcess::start(home.path());
    let mut c = h.connect();
    let a = create(&mut c, "busy");
    let b = create(&mut c, "survivor");
    let db = read_db(home.path());
    let main = controller(&db, &a);
    // 通过正式主控工具创建和派工，确保删除范围包含真实的隐藏工作会话。
    let setup = c.submit_started_input(json!({"session_id":main,"variant":"build","idempotency_key":"test-setup","message":"setup-owned-work"}));
    c.wait_for_status(
        "create owned work",
        &main,
        setup["run"]["run_id"].as_str().unwrap(),
        &["completed"],
    );
    if cfg!(unix) {
        background.recv_timeout(Duration::from_secs(10)).unwrap();
    }
    let initial_sessions = count(&db, "sessions");
    let a_url = avatar_url(&h, &a);
    let b_url = avatar_url(&h, &b);
    for (bytes, name) in [
        (b"plain".to_vec(), "fake.png"),
        (vec![0; 1024 * 1024 + 1], "large.png"),
    ] {
        let result = post_file(&h, a_url.clone(), name, bytes);
        assert_eq!(result.status(), 400);
        assert_eq!(
            result.json::<Value>().unwrap()["error"]["code"],
            "assistant_avatar_invalid"
        );
    }
    assert_eq!(get(&h, a_url.clone()).status(), 404);
    // 签名决定 MIME，恰好 1 MiB 的上传合法。
    let mut jpeg = vec![0; 1024 * 1024];
    jpeg[..4].copy_from_slice(&[0xff, 0xd8, 0xff, 0xe0]);
    post_file(&h, a_url.clone(), "image.bin", jpeg.clone())
        .error_for_status()
        .unwrap();
    let response = get(&h, a_url.clone()).error_for_status().unwrap();
    assert_eq!(response.headers()["content-type"], "image/jpeg");
    assert_eq!(response.bytes().unwrap().as_ref(), jpeg);

    let a_info = post_file(&h, a_url.clone(), "avatar.png", PNG.to_vec())
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .unwrap();
    let original = file_path(home.path(), &db, a_info["avatar_hash"].as_str().unwrap());
    assert_eq!(
        a_info["avatar_hash"],
        post_file(&h, b_url.clone(), "avatar.png", PNG.to_vec())
            .json::<Value>()
            .unwrap()["avatar_hash"]
    );
    let response = get(&h, b_url.clone()).error_for_status().unwrap();
    assert_eq!(response.headers()["content-type"], "image/png");
    let etag = response.headers()["etag"].to_str().unwrap().to_owned();
    assert_eq!(response.bytes().unwrap().as_ref(), PNG);
    assert_eq!(
        http()
            .get(&b_url)
            .bearer_auth(h.access_token())
            .header("If-None-Match", format!("W/{etag}"))
            .send()
            .unwrap()
            .status(),
        304
    );
    post_file(&h, a_url.clone(), "avatar.webp", WEBP.to_vec())
        .error_for_status()
        .unwrap();
    assert_eq!(
        get(&h, a_url.clone()).headers()["content-type"],
        "image/webp"
    );
    assert!(original.is_file());
    let exclusive = upload(&h, &a, b"owned only");
    let shared = upload(&h, &a, b"shared");
    let kept = upload(&h, &b, b"shared");
    let msg = send(
        &mut c,
        &a,
        "started",
        "hold model",
        vec![exclusive["file_id"].clone(), shared["file_id"].clone()],
        None,
    );
    await_bound(&db, &msg);
    started.recv_timeout(Duration::from_secs(10)).unwrap();
    let queued = c.runtime(
        "submit_input",
        json!({
            "session_id":main, "message":"pending", "variant":"build", "idempotency_key":"unclaimed"
        }),
    );
    assert!(queued["run"].is_null());
    let confirmation = c.runtime("prepare_delete_assistant", json!({"assistant_id":a}));
    assert_eq!(
        confirmation["impact"],
        json!({
            "message_count": 1,
            "file_count": 2,
            "has_active_work": true,
            "schedule_count": 0,
            "reporting_schedule_count": 0,
            "channels": [],
            "contact_count": 0,
            "confirmation_count": 0
        })
    );
    assert_eq!(
        command_response(
            &h,
            "delete_assistant",
            json!({"assistant_id":b,"confirmation_token":confirmation["confirmation_token"]})
        )
        .status(),
        400
    );
    assert_eq!(count(&db, "assistants"), 2);
    let confirmation = c.runtime("prepare_delete_assistant", json!({"assistant_id":a}));
    let request = json!({"assistant_id":a,"confirmation_token":confirmation["confirmation_token"]});
    c.runtime("delete_assistant", request.clone());
    assert_eq!(
        command_response(&h, "delete_assistant", request).status(),
        400
    );
    assert_eq!(get(&h, a_url).status(), 404);
    assert_eq!(
        command_response(
            &h,
            "send_assistant_message",
            json!({"assistant_id":a,"idempotency_key":"late","parts":[{"type":"text","text":"late"}]})
        )
        .status(),
        404
    );
    assert_eq!(count(&db, "sessions"), initial_sessions - 2);
    assert_eq!(count(&db, "assistants"), 1);
    assert_eq!(count(&db, "assistant_chat_messages"), 0);
    assert_eq!(count(&db, "assistant_chat_files"), 1);
    assert_eq!(count(&db, "attachments"), 0);
    assert_eq!(count(&db, "attachment_blobs"), 2);
    assert!(
        !db_path(home.path())
            .parent()
            .unwrap()
            .join("sessions")
            .join(main)
            .exists()
    );
    assert_eq!(
        get(
            &h,
            format!(
                "{}/assistants/{}/chat/files/{}/download",
                h.base_url(),
                b.as_str().unwrap(),
                kept["file_id"].as_str().unwrap()
            )
        )
        .bytes()
        .unwrap()
        .as_ref(),
        b"shared"
    );
    let clear = c.runtime(
        "update_assistant",
        json!({"assistant_id":b,"clear_avatar":true}),
    );
    assert!(clear["avatar_hash"].is_null());
    assert_eq!(get(&h, b_url).status(), 404);
    assert!(!original.exists());
    assert_eq!(count(&db, "attachment_blobs"), 1);
    assert_eq!(
        c.runtime("list_assistants", json!({}))["assistants"][0]["assistant_id"],
        b
    );
}
#[test]
fn restart_resumes_partial_deletions_and_preserves_shared_workspace() {
    let home = home();
    let provider = FakeProvider::start();
    support::write_config(home.path(), provider.endpoint(), "offline");
    let h = HostProcess::start(home.path());
    let mut c = h.connect();
    let a = create(&mut c, "marked");
    let b = create(&mut c, "kept");
    let partial = create(&mut c, "partly-deleted");
    let workspace = c.runtime(
        "register_workspace",
        json!({"label":"shared","primary_directory":null,"additional_directories":[]}),
    )["workspace"]
        .clone();
    let workspace_id = &workspace["workspace_id"];
    let marker = Path::new(workspace["agent_directory"].as_str().unwrap()).join("project.txt");
    std::fs::write(&marker, b"shared workspace").unwrap();
    let create_work = |c: &mut Client| {
        c.runtime(
            "create_session",
            json!({"workspace_id":workspace_id,"title":"owned work"}),
        )["session"]["session_id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let work_a = create_work(&mut c);
    let work_b = create_work(&mut c);
    let db = read_db(home.path());
    let main = controller(&db, &partial);
    let initial = count(&db, "sessions");
    drop(db);
    drop(c);
    h.kill();
    // 已停止 Host 的新库。一个 owner 停在标记之后，另一个停在主控已删之后。
    let db = Connection::open(db_path(home.path())).unwrap();
    db.execute_batch("PRAGMA foreign_keys=ON; BEGIN IMMEDIATE")
        .unwrap();
    for (session, id) in [(&work_a, &a), (&work_b, &b)] {
        assert_eq!(
            db.execute(
                "UPDATE sessions SET assistant_id=?1 WHERE session_id=?2 AND assistant_id IS NULL",
                params![id.as_str().unwrap(), session]
            )
            .unwrap(),
            1
        );
    }
    for id in [&a, &partial] {
        assert_eq!(
            db.execute(
                "UPDATE assistants SET deleting_at_ms=1 WHERE assistant_id=?1",
                [id.as_str().unwrap()]
            )
            .unwrap(),
            1
        );
    }
    assert_eq!(
        db.execute("DELETE FROM sessions WHERE session_id=?1", [&main])
            .unwrap(),
        1
    );
    db.execute_batch("COMMIT").unwrap();
    drop(db);
    let sessions = db_path(home.path()).parent().unwrap().join("sessions");
    std::fs::remove_dir_all(sessions.join(main)).unwrap();
    let h = HostProcess::start(home.path());
    let mut c = h.connect();
    let list = c.runtime("list_assistants", json!({}));
    assert_eq!(list["assistants"].as_array().unwrap().len(), 1);
    assert_eq!(list["assistants"][0]["assistant_id"], b);
    let db = read_db(home.path());
    assert_eq!(count(&db, "sessions"), initial - 3);
    assert_eq!(count(&db, "assistants"), 1);
    assert!(!sessions.join(work_a).exists());
    assert!(sessions.join(work_b).is_dir());
    assert_eq!(std::fs::read(marker).unwrap(), b"shared workspace");
}

#[test]
fn concurrent_reuse_and_collection_keep_downloadable_bytes_until_last_reference_expires() {
    let home = home();
    let provider = FakeProvider::start();
    support::write_config(home.path(), provider.endpoint(), "offline");
    let h = HostProcess::start(home.path());
    let mut c = h.connect();
    let a = create(&mut c, "concurrent");
    let db = read_db(home.path());
    let avatar = post_file(&h, avatar_url(&h, &a), "shared.png", PNG.to_vec())
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .unwrap();
    let body_path = file_path(home.path(), &db, avatar["avatar_hash"].as_str().unwrap());
    let s =
        c.runtime("create_session", json!({"title":"attachment owner"}))["session"]["session_id"]
            .as_str()
            .unwrap()
            .to_owned();
    let attachment_url = format!("{}/sessions/{s}/attachments", h.base_url());
    post_file(&h, attachment_url, "shared.png", PNG.to_vec())
        .error_for_status()
        .unwrap();
    let prepare = c.runtime("prepare_delete_session", json!({"session_id":s}));
    let chat_url = format!(
        "{}/assistants/{}/chat/files",
        h.base_url(),
        a.as_str().unwrap()
    );
    let barrier = std::sync::Barrier::new(3);
    let uploaded = std::thread::scope(|threads| {
        let upload = threads.spawn(|| {
            barrier.wait();
            post_file(&h, chat_url, "shared.png", PNG.to_vec())
                .error_for_status()
                .unwrap()
                .json::<Value>()
                .unwrap()
        });
        let delete = threads.spawn(|| {
            barrier.wait();
            command_response(
                &h,
                "delete_session",
                json!({"session_id":s,"confirmation_token":prepare["confirmation_token"]}),
            )
            .error_for_status()
            .unwrap();
        });
        barrier.wait();
        c.runtime(
            "update_assistant",
            json!({"assistant_id":a,"clear_avatar":true}),
        );
        delete.join().unwrap();
        upload.join().unwrap()
    });
    assert_eq!(count(&db, "attachment_blobs"), 1);
    assert_eq!(count(&db, "attachments"), 0);
    assert_eq!(count(&db, "assistant_chat_files"), 1);
    let download = format!(
        "{}/assistants/{}/chat/files/{}/download",
        h.base_url(),
        a.as_str().unwrap(),
        uploaded["file_id"].as_str().unwrap()
    );
    assert_eq!(get(&h, download.clone()).bytes().unwrap().as_ref(), PNG);
    assert_eq!(std::fs::read(&body_path).unwrap(), PNG);
    drop(db);
    drop(c);
    h.kill();
    let h = HostProcess::start(home.path());
    let mut c = h.connect();
    c.runtime("list_assistants", json!({}));
    let db = read_db(home.path());
    assert_eq!(count(&db, "assistant_chat_files"), 0);
    assert_eq!(count(&db, "attachment_blobs"), 0);
    assert!(!body_path.exists());
}

#[test]
fn delete_after_crash_does_not_wait_for_a_previous_process_child() {
    let (reached, child) = mpsc::channel();
    let provider=FakeProvider::with_router(Router::new().route("/v1/chat/completions",post(move |Json(request): Json<Value>| {
        let reached=reached.clone();
        async move {
            let has=|name:&str| request["tools"].as_array().is_some_and(|tools| tools.iter().any(|tool| tool["function"]["name"]==name));
            let last=request["messages"].as_array().unwrap().last().unwrap();
            // 助理主控不再委派子任务；子任务由工作会话委派。
            let body=if has("create_work_session") {
                match last["tool_call_id"].as_str() {
                    None => support::named_tool_response("setup","make-work","create_work_session",json!({"title":"cold work"})),
                    Some("make-work") => {
                        let work=last["content"].as_str().unwrap().trim_matches('"').to_owned();
                        support::named_tool_response("dispatch","send-work","send_to_work_session",json!({"session_id":work,"message":"delegate work"}))
                    }
                    _ => work::silent_response(),
                }
            } else if has("report_to_controller") {
                support::named_tool_response("before-crash","child-call","delegate_task",json!({
                    "title":"child", "task":"Wait for a response", "expected_output":"done", "context":null
                }))
            } else {
                let _=reached.send(());
                tokio::time::sleep(Duration::from_secs(20)).await;
                support::chat_text_response("interrupted","done")
            };
            ([("content-type","text/event-stream")],body)
        }
    })));
    let home = home();
    support::write_config(home.path(), provider.endpoint(), "offline");
    let h = HostProcess::start(home.path());
    let mut c = h.connect();
    let a = create(&mut c, "cold");
    send(&mut c, &a, "start-child", "delegate work", vec![], None);
    child.recv_timeout(Duration::from_secs(10)).unwrap();
    drop(c);
    h.kill();
    let db = read_db(home.path());
    assert_eq!(count(&db, "child_tasks WHERE status='running'"), 1);
    let h = HostProcess::start(home.path());
    let mut c = h.connect();
    let confirmation = c.runtime("prepare_delete_assistant", json!({"assistant_id":a}));
    c.runtime(
        "delete_assistant",
        json!({"assistant_id":a,"confirmation_token":confirmation["confirmation_token"]}),
    );
    assert_eq!(count(&db, "assistants"), 0);
    assert_eq!(count(&db, "child_tasks"), 0);
}

#[test]
fn im_file_preview_reads_word_text_and_keeps_the_assistant_boundary() {
    use std::io::{Cursor, Write as _};
    let home = home();
    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    let owner = create(&mut client, "owner");
    let other = create(&mut client, "other");
    let xml = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>核对 &amp; 交付</w:t></w:r></w:p><w:p><w:r><w:t>第二段</w:t></w:r></w:p></w:body></w:document>"#;
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file(
        "word/document.xml",
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    zip.write_all(xml.as_bytes()).unwrap();
    let document = zip.finish().unwrap().into_inner();
    let uploaded: Value = post_file(
        &host,
        format!(
            "{}/assistants/{}/chat/files",
            host.base_url(),
            owner.as_str().unwrap()
        ),
        "报告.docx",
        document.clone(),
    )
    .error_for_status()
    .unwrap()
    .json()
    .unwrap();
    let url = |id: &Value, action: &str| {
        format!(
            "{}/assistants/{}/chat/files/{}/{action}",
            host.base_url(),
            id.as_str().unwrap(),
            uploaded["file_id"].as_str().unwrap()
        )
    };
    let preview = get(&host, url(&owner, "preview"))
        .error_for_status()
        .unwrap();
    assert_eq!(preview.text().unwrap(), "核对 & 交付\n第二段\n");
    assert_eq!(
        get(&host, url(&owner, "download"))
            .bytes()
            .unwrap()
            .as_ref(),
        document
    );
    assert!(
        get(&host, url(&other, "preview"))
            .status()
            .is_client_error()
    );
    assert!(
        get(&host, url(&other, "download"))
            .status()
            .is_client_error()
    );
}

#[test]
fn unreadable_assistant_settings_are_isolated_from_startup_and_healthy_history() {
    let home = home();
    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    let healthy = create(&mut client, "healthy");
    let invalid = create(&mut client, "invalid-settings");
    let older = send(
        &mut client,
        &healthy,
        "old-receipt",
        "older message",
        vec![],
        None,
    );
    let message = send(
        &mut client,
        &healthy,
        "known-receipt",
        "keep my history",
        vec![],
        None,
    );
    client.runtime("shutdown_runtime", json!({}));
    host.wait();

    let db = Connection::open_with_flags(db_path(home.path()), OpenFlags::SQLITE_OPEN_READ_WRITE)
        .unwrap();
    assert_eq!(db.execute("UPDATE assistants SET specialist_agents_json='[{}]' WHERE assistant_id=?1 AND specialist_agents_json='[]'", [invalid.as_str().unwrap()]).unwrap(), 1);
    assert_eq!(db.execute("UPDATE assistant_chat_messages SET client_idempotency_key='' WHERE assistant_id=?1 AND client_idempotency_key='old-receipt'", [healthy.as_str().unwrap()]).unwrap(), 1);
    drop(db);
    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    let list = client.runtime("list_assistants", json!({}));
    let items = list["assistants"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["assistant_id"], healthy);
    let history = page(&mut client, &healthy);
    assert_eq!(history["messages"][0]["message_id"], message["message_id"]);
    assert_eq!(
        history["messages"][0]["client_idempotency_key"],
        "known-receipt"
    );
    assert_eq!(history["messages"][1]["message_id"], older["message_id"]);
    assert!(
        history["messages"][1]
            .get("client_idempotency_key")
            .is_none()
    );
    assert!(client.runtime("list_sessions", json!({}))["sessions"].is_array());
    let db = read_db(home.path());
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM assistants", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        2
    );
    assert_eq!(
        db.query_row(
            "SELECT specialist_agents_json FROM assistants WHERE assistant_id=?1",
            [invalid.as_str().unwrap()],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "[{}]"
    );
    client.runtime("shutdown_runtime", json!({}));
    let output = host.wait();
    let log = String::from_utf8_lossy(&output.stderr);
    assert!(
        log.lines()
            .any(|line| line.contains("event=assistant_record_unreadable")
                && line.contains(invalid.as_str().unwrap())
                && line.contains("invalid assistant specialist selection"))
    );
}

#[test]
fn profile_changes_keep_a_previously_selected_unavailable_specialist() {
    let home = home();
    let host = HostProcess::start(home.path());
    let mut client = host.connect();
    let personal = client.runtime("save_personal_agent", json!({"expected_revision":null,"config":{"name":"fixture","description":"fixture","prompt":"fixture","skills":[],"mcp":[]}}));
    let assistant = create(&mut client, "rename");
    let agents = json!([{"name":"fixture","source":{"type":"personal"}}]);
    client.runtime(
        "update_assistant",
        json!({"assistant_id":assistant,"specialist_agents":agents}),
    );
    client.runtime(
        "delete_personal_agent",
        json!({"name":"fixture","expected_revision":personal["revision"]}),
    );
    let saved = client.runtime(
        "update_assistant",
        json!({"assistant_id":assistant,"name":"renamed","specialist_agents":agents}),
    );
    assert_eq!(saved["name"], "renamed");
    assert_eq!(saved["specialist_agents"], agents);
}
