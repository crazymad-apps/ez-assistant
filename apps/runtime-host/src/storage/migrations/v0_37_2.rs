//! v0.37.2：分身记忆与助理记忆变更申请；联系人的定时任务；本机事件订阅；助理思考强度；
//! 工作区创建者。

use super::{Migration, v0_37_1};

/// 记忆增加联系人归属，联系人增加记忆修订，新增变更申请表；已有记忆范围不变。
pub(super) fn entry() -> Migration {
    Migration {
        key: "release",
        version: "0.37.2",
        // 沿用每个发布阻止回退的约定；旧 Host 不认识联系人归属，会把分身记忆算进助理记忆。
        min_compatible_host_version: Some("0.37.2"),
        rebuilds_referenced_tables: false,
        validate_source: v0_37_1::entry().validate,
        apply: |connection| {
            connection.execute_batch(include_str!("v0_37_2.sql"))?;
            Ok(())
        },
        validate: |connection| {
            (v0_37_1::entry().validate)(connection)?;
            connection.prepare("SELECT contact_id FROM pinned_memories LIMIT 0")?;
            connection.prepare("SELECT memory_revision FROM assistant_contacts LIMIT 0")?;
            connection.prepare(
                "SELECT request_id, assistant_id, contact_id, source_session_id, action,
                        target_memory_id, original_category, original_content, original_revision,
                        proposed_category, proposed_content, reason, created_at_ms
                 FROM assistant_memory_requests LIMIT 0",
            )?;
            Ok(())
        },
    }
}

/// 计划增加联系人归属列。已有计划该列为空，归属不变；联系人的计划同时写入助理列，
/// 删除助理时按助理列一并清理。
pub(super) fn contact_schedules_entry() -> Migration {
    Migration {
        key: "contact_schedules",
        version: "0.37.2",
        min_compatible_host_version: Some("0.37.2"),
        rebuilds_referenced_tables: false,
        validate_source: entry().validate,
        apply: |connection| {
            connection.execute_batch(
                "ALTER TABLE schedules ADD COLUMN owner_contact_id TEXT
                     CHECK(owner_contact_id IS NULL OR owner_assistant_id IS NOT NULL);
                 CREATE INDEX schedules_contact_owner
                     ON schedules(owner_assistant_id, owner_contact_id)
                     WHERE owner_contact_id IS NOT NULL;",
            )?;
            Ok(())
        },
        validate: |connection| {
            (entry().validate)(connection)?;
            connection.prepare("SELECT owner_contact_id FROM schedules LIMIT 0")?;
            Ok(())
        },
    }
}

/// 新增订阅与待送达事件两张表，不改已有表。助理与联系人列不设外键，与计划归属一致，
/// 删除助理时按助理列清理。
pub(super) fn subscriptions_entry() -> Migration {
    Migration {
        key: "subscriptions",
        version: "0.37.2",
        min_compatible_host_version: Some("0.37.2"),
        rebuilds_referenced_tables: false,
        validate_source: contact_schedules_entry().validate,
        apply: |connection| {
            connection.execute_batch(
                "CREATE TABLE assistant_subscriptions (
                   subscription_id TEXT PRIMARY KEY NOT NULL CHECK(length(trim(subscription_id)) > 0),
                   assistant_id TEXT NOT NULL,
                   contact_id TEXT,
                   name TEXT NOT NULL,
                   instructions TEXT,
                   interval_minutes INTEGER NOT NULL CHECK(interval_minutes > 0),
                   enabled INTEGER NOT NULL CHECK(enabled IN (0, 1)),
                   token_digest TEXT NOT NULL,
                   last_event_at_ms INTEGER,
                   last_delivered_at_ms INTEGER,
                   last_input_id TEXT,
                   created_at_ms INTEGER NOT NULL
                 ) STRICT;
                 CREATE INDEX assistant_subscriptions_owner
                     ON assistant_subscriptions(assistant_id, contact_id);
                 -- event_json 非空即待送达；送达后只留事件 ID 供去重。
                 CREATE TABLE assistant_subscription_events (
                   event_row INTEGER PRIMARY KEY AUTOINCREMENT,
                   subscription_id TEXT NOT NULL
                       REFERENCES assistant_subscriptions(subscription_id) ON DELETE CASCADE,
                   event_id TEXT,
                   event_json TEXT,
                   received_at_ms INTEGER NOT NULL,
                   UNIQUE(subscription_id, event_id)
                 ) STRICT;
                 CREATE INDEX assistant_subscription_events_pending
                     ON assistant_subscription_events(subscription_id, event_row)
                     WHERE event_json IS NOT NULL;",
            )?;
            Ok(())
        },
        validate: |connection| {
            (contact_schedules_entry().validate)(connection)?;
            connection.prepare(
                "SELECT subscription_id, assistant_id, contact_id, name, instructions,
                        interval_minutes, enabled, token_digest, last_event_at_ms,
                        last_delivered_at_ms, last_input_id, created_at_ms
                 FROM assistant_subscriptions LIMIT 0",
            )?;
            connection.prepare(
                "SELECT event_row, subscription_id, event_id, event_json, received_at_ms
                 FROM assistant_subscription_events LIMIT 0",
            )?;
            Ok(())
        },
    }
}

