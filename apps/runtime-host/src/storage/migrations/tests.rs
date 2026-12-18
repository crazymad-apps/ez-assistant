//! 仅使用 TempDir 创建的 SQLite。版本/目标 SQL 是测试 manifest，不注册为产品发布记录。

#[path = "tests/legacy_schema.rs"]
mod legacy_schema;

use super::*;

#[test]
fn compiled_release_has_complete_migration_manifest() {
    validate_manifest(DATABASE_SCHEMA_VERSION, &product_manifest()).unwrap();
    assert!(
        parse_version(DATABASE_SCHEMA_VERSION).unwrap()
            <= parse_version(env!("CARGO_PKG_VERSION")).unwrap()
    );
}

fn db(home: &Path) -> Connection {
    let path = home.join(DATA_DIRECTORY).join(DATABASE_FILE);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    Connection::open(path).unwrap()
}

#[test]
fn schedule_schema_upgrade_preserves_previous_tables_and_blocks_rollback() {
    let mut home = tempfile::Builder::new()
        .prefix("schedule-upgrade-")
        .tempdir()
        .unwrap();
    if std::env::var_os("EZ_ASSISTANT_KEEP_TEST_FIXTURES").is_some() {
        home.disable_cleanup(true);
    }
    let entries = product_manifest();
    let boundary = entries
        .iter()
        .position(|entry| entry.version == "0.33.2")
        .unwrap();
    let previous = &entries[..boundary];
    migrate(home.path(), "0.33.1", previous).unwrap();
    let source = db(home.path());
    let workspace = home.path().join("data/workspaces/w_old");
    fs::create_dir_all(&workspace).unwrap();
    assert_eq!(source.execute(
        "INSERT INTO workspaces(workspace_id,label,agent_directory,lifecycle,created_at_ms,updated_at_ms,sort_order)
         VALUES('w_old','旧项目',?1,'active',1,1,1024)",
        [workspace.to_str().unwrap()],
    ).unwrap(), 1);
    let before = backup::evidence(&source).unwrap();
    assert!(!before.tables.contains_key("schedules"));
    drop(source);

    let report = migrate(home.path(), "0.33.2", &entries[..boundary + 5]).unwrap();
    assert_eq!(
        report.applied,
        ["0.33.2", "0.33.2", "0.33.2", "0.33.2", "0.33.2"]
    );
    let backup = report.backup.unwrap().join(DATABASE_FILE);
    let saved = Connection::open_with_flags(&backup, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert_eq!(backup::evidence(&saved).unwrap(), before);
    eprintln!("verified isolated migration backup {}", backup.display());
    let target = db(home.path());
    let after = backup::evidence(&target).unwrap();
    let controls = ["schema_migrations", "database_compatibility"];
    for (name, evidence) in &before.tables {
        if !controls.contains(&name.as_str()) {
            assert_eq!(after.tables.get(name), Some(evidence), "{name}");
        }
    }
    assert_eq!(
        target
            .query_row("SELECT COUNT(*) FROM schedules", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
    let added: i64 = target.query_row(
        "SELECT COUNT(*) FROM schema_migrations WHERE version='0.33.2' AND migration_key='release'",
        [], |row| row.get(0),
    ).unwrap();
    assert_eq!(added, 1);
    assert_eq!(
        target
            .query_row("SELECT COUNT(*) FROM database_compatibility", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        compatibility::read(&target).unwrap(),
        Some(parse_version("0.33.2").unwrap())
    );
    drop(target);
    assert!(matches!(
        migrate(home.path(), "0.33.1", previous),
        Err(MigrationError::HostTooOld | MigrationError::NewerDatabase)
    ));
    assert_eq!(backup::evidence(&db(home.path())).unwrap(), after);
}

#[test]
fn schedule_execution_migration_preserves_m0_definitions() {
    let mut home = tempfile::Builder::new()
        .prefix("schedule-m1-upgrade-")
        .tempdir()
        .unwrap();
    if std::env::var_os("EZ_ASSISTANT_KEEP_TEST_FIXTURES").is_some() {
        home.disable_cleanup(true);
    }
    let entries = product_manifest();
    let m0 = &entries[..entries
        .iter()
        .position(|entry| entry.key == "schedule_executions_v1")
        .unwrap()];
    migrate(home.path(), "0.33.2", m0).unwrap();
    let source = db(home.path());
    let settings = r#"{"name":"existing plan","enabled":false,"report_to_controller":true,"rule":{"type":"daily","time":"09:00"},"action":{"type":"script","command":"echo fixture"}}"#;
    assert_eq!(
        source
            .execute(
                "INSERT INTO schedules(schedule_id,settings_json) VALUES('plan',?1)",
                [settings]
            )
            .unwrap(),
        1
    );
    let before = backup::evidence(&source).unwrap();
    assert!(!before.tables.contains_key("schedule_executions"));
    drop(source);

    let m1 = &entries[..m0.len() + 1];
    let report = migrate(home.path(), "0.33.2", m1).unwrap();
    assert_eq!(report.applied, ["0.33.2"]);
    let backup_path = report.backup.unwrap().join(DATABASE_FILE);
    let saved =
        Connection::open_with_flags(&backup_path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert_eq!(backup::evidence(&saved).unwrap(), before);
    eprintln!("verified isolated M0 backup {}", backup_path.display());
    let target = db(home.path());
    let (count, settings_after, next_due): (i64, String, Option<i64>) = target.query_row(
        "SELECT (SELECT COUNT(*) FROM schedules),settings_json,next_due_at_ms FROM schedules WHERE schedule_id='plan'",
        [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).unwrap();
    assert_eq!(
        (count, settings_after.as_str(), next_due),
        (1, settings, None)
    );
    assert_eq!(
        target
            .query_row("SELECT COUNT(*) FROM schedule_executions", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(target.query_row(
        "SELECT COUNT(*) FROM schema_migrations WHERE version='0.33.2' AND migration_key='schedule_executions_v1'",
        [], |row| row.get::<_, i64>(0),
    ).unwrap(), 1);
}

fn validate_old_source(connection: &Connection) -> Result<()> {
    connection.prepare(
        "SELECT session_id, model_key, title, body_generation, message_count FROM sessions LIMIT 0",
    )?;
    Ok(())
}

fn baseline(connection: &Connection) -> Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS sessions (
        session_id TEXT PRIMARY KEY, model_key TEXT NOT NULL, title TEXT NOT NULL,
        body_generation INTEGER NOT NULL, message_count INTEGER NOT NULL
    )",
    )?;
    let before: i64 = connection.query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get(0))?;
    connection.execute_batch(include_str!("tests_model_reference.sql"))?;
    let after: i64 = connection.query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get(0))?;
    if before != after {
        return Err(MigrationError::Integrity);
    }
    Ok(())
}
fn validate_baseline(connection: &Connection) -> Result<()> {
    connection.prepare("SELECT session_id, title, body_generation, message_count, model_provider_instance_id, model_id FROM sessions LIMIT 0")?;
    let old: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('sessions') WHERE name = 'model_key')",
        [],
        |r| r.get(0),
    )?;
    if old {
        return Err(MigrationError::Integrity);
    }
    Ok(())
}
fn first() -> Migration {
    Migration {
        key: "release",
        version: BASELINE,
        min_compatible_host_version: None,
        rebuilds_referenced_tables: false,
        validate_source: validate_old_source,
        apply: baseline,
        validate: validate_baseline,
    }
}
fn empty(_: &Connection) -> Result<()> {
    Ok(())
}
fn next(connection: &Connection) -> Result<()> {
    connection.execute_batch("ALTER TABLE sessions ADD COLUMN extension TEXT")?;
    Ok(())
}
/// 带外键引用的夹具：子表行引用 sessions，后续重建父表只在 enforcement 关闭下成功。
fn referenced(connection: &Connection) -> Result<()> {
    connection.execute_batch(
        "CREATE TABLE session_resources(session_id TEXT PRIMARY KEY REFERENCES sessions(session_id));
         INSERT INTO sessions(session_id, title, body_generation, message_count) VALUES('s-1','保留',2,9);
         INSERT INTO session_resources VALUES('s-1')",
    )?;
    Ok(())
}
fn rebuild_sessions(connection: &Connection) -> Result<()> {
    // 版本回调无权读取或切换 foreign_keys；非白名单 PRAGMA 被 authorizer 拒绝。
    assert!(
        connection
            .pragma_query_value(None, "foreign_keys", |row| row.get::<_, bool>(0))
            .is_err()
    );
    connection.execute_batch(
        "CREATE TABLE sessions_rebuilt(
            session_id TEXT PRIMARY KEY, title TEXT NOT NULL,
            body_generation INTEGER NOT NULL, message_count INTEGER NOT NULL,
            model_provider_instance_id TEXT, model_id TEXT
        );
        INSERT INTO sessions_rebuilt
            SELECT session_id, title, body_generation, message_count,
                   model_provider_instance_id, model_id
            FROM sessions;
        DROP TABLE sessions;
        ALTER TABLE sessions_rebuilt RENAME TO sessions",
    )?;
    Ok(())
}
fn validate_rebuild(connection: &Connection) -> Result<()> {
    let violations: i64 =
        connection.query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| {
            row.get(0)
        })?;
    if violations != 0 {
        return Err(MigrationError::Integrity);
    }
    Ok(())
}
fn broken_rebuild(connection: &Connection) -> Result<()> {
    connection.execute_batch("DROP TABLE sessions; SELECT * FROM intentional_missing")?;
    Ok(())
}
fn rebuild_manifest(
    apply: fn(&Connection) -> Result<()>,
    validate: fn(&Connection) -> Result<()>,
) -> [Migration; 3] {
    [
        first(),
        Migration {
            key: "release",
            version: "0.25.2",
            min_compatible_host_version: Some("0.25.2"),
            rebuilds_referenced_tables: false,
            validate_source: validate_old_source,
            apply: referenced,
            validate: empty,
        },
        Migration {
            key: "release",
            version: "0.25.3",
            min_compatible_host_version: Some("0.25.2"),
            rebuilds_referenced_tables: true,
            validate_source: validate_old_source,
            apply,
            validate,
        },
    ]
}
fn ledger(connection: &Connection) -> Vec<String> {
    connection
        .prepare("SELECT version FROM schema_migrations ORDER BY applied_at_ms, rowid")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}
