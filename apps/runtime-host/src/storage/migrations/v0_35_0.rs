//! v0.35.0：外部渠道连接、联系人接待与 IM 外部投递的持久化；重建 IM 消息表以加入联系人，
//! 并把助理能力白名单换算为三项。

use rusqlite::Connection;

use super::{Migration, Result, v0_34_0};

pub(super) fn entry() -> Migration {
    Migration {
        key: "release",
        version: "0.35.0",
        // 新库含连接凭据、联系人和投递分段；旧 Host 不理解这些事实，删除助理时也不会清理。
        min_compatible_host_version: Some("0.35.0"),
        // IM 消息表被附件、投递与自身引用，发送方增加联系人必须重建。
        rebuilds_referenced_tables: true,
        validate_source: v0_34_0::assistant_schedules_entry().validate,
        apply,
        validate,
    }
}

/// 放开渠道平台取值，使飞书等平台可以写入（F03）。
pub(super) fn channel_platforms_entry() -> Migration {
    Migration {
        key: "assistant_channel_platforms_v1",
        version: "0.35.0",
        min_compatible_host_version: Some("0.35.0"),
        rebuilds_referenced_tables: true,
        validate_source: validate,
        apply: |connection| {
            connection.execute_batch(include_str!("v0_35_0_channel_platforms.sql"))?;
            Ok(())
        },
        validate,
    }
}

fn apply(connection: &Connection) -> Result<()> {
    connection.execute_batch(include_str!("v0_35_0.sql"))?;
    Ok(())
}