/// 助理增加聊天与工作两个思考强度列；已有助理为空，继续使用模型默认强度。
pub(super) fn assistant_reasoning_entry() -> Migration {
    Migration {
        key: "assistant_reasoning",
        version: "0.37.2",
        min_compatible_host_version: Some("0.37.2"),
        rebuilds_referenced_tables: false,
        validate_source: subscriptions_entry().validate,
        apply: |connection| {
            connection.execute_batch(
                "ALTER TABLE assistants ADD COLUMN reasoning_effort TEXT;
                 ALTER TABLE assistants ADD COLUMN work_reasoning_effort TEXT;",
            )?;
            Ok(())
        },
        validate: |connection| {
            (subscriptions_entry().validate)(connection)?;
            connection.prepare(
                "SELECT reasoning_effort, work_reasoning_effort FROM assistants LIMIT 0",
            )?;
            Ok(())
        },
    }
}

/// 工作区增加创建者列；已有工作区为空，视为主人建立。不设外键，删除助理时置空。
pub(super) fn workspace_creator_entry() -> Migration {
    Migration {
        key: "workspace_creator",
        version: "0.37.2",
        min_compatible_host_version: Some("0.37.2"),
        rebuilds_referenced_tables: false,
        validate_source: assistant_reasoning_entry().validate,
        apply: |connection| {
            connection
                .execute_batch("ALTER TABLE workspaces ADD COLUMN created_by_assistant_id TEXT;")?;
            Ok(())
        },
        validate: |connection| {
            (assistant_reasoning_entry().validate)(connection)?;
            connection.prepare("SELECT created_by_assistant_id FROM workspaces LIMIT 0")?;
            Ok(())
        },
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;

    /// v0.37.1 库升级：已有全局与助理记忆保留原范围，联系人归属为空。
    #[test]
    fn upgrade_keeps_existing_memories_out_of_contact_scope() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.runtime-test");
        fs::create_dir_all(&base).unwrap();
        let home = tempfile::Builder::new()
            .prefix("v0372-upgrade-")
            .tempdir_in(base)
            .unwrap();
        let entries = product_manifest();
        let index = entries.iter().position(|e| e.version == "0.37.2").unwrap();
        migrate(home.path(), "0.37.1", &entries[..index]).unwrap();
        let path = home.path().join(DATA_DIRECTORY).join(DATABASE_FILE);
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "INSERT INTO pinned_memories(id,category,content,attributes_json,created_by_kind,revision,created_at_ms,updated_at_ms)
             VALUES('pm_g','fact','全局','{}','user',1,1,1);",
        )
        .unwrap();
        drop(db);
        migrate(home.path(), DATABASE_SCHEMA_VERSION, &entries).unwrap();
        let db = Connection::open(&path).unwrap();
        let (assistant, contact): (Option<String>, Option<String>) = db
            .query_row(
                "SELECT assistant_id, contact_id FROM pinned_memories WHERE id='pm_g'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!((assistant, contact), (None, None));
        let requests: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM assistant_memory_requests",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(requests, 0);
    }

    /// 已有联系人计划的 0.37.2 库继续升级：新增两张空表，删除订阅时事件一并删除。
    #[test]
    fn subscriptions_are_added_to_existing_databases() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.runtime-test");
        fs::create_dir_all(&base).unwrap();
        let home = tempfile::Builder::new()
            .prefix("v0372-subscriptions-")
            .tempdir_in(base)
            .unwrap();
        let entries = product_manifest();
        let index = entries
            .iter()
            .position(|e| e.key == "subscriptions")
            .unwrap();
        migrate(home.path(), "0.37.2", &entries[..index]).unwrap();
        let path = home.path().join(DATA_DIRECTORY).join(DATABASE_FILE);
        Connection::open(&path)
            .unwrap()
            .execute(
                "INSERT INTO schedules(schedule_id,settings_json) VALUES('s','{}')",
                [],
            )
            .unwrap();
        migrate(home.path(), DATABASE_SCHEMA_VERSION, &entries).unwrap();
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "PRAGMA foreign_keys=ON;
             INSERT INTO assistant_subscriptions(subscription_id,assistant_id,name,
                 interval_minutes,enabled,token_digest,created_at_ms)
             VALUES('sub','a','盯盘',5,1,'digest',1);
             INSERT INTO assistant_subscription_events(subscription_id,event_json,received_at_ms)
             VALUES('sub','{}',1),('sub','{}',2);
             DELETE FROM assistant_subscriptions;",
        )
        .unwrap();
        let (schedules, events): (i64, i64) = db
            .query_row(
                "SELECT (SELECT COUNT(*) FROM schedules),
                        (SELECT COUNT(*) FROM assistant_subscription_events)",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!((schedules, events), (1, 0));
    }

    /// 已在 0.37.2 首个条目上的库继续升级：已有主人与助理计划的联系人归属为空，
    /// 联系人列不能脱离助理列单独存在。
    #[test]
    fn contact_schedules_keep_existing_owners() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.runtime-test");
        fs::create_dir_all(&base).unwrap();
        let home = tempfile::Builder::new()
            .prefix("v0372-schedules-")
            .tempdir_in(base)
            .unwrap();
        let entries = product_manifest();
        let index = entries
            .iter()
            .position(|e| e.key == "contact_schedules")
            .unwrap();
        migrate(home.path(), "0.37.2", &entries[..index]).unwrap();
        let path = home.path().join(DATA_DIRECTORY).join(DATABASE_FILE);
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "INSERT INTO schedules(schedule_id,settings_json) VALUES('s_user','{}');
             INSERT INTO schedules(schedule_id,settings_json,owner_assistant_id)
             VALUES('s_assistant','{}','a1');",
        )
        .unwrap();
        drop(db);
        migrate(home.path(), DATABASE_SCHEMA_VERSION, &entries).unwrap();
        let db = Connection::open(&path).unwrap();
        let contacts: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM schedules WHERE owner_contact_id IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(contacts, 2);
        assert!(
            db.execute(
                "INSERT INTO schedules(schedule_id,settings_json,owner_contact_id)
                 VALUES('s_bad','{}','c1')",
                [],
            )
            .is_err()
        );
    }

    /// 已在思考强度条目上的库继续升级：已有工作区保留，创建者为空。
    #[test]
    fn workspace_creator_is_empty_for_existing_workspaces() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.runtime-test");
        fs::create_dir_all(&base).unwrap();
        let home = tempfile::Builder::new()
            .prefix("v0372-workspaces-")
            .tempdir_in(base)
            .unwrap();
        let entries = product_manifest();
        let index = entries
            .iter()
            .position(|e| e.key == "workspace_creator")
            .unwrap();
        migrate(home.path(), "0.37.2", &entries[..index]).unwrap();
        let path = home.path().join(DATA_DIRECTORY).join(DATABASE_FILE);
        Connection::open(&path)
            .unwrap()
            .execute_batch(
                "INSERT INTO workspaces(workspace_id,label,additional_directories_json,
                     agent_directory,lifecycle,created_at_ms,updated_at_ms,sort_order)
                 VALUES('w1','项目','[]','/agent','active',1,1,1);",
            )
            .unwrap();
        migrate(home.path(), DATABASE_SCHEMA_VERSION, &entries).unwrap();
        let (label, creator): (String, Option<String>) = Connection::open(&path)
            .unwrap()
            .query_row(
                "SELECT label, created_by_assistant_id FROM workspaces WHERE workspace_id='w1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!((label.as_str(), creator), ("项目", None));
    }
}
