//! v0.37.1：助理调试视图。

use super::{Migration, v0_37_0};

/// 通信记录增加送达消息列；旧记录不回填。
pub(super) fn entry() -> Migration {
    Migration {
        key: "release",
        version: "0.37.1",
        // 沿用每个发布阻止回退的约定；旧 Host 不认识新账本条目。
        min_compatible_host_version: Some("0.37.1"),
        rebuilds_referenced_tables: false,
        validate_source: v0_37_0::entry().validate,
        apply: |connection| {
            connection.execute_batch(include_str!("v0_37_1.sql"))?;
            Ok(())
        },
        validate: |connection| {
            (v0_37_0::entry().validate)(connection)?;
            connection
                .prepare("SELECT target_message_id FROM assistant_collab_messages LIMIT 0")?;
            Ok(())
        },
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;

    /// v0.37.0 库升级：已有通信记录保留，送达消息为空。
    #[test]
    fn upgrade_keeps_exchanges_without_target_message() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.runtime-test");
        fs::create_dir_all(&base).unwrap();
        let home = tempfile::Builder::new()
            .prefix("v0371-upgrade-")
            .tempdir_in(base)
            .unwrap();
        let entries = product_manifest();
        let index = entries.iter().position(|e| e.version == "0.37.1").unwrap();
        migrate(home.path(), "0.37.0", &entries[..index]).unwrap();
        let path = home.path().join(DATA_DIRECTORY).join(DATABASE_FILE);
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "INSERT INTO assistant_collab_chains(chain_id) VALUES('chain');
             INSERT INTO assistant_collab_messages VALUES('m1','chain','request','a','b',NULL,'r1','in-1','你好',1);",
        )
        .unwrap();
        drop(db);
        migrate(home.path(), DATABASE_SCHEMA_VERSION, &entries).unwrap();
        let db = Connection::open(&path).unwrap();
        let (summary, target): (String, Option<String>) = db
            .query_row(
                "SELECT summary, target_message_id FROM assistant_collab_messages WHERE message_id='m1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!((summary.as_str(), target), ("你好", None));
    }
}
