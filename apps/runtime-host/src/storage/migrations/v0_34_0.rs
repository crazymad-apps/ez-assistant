//! 助理与私聊拥有独立身份；旧会话的归属保持 NULL，沿用旧主控路由。

use rusqlite::Connection;

use super::{Migration, Result, v0_33_2};

pub(super) fn entry() -> Migration {
    Migration {
        key: "release",
        version: "0.34.0",
        min_compatible_host_version: Some("0.34.0"),
        rebuilds_referenced_tables: false,
        validate_source: v0_33_2::schedule_delivery_entry().validate,
        apply,
        validate,
    }
}

fn apply(connection: &Connection) -> Result<()> {
    connection.execute_batch(include_str!("v0_34_0.sql"))?;
    Ok(())
}

fn validate(connection: &Connection) -> Result<()> {
    (v0_33_2::schedule_delivery_entry().validate)(connection)?;
    connection.prepare(
        "SELECT assistant_id, name, model_selection_json, specialist_agents_json, capabilities_json,
        avatar_blob_hash, create_idempotency_key, created_at_ms, updated_at_ms, deleting_at_ms
        FROM assistants LIMIT 0",
    )?;
    connection.prepare(
        "SELECT assistant_id FROM sessions INDEXED BY sessions_assistant_controller
        WHERE assistant_id IS NOT NULL AND role='controller' LIMIT 0",
    )?;
    connection.prepare(
        "SELECT sequence, message_id, assistant_id, sender, body_text, reply_to_message_id,
        client_idempotency_key, controller_input_id, source_tool_call_id, created_at_ms
        FROM assistant_chat_messages INDEXED BY assistant_chat_messages_page LIMIT 0",
    )?;
    connection.prepare(
        "SELECT file_id, assistant_id, message_id, position, original_name,
        blob_hash, created_at_ms FROM assistant_chat_files LIMIT 0",
    )?;
    Ok(())
}

