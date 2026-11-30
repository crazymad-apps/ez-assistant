use super::*;
use assistant_runtime::{ChatFileSource, ImportSessionFiles};

#[tokio::test]
async fn collaboration_file_import_reuses_session_blob_and_replays_receipt_after_reopen() {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.runtime-test");
    fs::create_dir_all(&base).unwrap();
    let mut home = tempfile::Builder::new()
        .prefix("f02-m0-files-")
        .tempdir_in(base)
        .unwrap();
    if std::env::var_os("EZ_ASSISTANT_KEEP_TEST_FIXTURES").is_some() {
        home.disable_cleanup(true);
    }
    let root = home.path().canonicalize().unwrap();
    let store = LocalRuntimeStore::open(&root, 4).await.unwrap();
    let sessions = root.join(DATA_DIRECTORY).join(SESSIONS_DIRECTORY);
    for name in ["sender", "receiver"] {
        store
            .create_session(new_session(name, &sessions))
            .await
            .unwrap();
    }
    let path = root.join("original.txt");
    fs::write(&path, b"original").unwrap();
    let file = || ChatFileSource::Opened {
        original_name: "original.txt".into(),
        file: fs::File::open(&path).unwrap(),
    };
    let id = |s: &str| AttachmentId::new(s).unwrap();
    let import = |from: &str, to: &str, files| ImportSessionFiles {
        source_session_id: session_id(from),
        session_id: session_id(to),
        files,
        created_at_ms: 2_000,
    };
    let first = store
        .import_session_files(import(
            "sender",
            "receiver",
            vec![(id("first"), file()), (id("again"), file())],
        ))
        .await
        .unwrap();
    assert_eq!(first.len(), 2);
    assert_eq!(first[0], first[1]);
    assert_eq!(first[0].attachment_id, id("first"));
    assert_eq!(
        fs::read(&first[0].agent_readable_path).unwrap(),
        b"original"
    );
    let attachment = || ChatFileSource::SessionAttachment(id("first"));
    fs::write(&path, b"uncommitted batch").unwrap();
    // 错误的来源 Session 读不到 receiver 的附件，整个批次不产生交接记录。
    assert!(
        store
            .import_session_files(import(
                "sender",
                "receiver",
                vec![(id("rollback"), file()), (id("wrong"), attachment())]
            ))
            .await
            .is_err()
    );
    assert!(
        store
            .import_session_files(import(
                "receiver",
                "sender",
                vec![(id("again"), attachment())]
            ))
            .await
            .is_err()
    );
    let forwarded = store
        .import_session_files(import(
            "receiver",
            "sender",
            vec![(id("forwarded"), attachment())],
        ))
        .await
        .unwrap();
    assert_ne!(
        forwarded[0].agent_readable_path,
        first[0].agent_readable_path
    );
    assert_eq!(
        fs::read(&forwarded[0].agent_readable_path).unwrap(),
        b"original"
    );
    store.shutdown().await.unwrap();

    fs::remove_file(&first[0].agent_readable_path).unwrap();
    fs::write(&path, b"changed").unwrap();
    let reopened = LocalRuntimeStore::open(&root, 4).await.unwrap();
    let replay = reopened
        .import_session_files(import(
            "sender",
            "receiver",
            vec![(id("again"), ChatFileSource::ImportReceiptOnly)],
        ))
        .await
        .unwrap();
    assert_eq!(replay[0], first[0]);
    assert_eq!(
        fs::read(&replay[0].agent_readable_path).unwrap(),
        b"original"
    );
    reopened.shutdown().await.unwrap();
    let database = root.join(DATA_DIRECTORY).join(DATABASE_FILE);
    let db =
        Connection::open_with_flags(&database, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    for (table, count) in [
        ("attachment_blobs", 1),
        ("attachments", 2),
        ("assistant_file_imports", 3),
        ("assistant_chat_files", 0),
    ] {
        assert_eq!(
            db.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            count
        );
    }
    eprintln!("file import target={}", database.display());
}
