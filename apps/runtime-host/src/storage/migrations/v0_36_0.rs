//! v0.36.0：外部群接待。群扩展自联系人，群来信另记发言人。

use rusqlite::Connection;

use super::{Migration, Result, v0_35_0};

pub(super) fn entry() -> Migration {
    Migration {
        key: "release",
        version: "0.36.0",
        // 旧 Host 会把群当成个人联系人。
        min_compatible_host_version: Some("0.36.0"),
        rebuilds_referenced_tables: false,
        validate_source: v0_35_0::channel_platforms_entry().validate,
        apply: |connection| {
            connection.execute_batch(include_str!("v0_36_0.sql"))?;
            Ok(())
        },
        validate,
    }
}

/// 助理设置：工作说明与工作模型，全局身份补上默认身份。
pub(super) fn assistant_settings_entry() -> Migration {
    Migration {
        key: "assistant_settings_v1",
        version: "0.36.0",
        min_compatible_host_version: Some("0.36.0"),
        rebuilds_referenced_tables: false,
        validate_source: validate,
        apply: |connection| {
            connection.execute_batch(include_str!("v0_36_0_assistant_settings.sql"))?;
            Ok(())
        },
        validate: |connection| {
            validate(connection)?;
            connection.prepare(
                "SELECT work_instructions, work_model_selection_json FROM assistants LIMIT 0",
            )?;
            Ok(())
        },
    }
}

/// 助理私有记忆：记忆增加归属，助理增加私有记忆的集合修订。
pub(super) fn assistant_memory_entry() -> Migration {
    Migration {
        key: "assistant_memory_v1",
        version: "0.36.0",
        min_compatible_host_version: Some("0.36.0"),
        rebuilds_referenced_tables: false,
        validate_source: assistant_settings_entry().validate,
        apply: |connection| {
            connection.execute_batch(include_str!("v0_36_0_assistant_memory.sql"))?;
            Ok(())
        },
        validate: |connection| {
            (assistant_settings_entry().validate)(connection)?;
            connection.prepare("SELECT assistant_id FROM pinned_memories LIMIT 0")?;
            connection.prepare("SELECT memory_revision FROM assistants LIMIT 0")?;
            Ok(())
        },
    }
}

/// 分身协作：助理事项与定时汇总进度。
pub(super) fn assistant_matters_entry() -> Migration {
    Migration {
        key: "assistant_matters_v1",
        version: "0.36.0",
        min_compatible_host_version: Some("0.36.0"),
        rebuilds_referenced_tables: false,
        validate_source: assistant_memory_entry().validate,
        apply: |connection| {
            connection.execute_batch(include_str!("v0_36_0_assistant_matters.sql"))?;
            Ok(())
        },
        validate: |connection| {
            (assistant_memory_entry().validate)(connection)?;
            connection.prepare(
                "SELECT matter_id, requester_contact_id, place_contact_id, revision
                 FROM assistant_matters LIMIT 0",
            )?;
            connection.prepare(
                "SELECT digest_interval_minutes, digest_watermark_ms, digest_last_run_ms
                 FROM assistants LIMIT 0",
            )?;
            Ok(())
        },
    }
}

/// 内置群：群、成员、共享消息与转交记录。
pub(super) fn assistant_groups_entry() -> Migration {
    Migration {
        key: "assistant_groups_v1",
        version: "0.36.0",
        min_compatible_host_version: Some("0.36.0"),
        rebuilds_referenced_tables: false,
        validate_source: assistant_matters_entry().validate,
        apply: |connection| {
            connection.execute_batch(include_str!("v0_36_0_assistant_groups.sql"))?;
            Ok(())
        },
        validate: |connection| {
            (assistant_matters_entry().validate)(connection)?;
            connection.prepare(
                "SELECT g.group_id, m.seen_sequence, h.input_id, h.failed, x.mentions_json
                 FROM assistant_groups g, assistant_group_members m,
                      assistant_group_handoffs h, assistant_group_messages x LIMIT 0",
            )?;
            Ok(())
        },
    }
}

/// 内置群文件。
pub(super) fn assistant_group_files_entry() -> Migration {
    Migration {
        key: "assistant_group_files_v1",
        version: "0.36.0",
        min_compatible_host_version: Some("0.36.0"),
        rebuilds_referenced_tables: false,
        validate_source: assistant_groups_entry().validate,
        apply: |connection| {
            connection.execute_batch(include_str!("v0_36_0_assistant_group_files.sql"))?;
            Ok(())
        },
        validate: |connection| {
            (assistant_groups_entry().validate)(connection)?;
            connection.prepare(
                "SELECT file_id, group_id, message_id, position, blob_hash
                 FROM assistant_group_files LIMIT 0",
            )?;
            Ok(())
        },
    }
}

