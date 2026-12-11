//! v0.37.0：语音终端接入助理。

use super::{Migration, v0_36_0};

/// 终端归属、托管渠道与终端消息列；已有终端升级后未归属，托管渠道为内置私聊。
pub(super) fn entry() -> Migration {
    Migration {
        key: "release",
        version: "0.37.0",
        // 旧 Host 不认识终端归属，会把归属终端当作 Host 级设备使用。
        min_compatible_host_version: Some("0.37.0"),
        rebuilds_referenced_tables: false,
        validate_source: v0_36_0::assistant_groups_v2_entry().validate,
        apply: |connection| {
            connection.execute_batch(include_str!("v0_37_0.sql"))?;
            Ok(())
        },
        validate: |connection| {
            (v0_36_0::assistant_groups_v2_entry().validate)(connection)?;
            connection.prepare(
                "SELECT d.assistant_id, a.default_channel, m.channel_device_id
                 FROM devices d, assistants a, assistant_chat_messages m LIMIT 0",
            )?;
            Ok(())
        },
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;

    /// v0.36.0 库升级：已配对终端保留且未归属，助理托管渠道为内置私聊。
    #[test]
    fn upgrade_keeps_devices_unassigned() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.runtime-test");
        fs::create_dir_all(&base).unwrap();
        let home = tempfile::Builder::new()
            .prefix("v037-upgrade-")
            .tempdir_in(base)
            .unwrap();
        let entries = product_manifest();
        let index = entries.iter().position(|e| e.version == "0.37.0").unwrap();
        migrate(home.path(), "0.36.0", &entries[..index]).unwrap();
        let path = home.path().join(DATA_DIRECTORY).join(DATABASE_FILE);
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "INSERT INTO assistants(assistant_id,name,specialist_agents_json,capabilities_json,created_at_ms,updated_at_ms)
                VALUES('a','甲','[]','{}',1,1);
             INSERT INTO devices(device_id,display_name,public_key,lifecycle,paired_at_ms,updated_at_ms)
                VALUES('dev_1','客厅',x'01','paired',1,1);",
        )
        .unwrap();
        drop(db);
        migrate(home.path(), DATABASE_SCHEMA_VERSION, &entries).unwrap();
        let db = Connection::open(&path).unwrap();
        let (name, owner): (String, Option<String>) = db
            .query_row(
                "SELECT display_name, assistant_id FROM devices WHERE device_id='dev_1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((name.as_str(), owner), ("客厅", None));
        let channel: Option<String> = db
            .query_row(
                "SELECT default_channel FROM assistants WHERE assistant_id='a'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(channel, None);
    }
}