/// M0 已有独立账本。处理失败需要与仅等待压缩的来信区分，并随 IM 长期保留。
pub(super) fn chat_entry() -> Migration {
    Migration {
        key: "assistant_chat_delivery_v1",
        version: "0.34.0",
        min_compatible_host_version: Some("0.34.0"),
        rebuilds_referenced_tables: false,
        validate_source: validate,
        apply: |db| {
            db.execute_batch("ALTER TABLE assistant_chat_messages ADD COLUMN owner_failed INTEGER NOT NULL DEFAULT 0 CHECK(owner_failed IN (0,1) AND (owner_failed=0 OR sender='owner'));
            CREATE INDEX assistant_chat_pending ON assistant_chat_messages(assistant_id,sequence) WHERE sender='owner' AND controller_input_id IS NULL;")?;
            Ok(())
        },
        validate: |db| {
            validate(db)?;
            db.prepare("SELECT owner_failed FROM assistant_chat_messages INDEXED BY assistant_chat_pending WHERE sender='owner' AND controller_input_id IS NULL LIMIT 0")?;
            Ok(())
        },
    }
}

/// 既有消息保留 NULL，以原正文和有序文件身份读取。
pub(super) fn chat_parts_entry() -> Migration {
    Migration {
        key: "assistant_chat_parts_v1",
        version: "0.34.0",
        min_compatible_host_version: Some("0.34.0"),
        rebuilds_referenced_tables: false,
        validate_source: super::assistant_collaboration::entry().validate,
        apply: |db| {
            db.execute_batch("ALTER TABLE assistant_chat_messages ADD COLUMN parts_json TEXT")?;
            Ok(())
        },
        validate: |db| {
            (super::assistant_collaboration::entry().validate)(db)?;
            db.prepare("SELECT parts_json FROM assistant_chat_messages LIMIT 0")?;
            Ok(())
        },
    }
}

/// F03：计划归属、汇报目标与助理免打扰，并清理升级前的全部旧计划。
///
/// - 旧计划的 `report_to_controller` 统一改写为 `report_target: none`，包括执行快照，
///   使续删过程按新结构读取；随后全部写上删除标记，由 Runtime 启动后的计划维护续删执行记录、
///   归档文件和临时会话。文件删除不能放在迁移事务内，所以这里只写标记。
/// - 条目只执行一次，作用于执行那一刻库中已有的全部计划（含 F01、F02 开发库中的测试计划）。
/// - 旧主控会话不在此删除，由 Runtime 启动步骤负责（需要删除会话目录）。
pub(super) fn assistant_schedules_entry() -> Migration {
    Migration {
        key: "assistant_schedules_v1",
        version: "0.34.0",
        min_compatible_host_version: Some("0.34.0"),
        rebuilds_referenced_tables: false,
        validate_source: chat_parts_entry().validate,
        apply: |db| {
            db.execute_batch(
                "ALTER TABLE schedules ADD COLUMN owner_assistant_id TEXT;
                 CREATE INDEX schedules_owner ON schedules(owner_assistant_id)
                    WHERE owner_assistant_id IS NOT NULL;
                 ALTER TABLE assistants ADD COLUMN notifications_muted INTEGER NOT NULL DEFAULT 0
                    CHECK(notifications_muted IN (0,1));
                 UPDATE schedules SET settings_json = json_set(
                    json_remove(settings_json,'$.report_to_controller'),
                    '$.report_target', json('{\"kind\":\"none\"}'));
                 UPDATE schedule_executions SET settings_json = json_set(
                    json_remove(settings_json,'$.report_to_controller'),
                    '$.report_target', json('{\"kind\":\"none\"}'));
                 UPDATE schedules SET deleting = 1, next_due_at_ms = NULL;",
            )?;
            Ok(())
        },
        validate: validate_assistant_schedules,
    }
}

fn validate_assistant_schedules(db: &Connection) -> Result<()> {
    (chat_parts_entry().validate)(db)?;
    db.prepare(
        "SELECT owner_assistant_id FROM schedules INDEXED BY schedules_owner
         WHERE owner_assistant_id IS NOT NULL LIMIT 0",
    )?;
    db.prepare("SELECT notifications_muted FROM assistants LIMIT 0")?;
    // 新代码只写 report_target；残留旧字段说明改写未完成或被旧 Host 写入。
    let legacy: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM schedules WHERE json_type(settings_json,'$.report_to_controller') IS NOT NULL)
            OR EXISTS(SELECT 1 FROM schedule_executions
                      WHERE json_type(settings_json,'$.report_to_controller') IS NOT NULL)",
        [],
        |row| row.get(0),
    )?;
    if legacy {
        return Err(super::MigrationError::Integrity);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::*;

    #[test]
    fn assistant_upgrade_preserves_v0332_and_its_backup() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.runtime-test");
        fs::create_dir_all(&base).unwrap();
        let mut home = tempfile::Builder::new()
            .prefix("assistant-upgrade-")
            .tempdir_in(base)
            .unwrap();
        if std::env::var_os("EZ_ASSISTANT_KEEP_TEST_FIXTURES").is_some() {
            home.disable_cleanup(true);
        }
        let entries = product_manifest();
        let boundary = entries.iter().position(|e| e.version == "0.34.0").unwrap();
        let old = &entries[..boundary];
        let new = &entries[..=boundary];
        migrate(home.path(), "0.33.2", old).unwrap();
        let path = home.path().join(DATA_DIRECTORY).join(DATABASE_FILE);
        let source = Connection::open(&path).unwrap();
        source.execute_batch("INSERT INTO sessions(session_id,title,role,system_prompt_json,skill_catalog_json,lifecycle,body_generation,message_count,created_at_ms,updated_at_ms)
            VALUES ('legacy','旧主控','controller','[]','{}','active',1,0,1,2),
                   ('work','旧协作','standard','[]','{}','active',1,0,3,4);
            INSERT INTO schedules(schedule_id,settings_json) VALUES('schedule','{}');
            INSERT INTO attachment_blobs VALUES('hash',1,'blobs/fixture',NULL,1);
            INSERT INTO attachments VALUES('old-file','work','hash','old.txt','fixture-path','ready',1);").unwrap();
        let before = backup::evidence(&source).unwrap();
        drop(source);
        let report = migrate(home.path(), "0.34.0", new).unwrap();
        assert_eq!(report.applied, ["0.34.0"]);
        let saved_path = report.backup.unwrap().join(DATABASE_FILE);
        let saved =
            Connection::open_with_flags(&saved_path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        assert_eq!(backup::evidence(&saved).unwrap(), before);
        let target = Connection::open(&path).unwrap();
        let after = backup::evidence(&target).unwrap();
        for (table, evidence) in &before.tables {
            if !matches!(
                table.as_str(),
                "sessions" | "schema_migrations" | "database_compatibility"
            ) {
                assert_eq!(after.tables.get(table), Some(evidence), "{table}");
            }
        }
        // 对新增空列之外的每一列和每一行做集合比较，避免只核对旧会话数量。
        target
            .execute(
                "ATTACH DATABASE ?1 AS previous",
                [saved_path.to_str().unwrap()],
            )
            .unwrap();
        let columns: String = target
            .query_row(
                "SELECT group_concat(name, ',') FROM pragma_table_info('sessions','previous')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let missing = format!(
            "SELECT COUNT(*) FROM (SELECT {columns} FROM previous.sessions EXCEPT SELECT {columns} FROM main.sessions)"
        );
        assert_eq!(
            target
                .query_row(&missing, [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
        for (table, expected) in [
            ("sessions", 2),
            ("sessions WHERE assistant_id IS NULL", 2),
            ("assistants", 0),
            ("assistant_chat_messages", 0),
            ("assistant_chat_files", 0),
        ] {
            let count = format!("SELECT COUNT(*) FROM main.{table}");
            assert_eq!(
                target
                    .query_row(&count, [], |r| r.get::<_, i64>(0))
                    .unwrap(),
                expected
            );
        }
        assert_eq!(
            compatibility::read(&target).unwrap(),
            Some(parse_version("0.34.0").unwrap())
        );
        drop(target);
        assert!(
            migrate(home.path(), "0.34.0", new)
                .unwrap()
                .applied
                .is_empty()
        );
        assert!(matches!(
            migrate(home.path(), "0.33.2", old),
            Err(MigrationError::HostTooOld | MigrationError::NewerDatabase)
        ));
        eprintln!(
            "verified target={} backup={}",
            path.display(),
            saved_path.display()
        );
    }

    #[test]
    fn chat_delivery_upgrade_preserves_m0_inbox_and_verified_backup() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.runtime-test");
        fs::create_dir_all(&base).unwrap();
        let base = base.canonicalize().unwrap();
        let temp = std::env::temp_dir();
        let mut home = tempfile::Builder::new()
            .prefix("chat-upgrade-")
            .tempdir_in(if temp.starts_with(&base) { temp } else { base })
            .unwrap();
        if std::env::var_os("EZ_ASSISTANT_KEEP_TEST_FIXTURES").is_some() {
            home.disable_cleanup(true);
        }
        let entries = product_manifest();
        let delivery = entries
            .iter()
            .position(|e| e.key == "assistant_chat_delivery_v1")
            .unwrap();
        let old = &entries[..delivery];
        let new = &entries[..=delivery];
        migrate(home.path(), "0.34.0", old).unwrap();
        let path = home.path().join(DATA_DIRECTORY).join(DATABASE_FILE);
        let source = Connection::open(&path).unwrap();
        source.execute_batch(
            "INSERT INTO assistants(assistant_id,name,specialist_agents_json,capabilities_json,created_at_ms,updated_at_ms)
             VALUES('assistant','fixture','[]','{}',1,1);
             INSERT INTO sessions(session_id,title,role,system_prompt_json,skill_catalog_json,lifecycle,body_generation,message_count,created_at_ms,updated_at_ms,assistant_id)
             VALUES('controller','fixture','controller','[]','{}','active',1,0,1,1,'assistant');
             INSERT INTO assistant_chat_messages(message_id,assistant_id,sender,body_text,client_idempotency_key,created_at_ms)
             VALUES('im_fixture','assistant','owner','existing message','retry',2);"
        ).unwrap();
        let before = backup::evidence(&source).unwrap();
        drop(source);
        let report = migrate(home.path(), "0.34.0", new).unwrap();
        assert_eq!(report.applied, ["0.34.0"]);
        let saved = report.backup.unwrap().join(DATABASE_FILE);
        let backup = Connection::open_with_flags(&saved, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        assert_eq!(backup::evidence(&backup).unwrap(), before);
        let db = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let after = backup::evidence(&db).unwrap();
        for (table, evidence) in &before.tables {
            if !matches!(
                table.as_str(),
                "assistant_chat_messages" | "schema_migrations"
            ) {
                assert_eq!(after.tables.get(table), Some(evidence), "{table}");
            }
        }
        let predicate = "sequence=1 AND message_id='im_fixture' AND assistant_id='assistant'
            AND sender='owner' AND body_text='existing message' AND created_at_ms=2
            AND client_idempotency_key='retry' AND controller_input_id IS NULL
            AND reply_to_message_id IS NULL AND source_tool_call_id IS NULL";
        let count = |db: &Connection, from: &str| {
            db.query_row(&format!("SELECT COUNT(*) FROM {from}"), [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap()
        };
        for db in [&db, &backup] {
            assert_eq!(count(db, "assistant_chat_messages"), 1);
            assert_eq!(
                count(db, &format!("assistant_chat_messages WHERE {predicate}")),
                1
            );
        }
        assert_eq!(
            count(&db, "assistant_chat_messages WHERE owner_failed=0"),
            1
        );
        assert_eq!(
            count(&db, "schema_migrations"),
            count(&backup, "schema_migrations") + 1
        );
        drop(db);
        assert!(
            migrate(home.path(), "0.34.0", new)
                .unwrap()
                .applied
                .is_empty()
        );
        assert!(matches!(
            migrate(home.path(), "0.34.0", old),
            Err(MigrationError::InvalidLedger)
        ));
        eprintln!(
            "verified M0 inbox target={} backup={}",
            path.display(),
            saved.display()
        );
    }

    #[test]
    fn assistant_schema_rejects_duplicate_controllers_and_inconsistent_chat_references() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "PRAGMA foreign_keys=ON;
        CREATE TABLE sessions(session_id TEXT PRIMARY KEY,role TEXT);
        CREATE TABLE attachment_blobs(blob_hash TEXT PRIMARY KEY);",
        )
        .unwrap();
        super::apply(&db).unwrap();
        db.execute_batch("INSERT INTO assistants(assistant_id,name,specialist_agents_json,capabilities_json,created_at_ms,updated_at_ms)
        VALUES('a','A','[]','{}',0,0),('b','B','[]','{}',0,0);
        INSERT INTO sessions VALUES('a1','controller','a'),('b1','controller','b'),('legacy','controller',NULL);
        INSERT INTO attachment_blobs VALUES('blob');
        INSERT INTO assistant_chat_messages(message_id,assistant_id,sender,body_text,client_idempotency_key,created_at_ms)
        VALUES('message','a','owner','hello','key',0);
        INSERT INTO assistant_chat_files VALUES('f1','a','message',0,'a.txt','blob',0);").unwrap();
        for invalid in [
            "INSERT INTO sessions VALUES('a2','controller','a')",
            "INSERT INTO sessions VALUES('unknown','controller','missing')",
            "INSERT INTO assistant_chat_messages(message_id,assistant_id,sender,body_text,client_idempotency_key,created_at_ms) VALUES('wrong','a','assistant','text','key2',0)",
            "INSERT INTO assistant_chat_messages(message_id,assistant_id,sender,body_text,client_idempotency_key,created_at_ms) VALUES('dup','a','owner','text','key',0)",
            "INSERT INTO assistant_chat_files VALUES('f2','a','message',0,'b.txt','blob',1)",
            "INSERT INTO assistant_chat_files VALUES('f3','a',NULL,1,'b.txt','blob',1)",
        ] {
            assert_eq!(
                db.execute(invalid, []).unwrap_err().sqlite_error_code(),
                Some(rusqlite::ErrorCode::ConstraintViolation)
            );
        }
    }
    #[test]
    fn chat_parts_upgrade_preserves_legacy_message_and_file_identity() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.runtime-test");
        fs::create_dir_all(&base).unwrap();
        let base = base.canonicalize().unwrap();
        let tmp = std::env::temp_dir();
        let mut home = tempfile::Builder::new()
            .prefix("im-parts-upgrade-")
            .tempdir_in(if tmp.starts_with(&base) { tmp } else { base })
            .unwrap();
        if std::env::var_os("EZ_ASSISTANT_KEEP_TEST_FIXTURES").is_some() {
            home.disable_cleanup(true);
        }
        let entries = product_manifest();
        let index = entries
            .iter()
            .position(|entry| entry.key == "assistant_chat_parts_v1")
            .unwrap();
        migrate(home.path(), "0.34.0", &entries[..index]).unwrap();
        let path = home.path().join(DATA_DIRECTORY).join(DATABASE_FILE);
        let db = Connection::open(&path).unwrap();
        db.execute_batch("INSERT INTO assistants(assistant_id,name,specialist_agents_json,capabilities_json,created_at_ms,updated_at_ms)
                VALUES('a','fixture','[]','{}',1,1);
            INSERT INTO assistant_chat_messages(message_id,assistant_id,sender,body_text,client_idempotency_key,created_at_ms)
                VALUES('im_old','a','owner','原报价','key',1);
            INSERT INTO attachment_blobs(blob_hash,size_bytes,relative_path,media_type,created_at_ms)
                VALUES('oldblob',12,'fixture','image/png',1);
            INSERT INTO assistant_chat_files(file_id,assistant_id,message_id,position,original_name,blob_hash,created_at_ms)
                VALUES('file_old','a','im_old',0,'quote.png','oldblob',1);").unwrap();
        let before = backup::evidence(&db).unwrap();
        drop(db);
        let upgraded = &entries[..=index];
        let report = migrate(home.path(), "0.34.0", upgraded).unwrap();
        let saved = report.backup.unwrap().join(DATABASE_FILE);
        let backup_db =
            Connection::open_with_flags(&saved, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        assert_eq!(backup::evidence(&backup_db).unwrap(), before);
        let db = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        for conn in [&db, &backup_db] {
            for table in [
                "assistant_chat_messages",
                "assistant_chat_files",
                "attachment_blobs",
            ] {
                assert_eq!(
                    conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r
                        .get::<_, i64>(0))
                        .unwrap(),
                    1
                );
            }
        }
        assert_eq!(db.query_row("SELECT COUNT(*) FROM assistant_chat_messages m JOIN assistant_chat_files f USING(message_id)
            JOIN attachment_blobs b USING(blob_hash) WHERE m.message_id='im_old' AND m.body_text='原报价'
            AND m.parts_json IS NULL AND f.file_id='file_old' AND f.position=0 AND f.original_name='quote.png' AND b.media_type='image/png'", [], |r|r.get::<_,i64>(0)).unwrap(), 1);
        assert!(
            migrate(home.path(), "0.34.0", upgraded)
                .unwrap()
                .applied
                .is_empty()
        );
        eprintln!("target={} backup={}", path.display(), saved.display());
    }

    /// 旧计划的汇报字段改写为显式目标并全部标记删除；两种起点的结果一致，备份保持原样。
    #[test]
    fn assistant_schedules_upgrade_rewrites_legacy_targets_and_marks_all_plans_for_deletion() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.runtime-test");
        fs::create_dir_all(&base).unwrap();
        let base = base.canonicalize().unwrap();
        let tmp = std::env::temp_dir();
        let entries = product_manifest();
        let index = entries
            .iter()
            .position(|entry| entry.key == "assistant_schedules_v1")
            .unwrap();
        let release = entries.iter().position(|e| e.version == "0.34.0").unwrap();
        // (起点版本, 起点条目数)：v0.33.2 整链升级，以及已到 F02 状态的开发库只补本条目。
        for (from, prefix) in [("0.33.2", release), ("0.34.0", index)] {
            let mut home = tempfile::Builder::new()
                .prefix("assistant-schedules-upgrade-")
                .tempdir_in(if tmp.starts_with(&base) {
                    tmp.clone()
                } else {
                    base.clone()
                })
                .unwrap();
            if std::env::var_os("EZ_ASSISTANT_KEEP_TEST_FIXTURES").is_some() {
                home.disable_cleanup(true);
            }
            migrate(home.path(), from, &entries[..prefix]).unwrap();
            let path = home.path().join(DATA_DIRECTORY).join(DATABASE_FILE);
            let db = Connection::open(&path).unwrap();
            db.execute_batch(
                r#"INSERT INTO schedules(schedule_id,settings_json,next_due_at_ms) VALUES
                    ('reporting','{"name":"daily","enabled":true,"report_to_controller":true,"rule":{"type":"daily","time":"09:00"},"action":{"type":"script","command":"echo"}}',100),
                    ('paused','{"name":"paused","enabled":false,"report_to_controller":false,"rule":{"type":"daily","time":"09:00"},"action":{"type":"script","command":"echo"}}',NULL);
                INSERT INTO schedule_executions(execution_id,schedule_id,scheduled_for_ms,accepted_at_ms,finished_at_ms,status,settings_json,result_json)
                    VALUES('run','reporting',1,1,2,'succeeded','{"name":"daily","enabled":true,"report_to_controller":true,"rule":{"type":"daily","time":"09:00"},"action":{"type":"script","command":"echo"}}','{}');"#,
            )
            .unwrap();
            if from == "0.34.0" {
                db.execute_batch("INSERT INTO assistants(assistant_id,name,specialist_agents_json,capabilities_json,created_at_ms,updated_at_ms)
                    VALUES('a','fixture','[]','{}',1,1);").unwrap();
            }
            let before = backup::evidence(&db).unwrap();
            drop(db);
            let report = migrate(home.path(), "0.34.0", &entries[..=index]).unwrap();
            // 每个执行的条目登记一次版本；整链升级会执行 0.34.0 的全部条目。
            assert_eq!(report.applied.len(), index + 1 - prefix, "{from}");
            assert!(report.applied.iter().all(|version| version == "0.34.0"));
            let saved = report.backup.unwrap().join(DATABASE_FILE);
            let backup_db =
                Connection::open_with_flags(&saved, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
            assert_eq!(backup::evidence(&backup_db).unwrap(), before);
            let db = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
            let count = |sql: &str| db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
            assert_eq!(count("SELECT COUNT(*) FROM schedules"), 2, "{from}");
            assert_eq!(
                count(
                    "SELECT COUNT(*) FROM schedules WHERE deleting=1 AND next_due_at_ms IS NULL
                    AND owner_assistant_id IS NULL
                    AND json_extract(settings_json,'$.report_target.kind')='none'
                    AND json_type(settings_json,'$.report_to_controller') IS NULL"
                ),
                2,
                "{from}"
            );
            assert_eq!(
                count(
                    "SELECT COUNT(*) FROM schedule_executions WHERE execution_id='run'
                    AND json_extract(settings_json,'$.report_target.kind')='none'
                    AND json_type(settings_json,'$.report_to_controller') IS NULL"
                ),
                1,
                "{from}"
            );
            // 其余配置保持原值，只改写汇报字段。
            assert_eq!(
                count(
                    "SELECT COUNT(*) FROM schedules WHERE schedule_id='reporting'
                    AND json_extract(settings_json,'$.name')='daily'
                    AND json_extract(settings_json,'$.action.command')='echo'"
                ),
                1
            );
            if from == "0.34.0" {
                assert_eq!(
                    count(
                        "SELECT COUNT(*) FROM assistants WHERE assistant_id='a' AND notifications_muted=0"
                    ),
                    1
                );
            }
            drop(db);
            assert!(
                migrate(home.path(), "0.34.0", &entries[..=index])
                    .unwrap()
                    .applied
                    .is_empty()
            );
            eprintln!(
                "from={from} target={} backup={}",
                path.display(),
                saved.display()
            );
        }
    }

    /// 迁移完成后若再出现旧汇报字段（例如旧 Host 写入），目标校验拒绝该库。
    #[test]
    fn assistant_schedules_validation_rejects_legacy_report_field() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.runtime-test");
        fs::create_dir_all(&base).unwrap();
        let mut home = tempfile::Builder::new()
            .prefix("assistant-schedules-validate-")
            .tempdir_in(base)
            .unwrap();
        if std::env::var_os("EZ_ASSISTANT_KEEP_TEST_FIXTURES").is_some() {
            home.disable_cleanup(true);
        }
        let entries = product_manifest();
        let index = entries
            .iter()
            .position(|entry| entry.key == "assistant_schedules_v1")
            .unwrap();
        migrate(home.path(), "0.34.0", &entries[..=index]).unwrap();
        let db = Connection::open(home.path().join(DATA_DIRECTORY).join(DATABASE_FILE)).unwrap();
        super::validate_assistant_schedules(&db).unwrap();
        db.execute(
            "INSERT INTO schedules(schedule_id,settings_json) VALUES('legacy','{\"report_to_controller\":true}')",
            [],
        )
        .unwrap();
        assert!(matches!(
            super::validate_assistant_schedules(&db),
            Err(MigrationError::Integrity)
        ));
    }
}