/// 内置群转交改由成员已读序号推出：删除转交记录表，成员表加失败序号。
pub(super) fn assistant_groups_v2_entry() -> Migration {
    Migration {
        key: "assistant_groups_v2",
        version: "0.36.0",
        min_compatible_host_version: Some("0.36.0"),
        rebuilds_referenced_tables: false,
        validate_source: assistant_group_files_entry().validate,
        apply: |connection| {
            connection.execute_batch(include_str!("v0_36_0_assistant_groups_v2.sql"))?;
            Ok(())
        },
        validate: |connection| {
            (assistant_matters_entry().validate)(connection)?;
            connection.prepare(
                "SELECT g.group_id, m.seen_sequence, m.failed_sequence, x.mentions_json,
                        f.file_id, f.message_id, f.position, f.blob_hash
                 FROM assistant_groups g, assistant_group_members m,
                      assistant_group_messages x, assistant_group_files f LIMIT 0",
            )?;
            Ok(())
        },
    }
}

fn validate(connection: &Connection) -> Result<()> {
    (v0_35_0::channel_platforms_entry().validate)(connection)?;
    connection.prepare("SELECT group_reception_json FROM assistant_contacts LIMIT 0")?;
    connection.prepare("SELECT speaker_contact_id FROM assistant_chat_messages LIMIT 0")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::*;

    /// v0.35.0 库升级：已有联系人仍是个人联系人，消息没有发言人，都原样保留。
    #[test]
    fn upgrade_keeps_contacts_and_messages() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.runtime-test");
        fs::create_dir_all(&base).unwrap();
        let home = tempfile::Builder::new()
            .prefix("v036-upgrade-")
            .tempdir_in(base)
            .unwrap();
        let entries = product_manifest();
        let index = entries.iter().position(|e| e.version == "0.36.0").unwrap();
        migrate(home.path(), "0.35.0", &entries[..index]).unwrap();
        let path = home.path().join(DATA_DIRECTORY).join(DATABASE_FILE);
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "INSERT INTO assistants(assistant_id,name,specialist_agents_json,capabilities_json,created_at_ms,updated_at_ms)
                VALUES('a','甲','[]','{}',1,1);
             INSERT INTO assistant_channels(channel_id,assistant_id,platform,app_id,app_secret,created_at_ms,updated_at_ms)
                VALUES('ch','a','feishu','cli','secret',1,1);
             INSERT INTO assistant_contacts(contact_id,channel_id,assistant_id,account,display_name,created_at_ms,updated_at_ms)
                VALUES('c','ch','a','on_1','张三',1,1);
             INSERT INTO assistant_chat_messages(message_id,assistant_id,sender,body_text,client_idempotency_key,created_at_ms,contact_id)
                VALUES('im_c','a','contact','在吗','key',2,'c');",
        )
        .unwrap();
        drop(db);
        migrate(home.path(), DATABASE_SCHEMA_VERSION, &entries).unwrap();
        let db = Connection::open(&path).unwrap();
        assert_eq!(
            db.query_row(
                "SELECT c.display_name, m.body_text, c.group_reception_json IS NULL, m.speaker_contact_id IS NULL
                 FROM assistant_chat_messages m JOIN assistant_contacts c USING(contact_id)",
                [],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, bool>(2)?, r.get::<_, bool>(3)?)),
            )
            .unwrap(),
            ("张三".into(), "在吗".into(), true, true)
        );
    }

    /// F01 完成后的库继续升级：助理设置取缺省值，只有已启用的全局身份补上默认身份。
    #[test]
    fn assistant_settings_keep_the_effective_identity() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.runtime-test");
        fs::create_dir_all(&base).unwrap();
        let entries = product_manifest();
        let index = entries
            .iter()
            .position(|e| e.key == "assistant_settings_v1")
            .unwrap();
        for (enabled, expected) in [(1, "You are EZ Assistant.\n\n简短回答"), (0, "简短回答")]
        {
            let home = tempfile::Builder::new()
                .prefix("v036-settings-")
                .tempdir_in(&base)
                .unwrap();
            migrate(home.path(), "0.36.0", &entries[..index]).unwrap();
            let path = home.path().join(DATA_DIRECTORY).join(DATABASE_FILE);
            let db = Connection::open(&path).unwrap();
            db.execute(
                "UPDATE persona SET enabled=?1, content='简短回答'",
                [enabled],
            )
            .unwrap();
            db.execute_batch(
                "INSERT INTO assistants(assistant_id,name,specialist_agents_json,capabilities_json,created_at_ms,updated_at_ms)
                    VALUES('a','甲','[]','{}',1,1);",
            )
            .unwrap();
            drop(db);
            migrate(home.path(), DATABASE_SCHEMA_VERSION, &entries).unwrap();
            let row = Connection::open(&path)
                .unwrap()
                .query_row(
                    "SELECT p.content, a.work_instructions, a.work_model_selection_json IS NULL
                     FROM persona p, assistants a",
                    [],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, bool>(2)?,
                        ))
                    },
                )
                .unwrap();
            assert_eq!(row, (expected.to_owned(), String::new(), true));
        }
    }

    /// 已有记忆升级后都是全局记忆；私有记忆随助理删除。
    #[test]
    fn existing_memories_stay_global() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.runtime-test");
        fs::create_dir_all(&base).unwrap();
        let entries = product_manifest();
        let index = entries
            .iter()
            .position(|e| e.key == "assistant_memory_v1")
            .unwrap();
        let home = tempfile::Builder::new()
            .prefix("v036-memory-")
            .tempdir_in(&base)
            .unwrap();
        migrate(home.path(), "0.36.0", &entries[..index]).unwrap();
        let path = home.path().join(DATA_DIRECTORY).join(DATABASE_FILE);
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "INSERT INTO assistants(assistant_id,name,specialist_agents_json,capabilities_json,created_at_ms,updated_at_ms)
                VALUES('a','甲','[]','{}',1,1);
             INSERT INTO pinned_memories(id,category,content,attributes_json,created_by_kind,created_by_session_id,revision,created_at_ms,updated_at_ms)
                VALUES('m','fact','旧记忆','{}','agent_tool','s',1,1,1);",
        )
        .unwrap();
        drop(db);
        migrate(home.path(), DATABASE_SCHEMA_VERSION, &entries).unwrap();
        let db = Connection::open(&path).unwrap();
        db.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        let row = db
            .query_row(
                "SELECT m.assistant_id IS NULL, a.memory_revision FROM pinned_memories m, assistants a",
                [],
                |r| Ok((r.get::<_, bool>(0)?, r.get::<_, i64>(1)?)),
            )
            .unwrap();
        assert_eq!(row, (true, 0));
        db.execute_batch(
            "INSERT INTO pinned_memories(id,category,content,attributes_json,created_by_kind,revision,created_at_ms,updated_at_ms,assistant_id)
                VALUES('p','fact','私有','{}','user',1,2,2,'a');
             DELETE FROM assistants WHERE assistant_id='a';",
        )
        .unwrap();
        let left: Vec<String> = db
            .prepare("SELECT id FROM pinned_memories")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(left, ["m"]);
    }

    /// 已有助理升级后每小时汇总一次、尚未汇总；事项随助理删除。
    #[test]
    fn existing_assistants_digest_hourly_and_matters_follow_the_assistant() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.runtime-test");
        fs::create_dir_all(&base).unwrap();
        let entries = product_manifest();
        let index = entries
            .iter()
            .position(|e| e.key == "assistant_matters_v1")
            .unwrap();
        let home = tempfile::Builder::new()
            .prefix("v036-matters-")
            .tempdir_in(&base)
            .unwrap();
        migrate(home.path(), "0.36.0", &entries[..index]).unwrap();
        let path = home.path().join(DATA_DIRECTORY).join(DATABASE_FILE);
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "INSERT INTO assistants(assistant_id,name,specialist_agents_json,capabilities_json,created_at_ms,updated_at_ms)
                VALUES('a','甲','[]','{}',1,1);",
        )
        .unwrap();
        drop(db);
        migrate(home.path(), DATABASE_SCHEMA_VERSION, &entries).unwrap();
        let db = Connection::open(&path).unwrap();
        db.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        let row = db
            .query_row(
                "SELECT digest_interval_minutes, digest_watermark_ms, digest_last_run_ms IS NULL FROM assistants",
                [],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, bool>(2)?)),
            )
            .unwrap();
        assert_eq!(row, (60, 0, true));
        db.execute_batch(
            "INSERT INTO assistant_matters(matter_id,assistant_id,requester_contact_id,place_contact_id,summary,status,progress,promises,created_at_ms,updated_at_ms,revision)
                VALUES('m','a','c','c','事','open','','',1,1,1);
             DELETE FROM assistants WHERE assistant_id='a';",
        )
        .unwrap();
        let left: i64 = db
            .query_row("SELECT COUNT(*) FROM assistant_matters", [], |r| r.get(0))
            .unwrap();
        assert_eq!(left, 0);
    }
}
