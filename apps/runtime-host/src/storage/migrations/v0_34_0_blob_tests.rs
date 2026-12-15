//! 旧版附件行、稳定视图、已删除会话留下的正文和崩溃后的无行文件。
use super::*;
use crate::storage::{StorageEngine, attachment_io};
use rusqlite::params;

#[test]
fn old_attachments_survive_collection_and_unlink_failure_retries_at_startup() {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.runtime-test")
        .canonicalize()
        .unwrap();
    let tmp = std::env::temp_dir();
    let mut home = tempfile::Builder::new()
        .prefix("v0340-old-blobs-")
        .tempdir_in(if tmp.starts_with(&base) { tmp } else { base })
        .unwrap();
    if std::env::var_os("EZ_ASSISTANT_KEEP_TEST_FIXTURES").is_some() {
        home.disable_cleanup(true);
    }
    let entries = product_manifest();
    let boundary = entries.iter().position(|e| e.version == "0.34.0").unwrap();
    migrate(home.path(), "0.33.2", &entries[..boundary]).unwrap();
    let data = home.path().join(DATA_DIRECTORY);
    let db = Connection::open(data.join(DATABASE_FILE)).unwrap();
    db.execute(
        "INSERT INTO sessions(session_id,title,role,system_prompt_json,skill_catalog_json,
             lifecycle,body_generation,message_count,created_at_ms,updated_at_ms)
         VALUES('work','prior work','standard','[]','{}','active',1,0,1,2)",
        [],
    )
    .unwrap();
    let mut paths = Vec::new();
    for name in ["kept.txt", "orphan.txt", "without-row.txt", "retry.txt"] {
        let bytes = name.as_bytes();
        let hash = crate::attachment_hash::digest_bytes(name, bytes);
        let relative = attachment_io::blob_relative_path(&hash, name);
        let path = data.join(&relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        if name == "retry.txt" {
            fs::create_dir(&path).unwrap();
        } else {
            fs::write(&path, bytes).unwrap();
        }
        if name != "without-row.txt" {
            db.execute(
                "INSERT INTO attachment_blobs(blob_hash,size_bytes,relative_path,media_type,created_at_ms)
                 VALUES(?1,?2,?3,'text/plain',1)",
                params![hash, bytes.len() as i64, relative.to_str().unwrap()],
            ).unwrap();
        }
        if name == "kept.txt" {
            let view = attachment_io::stable_view_path(
                &data.join("sessions/work/attachments"),
                &assistant_protocol::AttachmentId::new("kept").unwrap(),
                name,
            );
            attachment_io::ensure_stable_view(&view, &hash, name).unwrap();
            db.execute(
                "INSERT INTO attachments(attachment_id,session_id,blob_hash,original_name,agent_readable_path,state,created_at_ms)
                 VALUES('kept','work',?1,?2,?3,'ready',1)",
                params![hash, name, view.to_str().unwrap()],
            ).unwrap();
            assert_eq!(fs::read(&view).unwrap(), bytes);
        }
        paths.push(path);
    }
    let counts = |db: &Connection| {
        db.query_row(
            "SELECT (SELECT COUNT(*) FROM sessions), (SELECT COUNT(*) FROM attachments),
                    (SELECT COUNT(*) FROM attachment_blobs)",
            [],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            },
        )
        .unwrap()
    };
    assert_eq!(counts(&db), (1, 1, 3));
    drop(db);
    let backup = migrate(home.path(), DATABASE_SCHEMA_VERSION, &entries)
        .unwrap()
        .backup
        .unwrap()
        .join(DATABASE_FILE);
    let saved = Connection::open_with_flags(backup, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert_eq!(counts(&saved), (1, 1, 3));
    let mut engine = StorageEngine::open(home.path()).unwrap();
    engine.collect_released_blobs();
    assert_eq!(
        counts(&engine.connection),
        (1, 1, 3),
        "full collection starts after Ready"
    );
    engine.collect_startup_blobs().unwrap();
    assert_eq!(counts(&engine.connection), (1, 1, 1));
    let kept = engine.load_attachments().unwrap();
    assert_eq!(kept.len(), 1);
    assert_eq!(fs::read(&kept[0].agent_readable_path).unwrap(), b"kept.txt");
    assert_eq!(fs::read(&paths[0]).unwrap(), b"kept.txt");
    assert!(!paths[1].exists() && !paths[2].exists());
    assert!(paths[3].is_dir());
    fs::remove_dir(&paths[3]).unwrap();
    fs::write(&paths[3], b"retry.txt").unwrap();
    engine.collect_startup_blobs().unwrap();
    assert!(!paths[3].exists());
    assert_eq!(counts(&engine.connection), (1, 1, 1));
}