fn validate(connection: &Connection) -> Result<()> {
    (v0_34_0::assistant_schedules_entry().validate)(connection)?;
    connection.prepare(
        "SELECT channel_id, assistant_id, platform, app_id, app_secret, owner_account,
        owner_display_name, owner_bound_at_ms, reception_json, stopped_at_ms,
        created_at_ms, updated_at_ms
        FROM assistant_channels LIMIT 0",
    )?;
    connection.prepare(
        "SELECT contact_id, channel_id, assistant_id, account, display_name, created_at_ms,
        updated_at_ms FROM assistant_contacts INDEXED BY assistant_contacts_assistant LIMIT 0",
    )?;
    connection.prepare("SELECT contact_id FROM sessions LIMIT 0")?;
    connection.prepare(
        "SELECT contact_id, owner_failed, parts_json FROM assistant_chat_messages
        INDEXED BY assistant_chat_contact_page LIMIT 0",
    )?;
    connection.prepare(
        "SELECT message_id FROM assistant_chat_messages INDEXED BY assistant_chat_contact_pending
        WHERE sender = 'contact' AND controller_input_id IS NULL LIMIT 0",
    )?;
    connection.prepare("SELECT assistant_id FROM assistant_capability_backfill LIMIT 0")?;
    connection.prepare(
        "SELECT channel_platform, channel_message_id FROM assistant_chat_messages
        INDEXED BY assistant_chat_channel_message
        WHERE channel_message_id IS NOT NULL LIMIT 0",
    )?;
    connection.prepare(
        "SELECT message_id, fragment_index, part_start, part_end, kind, state, attempts,
        error_code, remote_receipt, updated_at_ms
        FROM assistant_chat_deliveries INDEXED BY assistant_chat_deliveries_open
        WHERE state IN ('pending','attempting') LIMIT 0",
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::*;

    fn fixture_home(prefix: &str) -> tempfile::TempDir {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.runtime-test");
        fs::create_dir_all(&base).unwrap();
        let mut home = tempfile::Builder::new()
            .prefix(prefix)
            .tempdir_in(base)
            .unwrap();
        if std::env::var_os("EZ_ASSISTANT_KEEP_TEST_FIXTURES").is_some() {
            home.disable_cleanup(true);
        }
        home
    }

    /// v0.34.0 库升级：IM 消息与附件、引用原样保留，主控唯一性按联系人区分，能力白名单换算为三项。
    #[test]
    fn upgrade_rebuilds_chat_messages_and_converts_capabilities() {
        let home = fixture_home("v035-upgrade-");
        let entries = product_manifest();
        let index = entries.iter().position(|e| e.version == "0.35.0").unwrap();
        migrate(home.path(), "0.34.0", &entries[..index]).unwrap();
        let path = home.path().join(DATA_DIRECTORY).join(DATABASE_FILE);
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            r#"INSERT INTO assistants(assistant_id,name,specialist_agents_json,capabilities_json,created_at_ms,updated_at_ms)
                VALUES('a','甲','[]','{"deny_shell":true,"deny_file_access":false,"mcp_allowlist":[{"name":"files"},{"name":"crm","plugin":"sales"},{"name":"crm-ui","plugin":"sales"},{"name":"wiki","plugin":"docs"}]}',1,1),
                      ('b','乙','[]','{}',1,1);
            INSERT INTO assistant_chat_messages(message_id,assistant_id,sender,body_text,client_idempotency_key,created_at_ms)
                VALUES('im_q','a','owner','原报价','key',1);
            INSERT INTO assistant_chat_messages(message_id,assistant_id,sender,body_text,reply_to_message_id,source_tool_call_id,created_at_ms,parts_json)
                VALUES('im_r','a','assistant','好的','im_q','call',2,'[]');
            UPDATE assistant_chat_messages SET owner_failed=1 WHERE message_id='im_q';
            INSERT INTO attachment_blobs(blob_hash,size_bytes,relative_path,media_type,created_at_ms)
                VALUES('blob',12,'fixture','image/png',1);
            INSERT INTO assistant_chat_files(file_id,assistant_id,message_id,position,original_name,blob_hash,created_at_ms)
                VALUES('file','a','im_q',0,'quote.png','blob',1);"#,
        )
        .unwrap();
        drop(db);
        migrate(home.path(), "0.35.0", &entries[..=index]).unwrap();
        let db = Connection::open(&path).unwrap();
        db.pragma_update(None, "foreign_keys", true).unwrap();
        let fk: i64 = db
            .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(fk, 0);
        assert_eq!(
            db.query_row(
                "SELECT m.sequence, m.sender, m.contact_id IS NULL, m.owner_failed, r.reply_to_message_id, r.parts_json
                 FROM assistant_chat_messages m JOIN assistant_chat_messages r ON r.reply_to_message_id = m.message_id
                 JOIN assistant_chat_files f ON f.message_id = m.message_id
                 WHERE m.message_id = 'im_q' AND f.blob_hash = 'blob'",
                [],
                |r| Ok((
                    r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, bool>(2)?,
                    r.get::<_, i64>(3)?, r.get::<_, String>(4)?, r.get::<_, String>(5)?,
                )),
            )
            .unwrap(),
            (1, "owner".into(), true, 1, "im_q".into(), "[]".into())
        );
        let next: i64 = db
            .query_row(
                "INSERT INTO assistant_chat_messages(message_id,assistant_id,sender,body_text,client_idempotency_key,created_at_ms)
                 VALUES('im_next','a','owner','下一条','key2',3) RETURNING sequence",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(next, 3, "AUTOINCREMENT 序号沿用重建前的最大值");
        let caps = |id: &str| -> serde_json::Value {
            serde_json::from_str(
                &db.query_row(
                    "SELECT capabilities_json FROM assistants WHERE assistant_id=?1",
                    [id],
                    |r| r.get::<_, String>(0),
                )
                .unwrap(),
            )
            .unwrap()
        };
        assert_eq!(
            caps("a"),
            serde_json::json!({"deny_shell":true,"deny_file_access":false,
                "mcp_allowlist":["files"],"skill_allowlist":[],"plugin_allowlist":["sales","docs"]})
        );
        assert_eq!(
            caps("b"),
            serde_json::json!({"mcp_allowlist":[],"skill_allowlist":[],"plugin_allowlist":[]})
        );
        assert_eq!(
            db.query_row("SELECT group_concat(assistant_id) FROM (SELECT assistant_id FROM assistant_capability_backfill ORDER BY assistant_id)", [], |r| r.get::<_, String>(0)).unwrap(),
            "a,b"
        );
        db.execute_batch(
            "INSERT INTO assistant_channels(channel_id,assistant_id,platform,app_id,app_secret,created_at_ms,updated_at_ms)
                VALUES('ch','a','dingtalk','app','secret',1,1);
             INSERT INTO assistant_contacts(contact_id,channel_id,assistant_id,account,display_name,created_at_ms,updated_at_ms)
                VALUES('c1','ch','a','staff-1','张三',1,1);
             INSERT INTO assistant_chat_messages(message_id,assistant_id,sender,contact_id,body_text,client_idempotency_key,created_at_ms)
                VALUES('im_c','a','contact','c1','你好','dingtalk:m1',4);",
        )
        .unwrap();
        for invalid in [
            "INSERT INTO assistant_chat_messages(message_id,assistant_id,sender,body_text,client_idempotency_key,created_at_ms) VALUES('x1','a','contact','缺联系人','k3',5)",
            "INSERT INTO assistant_chat_messages(message_id,assistant_id,sender,contact_id,body_text,client_idempotency_key,created_at_ms) VALUES('x2','a','owner','c1','主人不带联系人','k4',5)",
            "INSERT INTO assistant_contacts(contact_id,channel_id,assistant_id,account,display_name,created_at_ms,updated_at_ms) VALUES('c2','ch','a','staff-1','重复账号',1,1)",
        ] {
            assert_eq!(
                db.execute(invalid, []).unwrap_err().sqlite_error_code(),
                Some(rusqlite::ErrorCode::ConstraintViolation),
                "{invalid}"
            );
        }

        // 已是当前 0.35.0 结构的库继续升级：联系人、消息和引用关系保留，飞书可以写入。
        db.execute_batch(
            "UPDATE assistant_chat_messages SET channel_platform='dingtalk',channel_message_id='m1' WHERE message_id='im_c';
             INSERT INTO assistant_chat_deliveries(message_id,fragment_index,part_start,part_end,kind,state,updated_at_ms)
                VALUES('im_r',0,0,1,'text','accepted',5);",
        )
        .unwrap();
        drop(db);
        migrate(home.path(), DATABASE_SCHEMA_VERSION, &entries).unwrap();
        let db = Connection::open(&path).unwrap();
        db.pragma_update(None, "foreign_keys", true).unwrap();
        assert_eq!(
            db.query_row(
                "SELECT (SELECT COUNT(*) FROM pragma_foreign_key_check),
                    (SELECT COUNT(*) FROM assistant_chat_messages),
                    (SELECT COUNT(*) FROM assistant_chat_deliveries d JOIN assistant_chat_messages m USING(message_id)
                        WHERE m.reply_to_message_id='im_q'),
                    (SELECT c.account || ch.app_secret || m.channel_message_id FROM assistant_chat_messages m
                        JOIN assistant_contacts c USING(contact_id) JOIN assistant_channels ch USING(channel_id)
                        WHERE m.message_id='im_c')",
                [],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?)),
            )
            .unwrap(),
            (0, 4, 1, "staff-1secretm1".into())
        );
        db.execute_batch(
            "INSERT INTO assistant_channels(channel_id,assistant_id,platform,app_id,app_secret,created_at_ms,updated_at_ms)
                VALUES('ch2','a','feishu','cli','secret',1,1);
             INSERT INTO assistant_chat_messages(message_id,assistant_id,sender,body_text,client_idempotency_key,created_at_ms,channel_platform)
                VALUES('im_f','a','owner','飞书来信','key-f',6,'feishu');",
        )
        .unwrap();
    }
}