fn legacy(connection: &Connection) {
    connection.execute_batch("CREATE TABLE sessions(session_id TEXT PRIMARY KEY, model_key TEXT NOT NULL, title TEXT NOT NULL, body_generation INTEGER NOT NULL, message_count INTEGER NOT NULL);
        INSERT INTO sessions VALUES('one','unparseable old key','保留历史',2,9)").unwrap();
}

fn c03_isolated_home() -> tempfile::TempDir {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(".runtime-test");
    fs::create_dir_all(&root).unwrap();
    tempfile::Builder::new()
        .prefix("c03-m0-upgrade-")
        .tempdir_in(root)
        .unwrap()
}

fn c03_manifest() -> [Migration; 6] {
    [
        v0_25_1::entry(),
        v0_25_2::entry(),
        v0_25_3::entry(),
        v0_26_0::entry(),
        v0_27_0::entry(),
        v0_28_0::entry(),
    ]
}

#[test]
fn c03_upgrade_from_old_version_preserves_rows_and_verifies_backup() {
    let home = c03_isolated_home();
    let manifest = c03_manifest();
    migrate(home.path(), "0.27.0", &manifest[..5]).unwrap();
    let connection = db(home.path());
    connection
        .execute(
            "INSERT INTO workspaces (workspace_id,label,user_directory,additional_directories_json,
          agent_directory,lifecycle,created_at_ms,updated_at_ms)
         VALUES('w-before','Before','/c03-before','[]','/c03-agent','active',1,1)",
            [],
        )
        .unwrap();
    drop(connection);
    let report = migrate(home.path(), "0.28.0", &manifest).unwrap();
    assert_eq!(report.applied, ["0.28.0"]);
    let backup = report.backup.expect("independent upgrade backup");
    let backed = Connection::open_with_flags(
        backup.join("runtime.sqlite3"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    assert_eq!(
        backed
            .query_row("SELECT COUNT(*) FROM workspaces", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(ledger(&backed).last().map(String::as_str), Some("0.27.0"));
    let upgraded = db(home.path());
    assert_eq!(
        upgraded
            .query_row("SELECT COUNT(*) FROM workspaces", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        upgraded
            .query_row("SELECT COUNT(*) FROM plugins", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        upgraded
            .query_row("SELECT COUNT(*) FROM plugin_operations", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(ledger(&upgraded).last().map(String::as_str), Some("0.28.0"));
}

#[test]
fn c03_failed_upgrade_retains_previous_schema_and_verified_backup() {
    let home = c03_isolated_home();
    let manifest = c03_manifest();
    migrate(home.path(), "0.27.0", &manifest[..5]).unwrap();
    let connection = db(home.path());
    connection
        .execute_batch(
            "CREATE TABLE plugins (sentinel TEXT NOT NULL); INSERT INTO plugins VALUES('kept')",
        )
        .unwrap();
    drop(connection);
    let error = migrate(home.path(), "0.28.0", &manifest).unwrap_err();
    let MigrationError::VersionFailed {
        version,
        backup: Some(backup),
        ..
    } = error
    else {
        panic!("version failure with independent backup expected");
    };
    assert_eq!(version, "0.28.0");
    let backed = Connection::open_with_flags(
        backup.join("runtime.sqlite3"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    assert_eq!(
        backed
            .query_row("SELECT COUNT(*) FROM plugins", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
    let current = db(home.path());
    assert_eq!(
        current
            .query_row("SELECT sentinel FROM plugins", [], |row| row
                .get::<_, String>(0))
            .unwrap(),
        "kept"
    );
    assert_eq!(ledger(&current).last().map(String::as_str), Some("0.27.0"));
    assert_eq!(current.query_row("SELECT COUNT(*) FROM pragma_table_info('workspaces') WHERE name='user_directory' AND \"notnull\"=1", [], |row| row.get::<_, i64>(0)).unwrap(), 1);
}

#[test]
fn new_database_and_repeated_start_only_apply_once() {
    let home = tempfile::tempdir().unwrap();
    let result = migrate(home.path(), BASELINE, &[first()]).unwrap();
    assert!(result.new_database);
    assert!(result.backup.is_none());
    assert_eq!(result.applied, [BASELINE]);
    let connection = db(home.path());
    assert_eq!(ledger(&connection), [BASELINE]);
    connection
        .execute("INSERT INTO providers VALUES ('p')", [])
        .unwrap();
    let again = migrate(home.path(), BASELINE, &[first()]).unwrap();
    assert!(again.applied.is_empty());
    assert!(again.backup.is_none());
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM providers", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
}

#[test]
fn unversioned_and_empty_ledger_preserve_history_and_verify_independent_backup() {
    for empty_ledger in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let connection = db(home.path());
        legacy(&connection);
        if empty_ledger {
            connection.execute_batch(LEDGER).unwrap();
        }
        fs::write(
            home.path().join("config.toml"),
            "legacy = 'kept only in backup'",
        )
        .unwrap();
        let result = migrate(home.path(), BASELINE, &[first()]).unwrap();
        let backup_path = result.backup.unwrap();
        let backup = Connection::open_with_flags(
            backup_path.join("runtime.sqlite3"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        assert_eq!(
            backup
                .query_row("SELECT model_key FROM sessions", [], |r| r
                    .get::<_, String>(0))
                .unwrap(),
            "unparseable old key"
        );
        assert_eq!(
            connection
                .query_row(
                    "SELECT title, body_generation, message_count, model_id FROM sessions",
                    [],
                    |r| Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, Option<String>>(3)?
                    ))
                )
                .unwrap(),
            ("保留历史".into(), 2, 9, None)
        );
        assert_eq!(
            fs::read(home.path().join("config.toml")).unwrap(),
            fs::read(backup_path.join("config.toml")).unwrap()
        );
        let manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(backup_path.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(manifest["database"]["tables"]["sessions"]["rows"], 1);
        assert_eq!(manifest["external_files_included"], true);
        assert!(
            connection
                .execute("UPDATE sessions SET model_id='orphan'", [])
                .is_err()
        );
    }
}

#[test]
fn legacy_product_schema_keeps_all_session_history_fields_after_upgrade() {
    let home = tempfile::tempdir().unwrap();
    let mut connection = db(home.path());
    legacy_schema::initialize(&mut connection).unwrap();
    connection.execute("INSERT INTO sessions(session_id,title,model_key,system_prompt_json,skill_catalog_json,lifecycle,created_at_ms,updated_at_ms,body_generation,message_count)
        VALUES('s','原会话','old-model','[]','{}','active',1,2,3,4)", []).unwrap();
    let before: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_schema WHERE type='table'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    migrate(home.path(), BASELINE, &[first()]).unwrap();
    assert_eq!(
        connection
            .query_row(
                "SELECT session_id,system_prompt_json,body_generation,message_count FROM sessions",
                [],
                |r| Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?
                ))
            )
            .unwrap(),
        ("s".into(), "[]".into(), 3, 4)
    );
    let after: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_schema WHERE type='table'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(after, before + 3); // 仅账本与两个测试目标表；不是正式 v0.25.1 全量 DDL。
}

#[test]
fn skips_committed_prefix_and_records_explicit_empty_versions_in_semver_order() {
    let home = tempfile::tempdir().unwrap();
    migrate(home.path(), BASELINE, &[first()]).unwrap();
    let manifest = [
        first(),
        Migration {
            key: "release",
            version: "0.25.2",
            min_compatible_host_version: Some("0.25.2"),
            rebuilds_referenced_tables: false,
            validate_source: validate_old_source,
            apply: next,
            validate: empty,
        },
        Migration {
            key: "release",
            version: "0.25.10",
            min_compatible_host_version: Some("0.25.2"),
            rebuilds_referenced_tables: false,
            validate_source: validate_old_source,
            apply: empty,
            validate: empty,
        },
    ];
    let report = migrate(home.path(), "0.25.10", &manifest).unwrap();
    assert_eq!(report.applied, ["0.25.2", "0.25.10"]);
    assert_eq!(ledger(&db(home.path())), [BASELINE, "0.25.2", "0.25.10"]);
}

#[test]
fn failure_rolls_back_current_sql_and_ledger_then_stops_successors() {
    fn fail(c: &Connection) -> Result<()> {
        c.execute_batch("CREATE TABLE partial(id); INSERT INTO missing VALUES(1)")?;
        Ok(())
    }
    let home = tempfile::tempdir().unwrap();
    let manifest = [
        first(),
        Migration {
            key: "release",
            version: "0.25.2",
            min_compatible_host_version: Some("0.25.2"),
            rebuilds_referenced_tables: false,
            validate_source: validate_old_source,
            apply: fail,
            validate: empty,
        },
        Migration {
            key: "release",
            version: "0.25.3",
            min_compatible_host_version: Some("0.25.2"),
            rebuilds_referenced_tables: false,
            validate_source: validate_old_source,
            apply: next,
            validate: empty,
        },
    ];
    let startup = crate::http::StartupStateHandle::new();
    let failed = migrate_with_progress(home.path(), "0.25.3", &manifest, |progress| {
        startup.database_progress(progress)
    });
    assert!(
        matches!(failed, Err(MigrationError::VersionFailed {version,..}) if version == "0.25.2")
    );
    startup.fail(assistant_protocol::RuntimeHostStartupError::MigrationFailed);
    assert_eq!(startup.health().database_version.as_deref(), Some(BASELINE));
    let connection = db(home.path());
    assert_eq!(ledger(&connection), [BASELINE]);
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert!(connection.prepare("SELECT * FROM partial").is_err());
    assert!(
        connection
            .prepare("SELECT extension FROM sessions")
            .is_err()
    );
    // 显式再次启动只运行尚未提交的版本，不重跑会 DROP COLUMN 的基线。
    migrate(
        home.path(),
        "0.25.2",
        &[
            first(),
            Migration {
                key: "release",
                version: "0.25.2",
                min_compatible_host_version: Some("0.25.2"),
                rebuilds_referenced_tables: false,
                validate_source: validate_old_source,
                apply: next,
                validate: empty,
            },
        ],
    )
    .unwrap();
    assert_eq!(ledger(&connection), [BASELINE, "0.25.2"]);
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
}

/// 表重建版本由控制器临时关闭 enforcement；成功提交后控制器重新开启并回读核实。
/// 迁移连接归 migrate 所有，重新开启通过契约证明：未恢复会以 Integrity 失败而不会返回 Ok。
#[test]
fn rebuild_referenced_tables_preserves_rows_and_reenables_foreign_keys() {
    let home = tempfile::tempdir().unwrap();
    let report = migrate(
        home.path(),
        "0.25.3",
        &rebuild_manifest(rebuild_sessions, validate_rebuild),
    )
    .unwrap();
    assert_eq!(report.applied, [BASELINE, "0.25.2", "0.25.3"]);
    let connection = db(home.path());
    assert_eq!(ledger(&connection), [BASELINE, "0.25.2", "0.25.3"]);
    assert_eq!(
        connection
            .query_row(
                "SELECT title, body_generation, message_count FROM sessions",
                [],
                |row| Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?
                ))
            )
            .unwrap(),
        ("保留".into(), 2, 9)
    );
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap(),
        0
    );
}

/// 重建版本失败同样重新开启 enforcement：恢复失败会以 Integrity 取代版本错误返回。
#[test]
fn failed_rebuild_rolls_back_and_reenables_foreign_keys() {
    let home = tempfile::tempdir().unwrap();
    let failed = migrate(
        home.path(),
        "0.25.3",
        &rebuild_manifest(broken_rebuild, empty),
    )
    .unwrap_err();
    assert!(
        matches!(failed, MigrationError::VersionFailed { ref version, .. } if version == "0.25.3")
    );
    let connection = db(home.path());
    assert_eq!(ledger(&connection), [BASELINE, "0.25.2"]);
    for table in ["sessions", "session_resources"] {
        assert_eq!(
            connection
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            1
        );
    }
    // 修复后显式再次启动只补失败版本；库不留在关死或半重建状态。
    migrate(
        home.path(),
        "0.25.3",
        &rebuild_manifest(rebuild_sessions, validate_rebuild),
    )
    .unwrap();
    assert_eq!(ledger(&connection), [BASELINE, "0.25.2", "0.25.3"]);
    assert_eq!(
        connection
            .query_row("SELECT title FROM sessions", [], |row| row
                .get::<_, String>(0))
            .unwrap(),
        "保留"
    );
}

#[test]
fn validation_failure_and_illegal_transaction_controls_roll_back_initial_ledger() {
    fn rejected(_: &Connection) -> Result<()> {
        Err(MigrationError::Integrity)
    }
    fn commit(c: &Connection) -> Result<()> {
        c.execute_batch("CREATE TABLE partial(id); COMMIT;")?;
        Ok(())
    }
    fn unsafe_pragma(c: &Connection) -> Result<()> {
        c.execute_batch("PRAGMA writable_schema=ON")?;
        Ok(())
    }
    fn forged_ledger(c: &Connection) -> Result<()> {
        c.execute_batch("INSERT INTO schema_migrations VALUES('0.25.1',0)")?;
        Ok(())
    }
    for (apply, validate) in [
        (
            baseline as fn(&Connection) -> Result<()>,
            rejected as fn(&Connection) -> Result<()>,
        ),
        (commit, empty),
        (unsafe_pragma, empty),
        (forged_ledger, empty),
    ] {
        let home = tempfile::tempdir().unwrap();
        assert!(
            migrate(
                home.path(),
                BASELINE,
                &[Migration {
                    key: "release",
                    version: BASELINE,
                    min_compatible_host_version: None,
                    rebuilds_referenced_tables: false,
                    validate_source: validate_old_source,
                    apply,
                    validate
                }]
            )
            .is_err()
        );
        let c = db(home.path());
        assert_eq!(
            c.query_row(
                "SELECT COUNT(*) FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
    }
}

#[test]
fn rejects_ledger_gaps_unknown_versions_invalid_values_and_newer_database_before_backup() {
    for (versions, newer) in [
        (vec!["0.25.2"], false),
        (vec!["0.24.9"], false),
        (vec!["v0.25.1"], false),
        (vec!["0.25.1+build"], false),
        (vec!["0.26.0"], true),
    ] {
        let home = tempfile::tempdir().unwrap();
        let c = db(home.path());
        c.execute_batch(LEDGER).unwrap();
        for v in versions {
            c.execute("INSERT INTO schema_migrations VALUES(?1,0)", [v])
                .unwrap();
        }
        let error = migrate(
            home.path(),
            "0.25.2",
            &[
                first(),
                Migration {
                    key: "release",
                    version: "0.25.2",
                    min_compatible_host_version: Some("0.25.2"),
                    rebuilds_referenced_tables: false,
                    validate_source: validate_old_source,
                    apply: empty,
                    validate: empty,
                },
            ],
        )
        .unwrap_err();
        assert_eq!(matches!(error, MigrationError::NewerDatabase), newer);
        assert!(!home.path().join("backups").exists());
        assert!(c.prepare("SELECT * FROM sessions").is_err());
    }
}

#[test]
fn invalid_manifest_is_rejected_without_creating_database() {
    let home = tempfile::tempdir().unwrap();
    for manifest in [
        vec![],
        vec![first(), first()],
        vec![Migration {
            key: "release",
            version: "0.25.2",
            min_compatible_host_version: Some("0.25.2"),
            rebuilds_referenced_tables: false,
            validate_source: validate_old_source,
            apply: empty,
            validate: empty,
        }],
    ] {
        assert!(matches!(
            migrate(home.path(), BASELINE, &manifest),
            Err(MigrationError::InvalidManifest)
        ));
    }
    assert!(migrate(home.path(), "0.25.2", &[first()]).is_err());
    assert!(!home.path().join(DATA_DIRECTORY).exists());
}

#[test]
fn backup_failure_or_corrupt_existing_file_never_creates_ledger_or_changes_source() {
    let home = tempfile::tempdir().unwrap();
    let c = db(home.path());
    legacy(&c);
    fs::write(home.path().join("backups"), "not a directory").unwrap();
    assert!(migrate(home.path(), BASELINE, &[first()]).is_err());
    assert!(c.prepare("SELECT * FROM schema_migrations").is_err());
    assert_eq!(
        c.query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
    let corrupt = tempfile::tempdir().unwrap();
    fs::create_dir(corrupt.path().join(DATA_DIRECTORY)).unwrap();
    let path = corrupt.path().join(DATA_DIRECTORY).join(DATABASE_FILE);
    fs::write(&path, b"not sqlite").unwrap();
    assert!(migrate(corrupt.path(), BASELINE, &[first()]).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"not sqlite");
}

#[test]
fn referenced_old_column_fails_without_partial_schema_changes() {
    let home = tempfile::tempdir().unwrap();
    let c = db(home.path());
    legacy(&c);
    c.execute_batch("CREATE INDEX old_reference ON sessions(model_key)")
        .unwrap();
    let error = migrate(home.path(), BASELINE, &[first()]).unwrap_err();
    assert!(matches!(
        error,
        MigrationError::VersionFailed {
            backup: Some(_),
            ..
        }
    ));
    assert!(c.prepare("SELECT model_key FROM sessions").is_ok());
    assert!(c.prepare("SELECT model_id FROM sessions").is_err());
    assert!(c.prepare("SELECT * FROM schema_migrations").is_err());
}

#[test]
fn wal_is_rejected_without_checkpoint_or_backup() {
    let home = tempfile::tempdir().unwrap();
    let c = db(home.path());
    c.pragma_update(None, "journal_mode", "WAL").unwrap();
    c.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
    legacy(&c);
    let path = home.path().join(DATA_DIRECTORY).join(DATABASE_FILE);
    let before = fs::read(&path).unwrap();
    let wal = path.with_file_name(format!("{DATABASE_FILE}-wal"));
    let wal_before = fs::read(&wal).unwrap();
    assert!(matches!(
        migrate(home.path(), BASELINE, &[first()]),
        Err(MigrationError::UnsafeJournal)
    ));
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(fs::read(&wal).unwrap(), wal_before);
    assert!(!home.path().join("backups").exists());
}

#[test]
fn fixed_constraints_remain_enforced_after_upgrade() {
    let home = tempfile::tempdir().unwrap();
    migrate(home.path(), BASELINE, &[first()]).unwrap();
    let c = db(home.path());
    c.pragma_update(None, "foreign_keys", true).unwrap();
    c.execute("INSERT INTO providers VALUES('p')", []).unwrap();
    c.execute(
        "INSERT INTO model_fixed_configs VALUES('p','m',8192,1024)",
        [],
    )
    .unwrap();
    assert!(
        c.execute(
            "INSERT INTO model_fixed_configs VALUES('p','bad',9007199254740991,4294967296)",
            []
        )
        .is_err()
    );
    c.execute("DELETE FROM providers WHERE provider_instance_id='p'", [])
        .unwrap();
    assert_eq!(
        c.query_row("SELECT COUNT(*) FROM model_fixed_configs", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn aligned_version_still_rejects_damaged_projection_without_reapplying_sql() {
    let home = tempfile::tempdir().unwrap();
    migrate(home.path(), BASELINE, &[first()]).unwrap();
    let connection = db(home.path());
    connection
        .execute_batch("ALTER TABLE sessions DROP COLUMN title")
        .unwrap();
    assert!(migrate(home.path(), BASELINE, &[first()]).is_err());
    assert_eq!(ledger(&connection), [BASELINE]);
    assert!(!home.path().join("backups").exists());
}

#[test]
fn validation_cannot_mutate_business_rows_or_ledger() {
    fn mutating(connection: &Connection) -> Result<()> {
        connection.execute("DELETE FROM providers", [])?;
        Ok(())
    }
    fn commits(connection: &Connection) -> Result<()> {
        connection.execute_batch("COMMIT")?;
        Ok(())
    }
    for validate in [mutating as fn(&Connection) -> Result<()>, commits] {
        let home = tempfile::tempdir().unwrap();
        assert!(
            migrate(
                home.path(),
                BASELINE,
                &[Migration {
                    key: "release",
                    version: BASELINE,
                    min_compatible_host_version: None,
                    rebuilds_referenced_tables: false,
                    validate_source: validate_old_source,
                    apply: baseline,
                    validate
                }]
            )
            .is_err()
        );
        let connection = db(home.path());
        assert!(
            connection
                .prepare("SELECT * FROM schema_migrations")
                .is_err()
        );
        assert!(connection.prepare("SELECT * FROM providers").is_err());
    }
}

#[test]
fn ledger_with_missing_middle_release_or_wrong_shape_is_rejected() {
    let home = tempfile::tempdir().unwrap();
    let connection = db(home.path());
    connection.execute_batch(LEDGER).unwrap();
    connection
        .execute_batch("INSERT INTO schema_migrations VALUES ('0.25.1',1),('0.25.3',3)")
        .unwrap();
    let manifest = [
        first(),
        Migration {
            key: "release",
            version: "0.25.2",
            min_compatible_host_version: Some("0.25.2"),
            rebuilds_referenced_tables: false,
            validate_source: validate_old_source,
            apply: empty,
            validate: empty,
        },
        Migration {
            key: "release",
            version: "0.25.3",
            min_compatible_host_version: Some("0.25.2"),
            rebuilds_referenced_tables: false,
            validate_source: validate_old_source,
            apply: empty,
            validate: empty,
        },
    ];
    assert!(matches!(
        migrate(home.path(), "0.25.3", &manifest),
        Err(MigrationError::InvalidLedger)
    ));
    let malformed = tempfile::tempdir().unwrap();
    db(malformed.path()).execute_batch("CREATE TABLE schema_migrations(version TEXT, applied_at_ms INTEGER); INSERT INTO schema_migrations VALUES('0.25.1',0),('0.25.1',0)").unwrap();
    assert!(matches!(
        migrate(malformed.path(), BASELINE, &[first()]),
        Err(MigrationError::InvalidLedger)
    ));
}

#[test]
fn controlled_upgrade_reports_backup_and_failed_sql_without_enabling_runtime() {
    use assistant_protocol::{
        RuntimeHostHealthStatus, RuntimeHostStartupError, RuntimeHostStartupStage,
    };
    let home = tempfile::tempdir().unwrap();
    legacy(&db(home.path()));
    let startup = crate::http::StartupStateHandle::new();
    let mut stages = Vec::new();
    let failing = Migration {
        key: "release",
        version: BASELINE,
        min_compatible_host_version: None,
        rebuilds_referenced_tables: false,
        validate_source: validate_old_source,
        apply: |connection| {
            connection
                .execute_batch("DELETE FROM sessions; SELECT * FROM intentional_missing_table")?;
            Ok(())
        },
        validate: empty,
    };
    let error = migrate_with_progress(home.path(), BASELINE, &[failing], |progress| {
        let stage = progress.stage;
        if stages.last() != Some(&stage) {
            stages.push(stage);
        }
        startup.database_progress(progress);
        assert_eq!(startup.health().status, RuntimeHostHealthStatus::Starting);
        assert_eq!(startup.health().stage, Some(stage));
    })
    .unwrap_err();
    assert!(matches!(error, MigrationError::VersionFailed { .. }));
    startup.fail(RuntimeHostStartupError::MigrationFailed);
    assert_eq!(
        stages,
        vec![
            RuntimeHostStartupStage::DatabaseCheck,
            RuntimeHostStartupStage::DatabaseBackup,
            RuntimeHostStartupStage::HistoryBackup,
            RuntimeHostStartupStage::BackupVerification,
            RuntimeHostStartupStage::DatabaseMigration
        ]
    );
    let MigrationError::VersionFailed {
        backup: Some(directory),
        ..
    } = &error
    else {
        panic!("verified backup expected");
    };
    let backup = Connection::open_with_flags(
        directory.join("runtime.sqlite3"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    assert_eq!(
        backup
            .query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        backup
            .query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "ok"
    );
    let health = startup.health();
    assert!(health.database_version.is_none());
    assert_eq!(health.status, RuntimeHostHealthStatus::Unavailable);
    assert_eq!(health.error, Some(RuntimeHostStartupError::MigrationFailed));
    startup.stage(RuntimeHostStartupStage::Recovery);
    assert_eq!(
        startup.health(),
        health,
        "failed startup cannot silently resume"
    );
    let connection = db(home.path());
    assert_eq!(connection.query_row("SELECT COUNT(*) FROM sessions WHERE session_id='one' AND model_key='unparseable old key' AND title='保留历史' AND message_count=9", [], |row| row.get::<_, i64>(0)).unwrap(), 1);
    assert_eq!(
        connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_schema WHERE name='schema_migrations'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
}

#[test]
fn product_baseline_creates_full_schema_and_removes_legacy_model_fields_atomically() {
    let home = tempfile::tempdir().unwrap();
    let mut connection = db(home.path());
    legacy_schema::initialize(&mut connection).unwrap();
    connection.execute_batch("INSERT INTO sessions(session_id,title,model_key,system_prompt_json,skill_catalog_json,lifecycle,body_generation,message_count,created_at_ms,updated_at_ms) VALUES ('legacy','history','invalid model !','[]','{}','active',1,7,1,2)").unwrap();
    drop(connection);
    let report = migrate(home.path(), BASELINE, &[v0_25_1::entry()]).unwrap();
    assert_eq!(report.applied, vec![BASELINE]);
    let backup = report.backup.unwrap();
    assert!(backup.is_dir());
    let connection = db(home.path());
    assert_eq!(connection.query_row("SELECT COUNT(*) FROM sessions WHERE session_id='legacy' AND title='history' AND message_count=7 AND body_generation=1 AND model_provider_instance_id IS NULL AND model_id IS NULL", [], |r|r.get::<_,i64>(0)).unwrap(),1);
    for table in ["providers", "model_fixed_configs"] {
        assert_eq!(
            connection
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
    assert_eq!(connection.query_row("SELECT COUNT(*) FROM model_settings WHERE singleton_key=1 AND default_model_id IS NULL AND vision_model_id IS NULL",[],|r|r.get::<_,i64>(0)).unwrap(),1);
    assert_eq!(ledger(&connection), vec![BASELINE]);
    assert!(
        connection
            .prepare("SELECT model_key FROM sessions")
            .is_err()
    );
    drop(connection);
    assert!(
        migrate(home.path(), BASELINE, &[v0_25_1::entry()])
            .unwrap()
            .applied
            .is_empty()
    );
    let fresh = tempfile::tempdir().unwrap();
    assert!(
        migrate(fresh.path(), BASELINE, &[v0_25_1::entry()])
            .unwrap()
            .new_database
    );
}

#[test]
fn baseline_discards_legacy_empty_work_plan_once_and_preserves_history() {
    let home = tempfile::tempdir().unwrap();
    let mut connection = db(home.path());
    legacy_schema::initialize(&mut connection).unwrap();
    connection.execute_batch("INSERT INTO sessions(session_id,title,model_key,system_prompt_json,skill_catalog_json,lifecycle,created_at_ms,updated_at_ms,body_generation,message_count)
        VALUES('legacy-plan','保留标题','discarded','[]','{}','archived',1,2,3,4);
        INSERT INTO session_work_plans(session_id,revision,objective,items_json,last_operation_id,updated_at_ms)
        VALUES('legacy-plan',1,'empty','[]','old-operation',1);").unwrap();
    drop(connection);
    let outcome = migrate(home.path(), BASELINE, &[v0_25_1::entry()]).unwrap();
    assert!(outcome.backup.is_some());
    let connection = db(home.path());
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM session_work_plans", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        connection
            .query_row(
                "SELECT title,lifecycle,body_generation,message_count FROM sessions",
                [],
                |r| Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?
                ))
            )
            .unwrap(),
        ("保留标题".into(), "archived".into(), 3, 4)
    );
    assert!(
        migrate(home.path(), BASELINE, &[v0_25_1::entry()])
            .unwrap()
            .applied
            .is_empty()
    );
}

#[test]
fn f04_upgrade_preserves_source_and_has_verified_independent_backup() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.runtime-test");
    fs::create_dir_all(&root).unwrap();
    let home = tempfile::Builder::new()
        .prefix("f04-migration-")
        .tempdir_in(&root)
        .unwrap();
    let mut manifest: Vec<_> = c03_manifest().into_iter().collect();
    migrate(home.path(), "0.28.0", &manifest).unwrap();
    db(home.path()).execute("INSERT INTO workspaces(workspace_id,label,user_directory,additional_directories_json,agent_directory,lifecycle,created_at_ms,updated_at_ms) VALUES('f04-source','F04 source','/fixture','[]','/fixture-agent','active',1,1)",[]).unwrap();
    manifest.push(v0_28_1::entry());
    let report = migrate(home.path(), "0.28.1", &manifest).unwrap();
    assert_eq!(report.applied, ["0.28.1"]);
    let backup = report.backup.unwrap();
    let source = Connection::open_with_flags(
        backup.join("runtime.sqlite3"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let target = db(home.path());
    for connection in [&source, &target] {
        assert_eq!(
            connection
                .query_row("SELECT COUNT(*) FROM workspaces", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            connection
                .query_row(
                    "SELECT label FROM workspaces WHERE workspace_id='f04-source'",
                    [],
                    |r| r.get::<_, String>(0)
                )
                .unwrap(),
            "F04 source"
        );
        assert_eq!(
            connection
                .query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))
                .unwrap(),
            "ok"
        );
    }
    assert_eq!(
        target
            .query_row("SELECT COUNT(*) FROM session_feedback", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        compatibility::read(&target).unwrap(),
        Some(parse_version("0.28.1").unwrap())
    );
    assert_eq!(ledger(&source).last().map(String::as_str), Some("0.28.0"));
    assert!(
        migrate(home.path(), "0.28.1", &manifest)
            .unwrap()
            .applied
            .is_empty()
    );
    assert!(matches!(
        migrate(home.path(), "0.28.0", &manifest[..6]),
        Err(MigrationError::HostTooOld | MigrationError::NewerDatabase)
    ));
    eprintln!(
        "F04 migration verified: source={}, target={}, backup={}, workspaces=1, session_feedback=0",
        backup.join("runtime.sqlite3").display(),
        home.path()
            .join(DATA_DIRECTORY)
            .join(DATABASE_FILE)
            .display(),
        backup.display()
    );
}

/// 正式启动入口的生命周期回归；仅新建无用户数据的隔离 Home。
fn cleanup_home() -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.runtime-test/f02-backup-cleanup-20261022");
    fs::create_dir_all(&base).unwrap();
    tempfile::Builder::new()
        .prefix("upgrade-")
        .tempdir_in(base)
        .unwrap()
}

#[test]
fn product_upgrade_removes_only_its_backup_after_verified_success() {
    use assistant_protocol::RuntimeHostStartupStage;
    let home = cleanup_home();
    let entries = product_manifest();
    // 按发布版本截取旧库，不依赖当前版本追加了多少个 Feature 迁移。
    let boundary = entries
        .iter()
        .position(|entry| entry.version == "0.33.0")
        .unwrap();
    let previous = &entries[..boundary];
    migrate(home.path(), "0.32.2", previous).unwrap();
    let source = db(home.path());
    source.execute_batch("
        INSERT INTO sessions(session_id,title,model_provider_instance_id,model_id,system_prompt_json,skill_catalog_json,lifecycle,body_generation,message_count,created_at_ms,updated_at_ms)
        VALUES ('legacy-managed','legacy managed','managed','shared-model','[]','{}','active',1,0,1,1),
               ('personal','personal','provider-fixture','shared-model','[]','{}','active',1,0,1,1),
               ('following','following',NULL,NULL,'[]','{}','active',1,0,1,1);
        UPDATE model_settings SET vision_provider_instance_id='managed', vision_model_id='image-model'
        WHERE singleton_key=1;
    ").unwrap();
    for id in ["legacy-managed", "personal", "following"] {
        let directory = home.path().join("data/sessions").join(id);
        source.execute("INSERT INTO session_resources(session_id,workspace_id,working_directory,additional_workspace_directories_json,attachment_directory,private_directory,created_at_ms) VALUES(?1,NULL,?2,'[]',?3,?2,1)", rusqlite::params![id,directory.join("private").to_string_lossy(),directory.join("attachments").to_string_lossy()]).unwrap();

        let path = home
            .path()
            .join("data/sessions")
            .join(id)
            .join("conversation.1.jsonl");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let owner = assistant_protocol::ConversationOwner::MainSession {
            session_id: assistant_protocol::SessionId::new(id).unwrap(),
        };
        crate::storage::conversation::write_generation_version(
            &path,
            &owner,
            1,
            crate::storage::conversation::PREVIOUS_HISTORY_VERSION,
            &agent_types::ConversationSnapshot::new(Vec::new()),
            &Default::default(),
        )
        .unwrap();
    }
    // 新排序列不参与原资源字段比较，原有全部列仍须逐值保持。
    let resources = |connection: &Connection| {
        connection.prepare("SELECT session_id,workspace_id,working_directory,additional_workspace_directories_json,attachment_directory,private_directory,created_at_ms FROM session_resources ORDER BY session_id")
            .unwrap().query_map([], |row| {
                (0..7).map(|index| row.get::<_, rusqlite::types::Value>(index))
                    .collect::<rusqlite::Result<Vec<_>>>()
            }).unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap()
    };
    let original_resources = resources(&source);
    let expected = backup::evidence(&source).unwrap();
    let ledger_rows: i64 = source
        .query_row("SELECT COUNT(*) FROM schema_migrations", [], |row| {
            row.get(0)
        })
        .unwrap();
    drop(source);
    let history = home
        .path()
        .join("data/sessions/fixture/conversation.1.jsonl");
    fs::create_dir_all(history.parent().unwrap()).unwrap();
    fs::write(&history, b"unmodified fixture history\n").unwrap();
    let prior = home.path().join("backups/database/upgrade-prior");
    fs::create_dir_all(&prior).unwrap();
    fs::write(prior.join("preserve"), b"earlier backup").unwrap();
    let mut verified = None;
    align(home.path(), |stage| {
        if stage.stage == RuntimeHostStartupStage::DatabaseMigration && verified.is_none() {
            let current = fs::read_dir(home.path().join("backups/database"))
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .find(|path| path != &prior)
                .unwrap();
            let saved = Connection::open_with_flags(
                current.join("runtime.sqlite3"),
                OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .unwrap();
            backup::check_integrity(&saved).unwrap();
            assert_eq!(backup::evidence(&saved).unwrap(), expected);
            assert_eq!(
                saved
                    .query_row("SELECT COUNT(*) FROM schema_migrations", [], |row| row
                        .get::<_, i64>(0))
                    .unwrap(),
                ledger_rows
            );
            assert!(current.join("manifest.json").is_file());
            assert_eq!(
                fs::read(current.join("data/sessions/fixture/conversation.1.jsonl")).unwrap(),
                fs::read(&history).unwrap()
            );
            verified = Some(current);
        }
    })
    .unwrap();
    assert!(
        !verified
            .expect("verified backup existed before migration")
            .exists()
    );
    assert_eq!(
        fs::read_dir(home.path().join("backups/database"))
            .unwrap()
            .count(),
        1
    );
    assert_eq!(fs::read(prior.join("preserve")).unwrap(), b"earlier backup");
    let source = db(home.path());
    backup::check_integrity(&source).unwrap();
    let before_old_host = backup::evidence(&source).unwrap();
    assert!(matches!(
        migrate(
            home.path(),
            "0.33.0",
            &entries[..entries
                .iter()
                .position(|entry| entry.version == "0.33.1")
                .unwrap()]
        ),
        Err(MigrationError::HostTooOld)
    ));
    assert_eq!(backup::evidence(&source).unwrap(), before_old_host);
    let owner = assistant_protocol::ConversationOwner::MainSession {
        session_id: assistant_protocol::SessionId::new("personal").unwrap(),
    };
    let current_body = home
        .path()
        .join("data/sessions/personal/conversation.2.jsonl");
    assert!(crate::storage::conversation::read_document(&current_body, &owner, 2).is_ok());
    assert!(
        crate::storage::conversation::read_document_version(
            &current_body,
            &owner,
            2,
            crate::storage::conversation::PREVIOUS_HISTORY_VERSION
        )
        .is_err()
    );
    assert_eq!(
        source
            .query_row("SELECT COUNT(*) FROM schema_migrations", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        ledger_rows + i64::try_from(entries.len() - boundary).unwrap()
    );
    assert_eq!(
        source
            .query_row(
                "SELECT COUNT(*) FROM schema_migrations WHERE version='0.33.0'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
        3
    );
    let mut actual = backup::evidence(&source).unwrap();
    let mut original = expected;
    for table in [
        "message_cards",
        "schedules",
        "schedule_executions",
        "schedule_deliveries",
        "controller_permission_grants",
        "assistants",
        "assistant_chat_messages",
        "assistant_chat_files",
        "assistant_collab_chains",
        "assistant_collab_messages",
        "assistant_file_imports",
        "assistant_channels",
        "assistant_chat_deliveries",
        "assistant_contacts",
        "assistant_capability_backfill",
        "assistant_matters",
        "assistant_groups",
        "assistant_group_members",
        "assistant_group_messages",
        "assistant_group_files",
        "assistant_memory_requests",
        "assistant_subscriptions",
        "assistant_subscription_events",
    ] {
        actual.tables.remove(table).unwrap();
        assert_eq!(
            source
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            0,
            "{table} must be empty immediately after upgrade"
        );
    }
    actual.tables.remove("controller_prompt").unwrap();
    assert_eq!(
        source
            .query_row("SELECT COUNT(*) FROM controller_prompt", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        1,
    );
    actual.tables.remove("schema_migrations");
    original.tables.remove("schema_migrations");
    actual.tables.remove("database_compatibility");
    original.tables.remove("database_compatibility");
    assert_eq!(
        compatibility::read(&source).unwrap(),
        Some(parse_version(DATABASE_SCHEMA_VERSION).unwrap())
    );
    for (table, expected_count) in [
        ("sessions", 3),
        ("model_settings", 1),
        ("session_resources", 3),
    ] {
        actual.tables.remove(table).unwrap();
        original.tables.remove(table).unwrap();
        assert_eq!(
            source
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            expected_count
        );
    }
    assert_eq!(resources(&source), original_resources);
    let selections = source.prepare("SELECT session_id, model_provider_instance_id, model_id, model_source FROM sessions ORDER BY session_id")
        .unwrap().query_map([], |row| Ok((
            row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?,
            row.get::<_, Option<String>>(2)?, row.get::<_, String>(3)?,
        ))).unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap();
    assert_eq!(
        selections,
        vec![
            ("following".into(), None, None, "local".into()),
            (
                "legacy-managed".into(),
                Some("managed".into()),
                Some("shared-model".into()),
                "organization".into()
            ),
            (
                "personal".into(),
                Some("provider-fixture".into()),
                Some("shared-model".into()),
                "local".into()
            ),
        ]
    );
    assert_eq!(source.query_row("SELECT vision_provider_instance_id, vision_model_id, vision_model_source FROM model_settings WHERE singleton_key=1", [], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?))
    }).unwrap(), ("managed".into(), "image-model".into(), "organization".into()));
    assert_eq!(
        actual.tables, original.tables,
        "existing table rows and fields remain unchanged"
    );
    drop(source);
    assert!(matches!(
        migrate(home.path(), "0.32.2", previous),
        Err(MigrationError::HostTooOld)
    ));
    align(home.path(), |stage| {
        assert_ne!(stage.stage, RuntimeHostStartupStage::DatabaseBackup)
    })
    .unwrap();
    assert_eq!(fs::read(&history).unwrap(), b"unmodified fixture history\n");
    assert_eq!(fs::read(prior.join("preserve")).unwrap(), b"earlier backup");
}

#[test]
fn product_upgrade_failure_preserves_verified_backup_and_source() {
    let home = cleanup_home();
    let entries = product_manifest();
    // 按发布版本截取旧库，不依赖当前版本追加了多少个 Feature 迁移。
    let boundary = entries
        .iter()
        .position(|entry| entry.version == "0.33.0")
        .unwrap();
    let previous = &entries[..boundary];
    migrate(home.path(), "0.32.2", previous).unwrap();
    let source = db(home.path());
    source.execute_batch("CREATE TRIGGER fail_upgrade_fixture BEFORE INSERT ON schema_migrations WHEN NEW.version='0.33.0' BEGIN SELECT RAISE(ABORT,'isolated migration fixture'); END;").unwrap();
    let expected = backup::evidence(&source).unwrap();
    drop(source);
    let error = align(home.path(), |_| {}).unwrap_err();
    let MigrationError::VersionFailed {
        backup: Some(saved),
        ..
    } = error
    else {
        panic!("expected migration failure with backup");
    };
    let backup = Connection::open_with_flags(
        saved.join("runtime.sqlite3"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    backup::check_integrity(&backup).unwrap();
    assert_eq!(backup::evidence(&backup).unwrap(), expected);
    assert!(saved.join("manifest.json").is_file());
    let source = db(home.path());
    assert_eq!(backup::evidence(&source).unwrap(), expected);
    assert_eq!(
        source
            .query_row(
                "SELECT COUNT(*) FROM schema_migrations WHERE version='0.33.0'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
}

#[test]
fn scheduled_session_migration_preserves_m1_execution() {
    let mut home = tempfile::Builder::new()
        .prefix("schedule-m2-upgrade-")
        .tempdir()
        .unwrap();
    if std::env::var_os("EZ_ASSISTANT_KEEP_TEST_FIXTURES").is_some() {
        home.disable_cleanup(true);
        eprintln!("retained M2 migration fixture: {}", home.path().display());
    }
    let entries = product_manifest();
    let m1 = &entries[..entries
        .iter()
        .position(|entry| entry.key == "scheduled_sessions_v1")
        .unwrap()];
    migrate(home.path(), "0.33.2", m1).unwrap();
    let source = db(home.path());
    let settings = r#"{"name":"M1 fixture","enabled":false,"report_to_controller":false,"rule":{"type":"daily","time":"09:00"},"action":{"type":"script","command":"printf fixture"}}"#;
    let result =
        r#"{"exit_code":0,"stdout":"fixture","stderr":"","truncated":false,"reason":null}"#;
    assert_eq!(
        source
            .execute(
                "INSERT INTO schedules(schedule_id,settings_json) VALUES('plan',?1)",
                [settings],
            )
            .unwrap(),
        1
    );
    assert_eq!(source.execute(
        "INSERT INTO schedule_executions(execution_id,schedule_id,request_key,accepted_at_ms,finished_at_ms,status,settings_json,result_json)
         VALUES('execution','plan','request',100,110,'succeeded',?1,?2)",
        [settings,result],
    ).unwrap(), 1);
    let before = backup::evidence(&source).unwrap();
    drop(source);

    let m2 = &entries[..m1.len() + 1];
    let migration = migrate(home.path(), "0.33.2", m2).unwrap();
    assert_eq!(migration.applied, ["0.33.2"]);
    let backup_path = migration.backup.unwrap().join(DATABASE_FILE);
    let saved =
        Connection::open_with_flags(&backup_path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert_eq!(backup::evidence(&saved).unwrap(), before);
    eprintln!("verified isolated M2 backup {}", backup_path.display());
    let target = db(home.path());
    let (count, status, output, session): (i64, String, String, Option<String>) = target
        .query_row(
            "SELECT (SELECT COUNT(*) FROM schedule_executions),status,result_json,session_id
         FROM schedule_executions WHERE execution_id='execution'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(
        (count, status.as_str(), output.as_str(), session),
        (1, "succeeded", result, None)
    );
    assert_eq!(
        target
            .query_row("SELECT COUNT(*) FROM schedules", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(target.query_row("SELECT COUNT(*) FROM schema_migrations WHERE migration_key='scheduled_sessions_v1'",
        [], |row| row.get::<_, i64>(0)).unwrap(), 1);
}

#[test]
fn schedule_delivery_migration_preserves_prior_execution_and_restorable_backup() {
    let mut home = tempfile::Builder::new()
        .prefix("schedule-m3-upgrade-")
        .tempdir()
        .unwrap();
    if std::env::var_os("EZ_ASSISTANT_KEEP_TEST_FIXTURES").is_some() {
        home.disable_cleanup(true);
        eprintln!("retained M3 migration fixture: {}", home.path().display());
    }
    let entries = product_manifest();
    let m2 = &entries[..entries
        .iter()
        .position(|entry| entry.key == "schedule_delivery_v1")
        .unwrap()];
    migrate(home.path(), "0.33.2", m2).unwrap();
    let source = db(home.path());
    let settings = r#"{"name":"M2 fixture","enabled":false,"report_to_controller":false,"rule":{"type":"daily","time":"09:00"},"action":{"type":"script","command":"echo fixture"}}"#;
    let result =
        r#"{"exit_code":0,"stdout":"fixture","stderr":"","truncated":false,"reason":null}"#;
    assert_eq!(
        source
            .execute(
                "INSERT INTO schedules VALUES('fixture',?1,NULL)",
                [settings]
            )
            .unwrap(),
        1
    );
    assert_eq!(source.execute(
        "INSERT INTO schedule_executions(execution_id,schedule_id,request_key,accepted_at_ms,finished_at_ms,status,settings_json,result_json)
         VALUES('prior','fixture','key',100,101,'succeeded',?1,?2)", [settings,result],
    ).unwrap(), 1);
    let before = backup::evidence(&source).unwrap();
    drop(source);

    let upgraded = migrate(home.path(), "0.33.2", &entries[..m2.len() + 1]).unwrap();
    assert_eq!(upgraded.applied, ["0.33.2"]);
    let backup_path = upgraded.backup.unwrap().join(DATABASE_FILE);
    let snapshot =
        Connection::open_with_flags(&backup_path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert_eq!(backup::evidence(&snapshot).unwrap(), before);
    eprintln!("verified isolated M3 backup {}", backup_path.display());

    let target = db(home.path());
    let after: (String, i64, i64, i64, i64) = target.query_row(
        "SELECT result_json,result_finalized,tracks_script_process,cleanup_confirmed,
         (SELECT COUNT(*) FROM schedule_deliveries) FROM schedule_executions WHERE execution_id='prior'",
        [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
    ).unwrap();
    assert_eq!(after, (result.to_owned(), 0, 0, 0, 0));
    assert_eq!(
        target
            .query_row("SELECT COUNT(*) FROM schedule_executions", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
}
