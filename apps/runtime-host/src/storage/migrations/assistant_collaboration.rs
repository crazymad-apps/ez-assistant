//! 同版本的增量迁移在 F01 的账本后追加，已有会话、IM 和附件行沿用原身份。
use rusqlite::Connection;

use super::{Migration, Result, v0_34_0};

pub(super) fn entry() -> Migration {
    Migration {
        key: "assistant_collaboration_v1",
        version: "0.34.0",
        min_compatible_host_version: Some("0.34.0"),
        rebuilds_referenced_tables: false,
        validate_source: v0_34_0::chat_entry().validate,
        apply: |db| {
            db.execute_batch(include_str!("assistant_collaboration.sql"))?;
            Ok(())
        },
        validate,
    }
}

fn validate(db: &Connection) -> Result<()> {
    (v0_34_0::chat_entry().validate)(db)?;
    db.prepare("SELECT chain_id,paused_at_ms,paused_reason FROM assistant_collab_chains LIMIT 0")?;
    db.prepare(
        "SELECT message_id,chain_id,kind,from_assistant_id,to_assistant_id,in_reply_to,
        source_receipt,target_input_id,summary,created_at_ms FROM assistant_collab_messages
        INDEXED BY assistant_collab_messages_chain LIMIT 0",
    )?;
    db.prepare("SELECT to_assistant_id,kind FROM assistant_collab_messages INDEXED BY assistant_collab_messages_to LIMIT 0")?;
    db.prepare("SELECT import_id,attachment_id FROM assistant_file_imports INDEXED BY assistant_file_imports_attachment LIMIT 0")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::*;

    #[test]
    fn collaboration_schema_enforces_receipts_reply_links_and_pause_reason() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "PRAGMA foreign_keys=ON; CREATE TABLE attachments(attachment_id TEXT PRIMARY KEY)",
        )
        .unwrap();
        (super::entry().apply)(&db).unwrap();
        db.execute_batch("INSERT INTO assistant_collab_chains(chain_id) VALUES('chain');
            INSERT INTO assistant_collab_messages VALUES('request','chain','request','a','b',NULL,'first','input1','hello',1);
            INSERT INTO assistant_collab_messages VALUES('reply','chain','reply','b','a','request','second','input2','hello',2);").unwrap();
        for sql in [
            "UPDATE assistant_collab_chains SET paused_at_ms=1",
            "UPDATE assistant_collab_chains SET paused_at_ms=1, paused_reason='other'",
            "UPDATE assistant_collab_messages SET in_reply_to=NULL WHERE message_id='reply'",
            "UPDATE assistant_collab_messages SET in_reply_to='missing' WHERE message_id='reply'",
            "UPDATE assistant_collab_messages SET source_receipt='first' WHERE message_id='reply'",
            "UPDATE assistant_collab_messages SET to_assistant_id=from_assistant_id",
        ] {
            assert_eq!(
                db.execute(sql, []).unwrap_err().sqlite_error_code(),
                Some(rusqlite::ErrorCode::ConstraintViolation)
            );
        }
    }

    #[test]
    fn collaboration_upgrade_preserves_f01_and_verified_backup() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.runtime-test");
        fs::create_dir_all(&base).unwrap();
        let mut home = tempfile::Builder::new()
            .prefix("f02-m0-upgrade-")
            .tempdir_in(base)
            .unwrap();
        if std::env::var_os("EZ_ASSISTANT_KEEP_TEST_FIXTURES").is_some() {
            home.disable_cleanup(true);
        }
        let manifest = product_manifest();
        let boundary = manifest
            .iter()
            .position(|entry| entry.key == "assistant_collaboration_v1")
            .unwrap();
        let f02 = &manifest[..=boundary];
        let f01 = &manifest[..boundary];
        migrate(home.path(), "0.34.0", f01).unwrap();
        let path = home.path().join(DATA_DIRECTORY).join(DATABASE_FILE);
        let source = Connection::open(&path).unwrap();
        source.execute_batch("INSERT INTO assistants(assistant_id,name,specialist_agents_json,capabilities_json,created_at_ms,updated_at_ms)
            VALUES('assistant','fixture','[]','{}',1,1);
            INSERT INTO sessions(session_id,title,role,system_prompt_json,skill_catalog_json,lifecycle,body_generation,message_count,created_at_ms,updated_at_ms,assistant_id)
            VALUES('controller','fixture','controller','[]','{}','active',1,0,1,1,'assistant');
            INSERT INTO assistant_chat_messages(message_id,assistant_id,sender,body_text,client_idempotency_key,created_at_ms)
            VALUES('original','assistant','owner','fixture','once',1);").unwrap();
        let before = backup::evidence(&source).unwrap();
        drop(source);
        let report = migrate(home.path(), "0.34.0", f02).unwrap();
        assert_eq!(report.applied, ["0.34.0"]);
        let saved = report.backup.unwrap().join(DATABASE_FILE);
        let backup = Connection::open_with_flags(&saved, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        assert_eq!(backup::evidence(&backup).unwrap(), before);
        let db = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let ledger_count = |conn: &Connection| {
            conn.query_row("SELECT COUNT(*) FROM schema_migrations", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap()
        };
        assert_eq!(ledger_count(&db), ledger_count(&backup) + 1);
        assert_eq!(db.query_row("SELECT COUNT(*) FROM schema_migrations WHERE version='0.34.0' AND migration_key='assistant_collaboration_v1'", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
        let after = backup::evidence(&db).unwrap();
        for (table, evidence) in &before.tables {
            if table != "schema_migrations" {
                assert_eq!(after.tables.get(table), Some(evidence), "{table}");
            }
        }
        for table in [
            "assistant_collab_chains",
            "assistant_collab_messages",
            "assistant_file_imports",
        ] {
            assert_eq!(
                db.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| row
                    .get::<_, i64>(0))
                    .unwrap(),
                0
            );
        }
        assert!(
            migrate(home.path(), "0.34.0", f02)
                .unwrap()
                .applied
                .is_empty()
        );
        eprintln!("target={} backup={}", path.display(), saved.display());
    }
}
