//! 启动前的版本链、备份与逐版本事务。调用者先持有 RuntimeInstanceGuard，业务 worker 尚未开放。
//! 数据库目标独立于应用版本；不存在旧版本账本时从 v0.25.1 开始执行。

mod admission;
mod assistant_collaboration;
mod backup;
mod compatibility;
#[cfg(test)]
mod compatibility_tests;
pub(crate) mod config_cleanup;
mod f02_history;
#[cfg(test)]
mod keyed_ledger_tests;
pub(crate) mod layout;
#[cfg(test)]
mod tests;
mod usage_snapshots;
mod v0_25_1;
mod v0_25_2;
mod v0_25_3;
mod v0_26_0;
mod v0_27_0;
mod v0_28_0;
mod v0_28_1;
mod v0_29_0;
mod v0_30_0;
mod v0_31_0;
mod v0_32_0;
mod v0_32_1;
mod v0_32_2;
mod v0_33_0;
mod v0_33_1;
mod v0_33_2;
mod v0_34_0;
#[cfg(test)]
mod v0_34_0_blob_tests;
mod v0_35_0;
mod v0_36_0;
mod v0_37_0;
mod v0_37_1;
mod v0_37_2;

#[cfg(test)]
use std::fs;
use std::{
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use rusqlite::{
    Connection, OpenFlags, TransactionBehavior,
    hooks::{AuthAction, AuthContext, Authorization},
};
use semver::Version;
use thiserror::Error;

use super::{BUSY_TIMEOUT, DATA_DIRECTORY, DATABASE_FILE};

const BASELINE: &str = "0.25.1";
const DATABASE_SCHEMA_VERSION: &str = "0.37.2";
const LEDGER: &str = "CREATE TABLE IF NOT EXISTS schema_migrations (
    version TEXT PRIMARY KEY NOT NULL,
    applied_at_ms INTEGER NOT NULL CHECK(typeof(applied_at_ms) = 'integer' AND applied_at_ms >= 0)
)";

type Result<T> = std::result::Result<T, MigrationError>;

#[derive(Debug, Error)]
pub(crate) enum MigrationError {
    #[error("database migration manifest is invalid")]
    InvalidManifest,
    #[error("database migration ledger is invalid")]
    InvalidLedger,
    #[error("database is newer than this software; upgrade the software")]
    NewerDatabase,
    #[error("Host software is below the database minimum compatible version")]
    HostTooOld,
    #[error("database compatibility metadata is invalid")]
    InvalidCompatibility,
    #[error("database journal state cannot be inspected without possible writes")]
    UnsafeJournal,
    #[error("database changed during admission")]
    DatabaseChanged,
    #[error("database backup verification failed")]
    BackupMismatch,
    #[error("database backup could not be completed and verified")]
    BackupFailed {
        #[source]
        source: Box<MigrationError>,
    },
    #[error("database path is not a regular file")]
    InvalidPath,
    #[error("database integrity verification failed")]
    Integrity,
    #[error("history migration source is inconsistent: {0}")]
    HistorySource(&'static str),
    #[error("database migration I/O failed")]
    Io(#[from] std::io::Error),
    #[error("database migration SQL failed")]
    Sql(#[from] rusqlite::Error),
    #[error("database migration storage preparation failed")]
    Store(#[from] assistant_runtime::StoreError),
    #[error("database migration directory preparation failed")]
    Directory(#[from] crate::config_source::RuntimeHomeError),
    #[error("database migration metadata encoding failed")]
    Json(#[from] serde_json::Error),
    #[error("database migration failed at version {version}")]
    VersionFailed {
        version: String,
        backup: Option<PathBuf>,
        #[source]
        source: Box<MigrationError>,
    },
}

/// 只允许编译进二进制的入口；apply 拥有结构分支，事务与账本始终由执行器所有。
/// validate 必须核对本版本的目标投影、保留数据与业务字段，不得在其中修补异常。
#[derive(Clone, Copy)]
struct Migration {
    /// 同一发布版本内编译期确定的有序身份，原版本入口固定为 release。
    key: &'static str,
    version: &'static str,
    /// None 仅用于引入兼容表之前的历史基线；后续版本显式声明且不得下降。
    min_compatible_host_version: Option<&'static str>,
    /// 仅用于必须重建被外键引用表的已核实版本；控制器负责临时切换 enforcement。
    rebuilds_referenced_tables: bool,
    /// 无账本的既有文件必须先识别已知旧结构；新建空库不走此入口。
    validate_source: fn(&Connection) -> Result<()>,
    apply: fn(&Connection) -> Result<()>,
    validate: fn(&Connection) -> Result<()>,
}

#[derive(Debug)]
struct MigrationReport {
    applied: Vec<String>,
    backup: Option<PathBuf>,
    #[cfg(test)]
    new_database: bool,
}

// 启动与布局迁移共用版本链，避免新入口遗漏于只读准入/目标投影。
fn manifest() -> [Migration; 12] {
    [
        v0_25_1::entry(),
        v0_25_2::entry(),
        v0_25_3::entry(),
        v0_26_0::entry(),
        v0_27_0::entry(),
        v0_28_0::entry(),
        v0_28_1::entry(),
        v0_29_0::entry(),
        v0_30_0::entry(),
        v0_31_0::entry(),
        v0_32_0::entry(),
        v0_32_1::entry(),
    ]
}

fn product_manifest() -> Vec<Migration> {
    let mut entries = manifest().to_vec();
    entries.push(f02_history::entry());
    entries.push(f02_history::queue_claim_entry());
    entries.push(usage_snapshots::entry());
    entries.push(v0_32_2::entry());
    entries.push(v0_33_0::entry());
    entries.push(v0_33_0::model_sources_entry());
    entries.push(v0_33_0::message_cards_entry());
    entries.push(v0_33_1::entry());
    entries.push(v0_33_1::sidebar_order::entry());
    entries.push(v0_33_2::entry());
    entries.push(v0_33_2::executions_entry());
    entries.push(v0_33_2::scheduled_sessions_entry());
    entries.push(v0_33_2::schedule_delivery_entry());
    entries.push(v0_33_2::controller_settings::entry());
    entries.push(v0_34_0::entry());
    entries.push(v0_34_0::chat_entry());
    entries.push(assistant_collaboration::entry());
    entries.push(v0_34_0::chat_parts_entry());
    entries.push(v0_34_0::assistant_schedules_entry());
    entries.push(v0_35_0::entry());
    entries.push(v0_35_0::channel_platforms_entry());
    entries.push(v0_36_0::entry());
    entries.push(v0_36_0::assistant_settings_entry());
    entries.push(v0_36_0::assistant_memory_entry());
    entries.push(v0_36_0::assistant_matters_entry());
    entries.push(v0_36_0::assistant_groups_entry());
    entries.push(v0_36_0::assistant_group_files_entry());
    entries.push(v0_36_0::assistant_groups_v2_entry());
    entries.push(v0_37_0::entry());
    entries.push(v0_37_1::entry());
    entries.push(v0_37_2::entry());
    entries.push(v0_37_2::contact_schedules_entry());
    entries.push(v0_37_2::subscriptions_entry());
    entries.push(v0_37_2::assistant_reasoning_entry());
    entries.push(v0_37_2::workspace_creator_entry());
    entries
}

/// 唯一生产 manifest。仅数据库事实变化时推进目标版本；应用协议升级不写入账本。
pub(super) fn align(
    home: &Path,
    progress: impl FnMut(super::DatabaseStartupProgress),
) -> Result<()> {
    let report =
        migrate_with_progress(home, DATABASE_SCHEMA_VERSION, &product_manifest(), progress)?;
    // 只有整轮迁移及目标校验成功才释放本轮恢复副本；失败经上方 ? 返回并保留现场。
    // 清理不扫描旧备份，也不能将清理失败误报为已提交数据库的迁移失败。
    if let Some(directory) = report.backup
        && let Err(error) = backup::remove_after_upgrade(home, &directory)
    {
        eprintln!("event=database_upgrade_backup_cleanup_failed error={error}");
    }
    Ok(())
}

/// 只映射脱敏诊断；底层 SQLite、路径和 SQL 不进入协议。
pub(crate) fn startup_error(
    error: &assistant_runtime::StoreError,
) -> assistant_protocol::RuntimeHostStartupError {
    use assistant_protocol::RuntimeHostStartupError::*;
    use std::error::Error;
    match error
        .source()
        .and_then(|error| error.downcast_ref::<MigrationError>())
    {
        Some(MigrationError::NewerDatabase) => DatabaseNewer,
        Some(MigrationError::HostTooOld) => DatabaseHostTooOld,
        Some(MigrationError::UnsafeJournal) => DatabaseUnsafeJournal,
        Some(MigrationError::BackupMismatch | MigrationError::BackupFailed { .. }) => BackupFailed,
        Some(
            MigrationError::VersionFailed { .. }
            | MigrationError::InvalidManifest
            | MigrationError::InvalidLedger,
        ) => MigrationFailed,
        _ => DatabaseUnavailable,
    }
}

/// 版本与 manifest 均由 Host 编译产物指定，不能接受客户端提供的目标或 SQL。
/// 测试显式传入目标；正式调用点使用编译期数据库目标。
/// 每次打开只处理未完成前缀，失败保留前序已提交版本与独立备份，不自动还原或继续写入。
#[cfg(test)]
fn migrate(home: &Path, target: &str, manifest: &[Migration]) -> Result<MigrationReport> {
    migrate_with_progress(home, target, manifest, |_| {})
}

fn migrate_with_progress(
    home: &Path,
    target: &str,
    manifest: &[Migration],
    progress: impl FnMut(super::DatabaseStartupProgress),
) -> Result<MigrationReport> {
    migrate_layout_with_progress(home, target, manifest, progress, None)
}

fn migrate_layout_with_progress(
    home: &Path,
    target: &str,
    manifest: &[Migration],
    mut progress: impl FnMut(super::DatabaseStartupProgress),
    relocation: Option<&crate::host_layout::paths::Relocation>,
) -> Result<MigrationReport> {
    use assistant_protocol::RuntimeHostStartupStage::*;
    let mut current = super::DatabaseStartupProgress {
        progress: None,
        stage: DatabaseCheck,
        database_version: None,
        min_compatible_host_version: None,
    };
    progress(current.clone());
    let versions = validate_manifest(target, manifest)?;
    let path = home.join(DATA_DIRECTORY).join(DATABASE_FILE);
    let target_version = parse_version(target)?;
    if admission::recover_rollback_journal(&path)? {
        eprintln!("runtime-host: recovered interrupted database journal before admission");
    }
    let existing = admission::ExistingDatabase::inspect(&path)?;
    let existed = existing.is_some();
    if let Some(existing) = &existing {
        let sqlite_path = admission::sqlite_path(&path)?;
        existing.check_unchanged(&sqlite_path)?;
        let mut reader = Connection::open_with_flags(
            &sqlite_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        reader.busy_timeout(BUSY_TIMEOUT)?;
        let snapshot = reader.transaction()?;
        let minimum = compatibility::read(&snapshot)?;
        current.min_compatible_host_version = minimum.as_ref().map(ToString::to_string);
        progress(current.clone());
        compatibility::admit(minimum.as_ref(), &target_version)?;
        let completed = inspect_state(&snapshot, &versions, manifest, minimum.as_ref(), false)?;
        current.database_version = completed
            .checked_sub(1)
            .map(|index| versions[index].to_string());
        progress(current.clone());
        backup::check_integrity(&snapshot)?;
        snapshot.commit()?;
        reader.close().map_err(|(_, error)| error)?;
        existing.check_unchanged(&path)?;
    }
    if !existed {
        crate::config_source::prepare_private_directory(
            path.parent().ok_or(MigrationError::InvalidPath)?,
        )?;
        super::create_new_private_file(&path)?;
    }
    // 既有文件不使用 CREATE；打不开绝不被解释为新库。不在备份前修改 journal 模式或 schema。
    let sqlite_path = admission::sqlite_path(&path)?;
    let mut connection = Connection::open_with_flags(
        &sqlite_path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    if let Some(existing) = &existing {
        existing.check_unchanged(&path)?;
        existing.check_unchanged(&sqlite_path)?;
    }
    connection.busy_timeout(BUSY_TIMEOUT)?;
    connection.pragma_update(None, "foreign_keys", true)?;
    // 在写连接事务内再验账本和下限；只读快照不能充当后续写入授权。
    let snapshot = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let minimum = compatibility::read(&snapshot)?;
    compatibility::admit(minimum.as_ref(), &target_version)?;
    let completed = inspect_state(&snapshot, &versions, manifest, minimum.as_ref(), !existed)?;
    snapshot.commit()?;
    current.database_version = completed
        .checked_sub(1)
        .map(|index| versions[index].to_string());
    if current.database_version.is_some() {
        progress(current.clone());
    }
    let mut report = MigrationReport {
        applied: vec![],
        backup: None,
        #[cfg(test)]
        new_database: !existed,
    };
    backup::check_integrity(&connection)?;
    if completed == manifest.len() {
        // 已对齐仍核验当前投影，但不重跑 DDL 或重复生成备份。
        if let Some(last) = manifest.last() {
            validate_read_only(&connection, last.validate)?;
        }
        return Ok(report);
    }
    if existed && relocation.is_none() {
        // 独立读事务冻结源数据，Backup API 和逐表精确核验都观察同一快照。
        current.stage = DatabaseBackup;
        progress(current.clone());
        let snapshot = connection.transaction()?;
        report.backup = Some(
            backup::create_with_progress(&snapshot, home, &path, target, |stage, detail| {
                current.stage = stage;
                current.progress = detail;
                progress(current.clone());
            })
            .map_err(|source| MigrationError::BackupFailed {
                source: Box::new(source),
            })?,
        );
        snapshot.commit()?;
    }
    for (index, migration) in manifest.iter().enumerate().skip(completed) {
        current.stage = DatabaseMigration;
        current.progress = Some(assistant_protocol::RuntimeHostStartupProgress {
            completed: (index - completed) as u64,
            total: (manifest.len() - completed) as u64,
        });
        progress(current.clone());
        let prepared = if migration.key == f02_history::KEY
            || (migration.version == "0.33.1" && migration.key == v0_33_1::KEY)
        {
            let history_progress = |done, total| {
                current.stage = HistoryMigration;
                current.progress = Some(assistant_protocol::RuntimeHostStartupProgress {
                    completed: done,
                    total,
                });
                progress(current.clone());
            };
            let (returned, prepared) = if migration.key == f02_history::KEY {
                f02_history::prepare_with_progress(connection, home, history_progress)
            } else {
                v0_33_1::prepare_with_progress(connection, home, history_progress)
            }
            .map_err(|source| MigrationError::VersionFailed {
                version: migration.version.into(),
                backup: report.backup.clone(),
                source: Box::new(source),
            })?;
            connection = returned;
            Some(prepared)
        } else {
            None
        };
        current.stage = DatabaseMigration;
        current.progress = Some(assistant_protocol::RuntimeHostStartupProgress {
            completed: (index - completed) as u64,
            total: (manifest.len() - completed) as u64,
        });
        progress(current.clone());
        apply_version(
            &mut connection,
            migration,
            &versions,
            manifest,
            index,
            relocation,
            prepared.as_ref(),
        )
        .map_err(|source| MigrationError::VersionFailed {
            version: migration.version.into(),
            backup: report.backup.clone(),
            source: Box::new(source),
        })?;
        if (migration.version == "0.33.1" && migration.key == v0_33_1::KEY)
            && let Some(prepared) = &prepared
        {
            let verify = || -> Result<()> {
                let mut reader = Connection::open_with_flags(
                    &sqlite_path,
                    OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
                )?;
                let snapshot = reader.transaction()?;
                let minimum = compatibility::read(&snapshot)?;
                if inspect_state(&snapshot, &versions, manifest, minimum.as_ref(), false)?
                    != index + 1
                {
                    return Err(MigrationError::InvalidLedger);
                }
                prepared.verify_published(&snapshot)?;
                snapshot.commit()?;
                Ok(())
            };
            verify().map_err(|source| MigrationError::VersionFailed {
                version: migration.version.into(),
                backup: report.backup.clone(),
                source: Box::new(source),
            })?;
            prepared.remove_upgraded_sources();
        }
        report.applied.push(migration.version.into());
        current.progress = Some(assistant_protocol::RuntimeHostStartupProgress {
            completed: (index - completed + 1) as u64,
            total: (manifest.len() - completed) as u64,
        });
        current.database_version = Some(migration.version.into());
        current.min_compatible_host_version =
            migration.min_compatible_host_version.map(str::to_owned);
        progress(current.clone());
    }
    Ok(report)
}

fn validate_manifest(target: &str, manifest: &[Migration]) -> Result<Vec<Version>> {
    let target = parse_version(target).map_err(|_| MigrationError::InvalidManifest)?;
    let versions = manifest
        .iter()
        .map(|entry| parse_version(entry.version).map_err(|_| MigrationError::InvalidManifest))
        .collect::<Result<Vec<_>>>()?;
    if manifest.first().map(|entry| entry.version) != Some(BASELINE)
        || versions.last() != Some(&target)
        || versions.windows(2).any(|pair| pair[0] > pair[1])
    {
        return Err(MigrationError::InvalidManifest);
    }
    let mut previous = None;
    let mut identities = std::collections::BTreeSet::new();
    for (index, entry) in manifest.iter().enumerate() {
        if entry.key.is_empty()
            || !entry
                .key
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
            || !identities.insert((entry.version, entry.key))
            || ((index == 0 || versions[index] != versions[index - 1]) && entry.key != "release")
        {
            return Err(MigrationError::InvalidManifest);
        }
        let minimum = entry
            .min_compatible_host_version
            .map(parse_version)
            .transpose()
            .map_err(|_| MigrationError::InvalidManifest)?;
        if (index > 0 && minimum.is_none())
            || minimum
                .as_ref()
                .is_some_and(|minimum| minimum > &versions[index])
            || minimum < previous
        {
            return Err(MigrationError::InvalidManifest);
        }
        previous = minimum;
    }
    Ok(versions)
}

fn parse_version(raw: &str) -> Result<Version> {
    let [major, minor, patch] =
        assistant_protocol::parse_software_version(raw).ok_or(MigrationError::InvalidLedger)?;
    Ok(Version::new(major.into(), minor.into(), patch.into()))
}

/// 调用者持有 SQLite 快照；本函数不修补结构，也不把任意无账本库解释为历史版本。
fn inspect_state(
    connection: &Connection,
    versions: &[Version],
    manifest: &[Migration],
    minimum: Option<&Version>,
    new_database: bool,
) -> Result<usize> {
    let completed = completed_prefix(connection, versions, manifest)?;
    compatibility::validate_committed(minimum, manifest, completed)?;
    if completed > 0 {
        validate_read_only(connection, manifest[completed - 1].validate)?;
    } else if !new_database {
        validate_read_only(connection, manifest[0].validate_source)?;
    }
    Ok(completed)
}

fn completed_prefix(
    connection: &Connection,
    versions: &[Version],
    manifest: &[Migration],
) -> Result<usize> {
    let exists: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name = 'schema_migrations')",
        [],
        |row| row.get(0),
    )?;
    if !exists {
        return Ok(0);
    }
    let keyed = ledger_is_keyed(connection)?;
    let mut applied = vec![];
    let sql = if keyed {
        "SELECT version, migration_key, applied_at_ms FROM schema_migrations"
    } else {
        "SELECT version, 'release', applied_at_ms FROM schema_migrations"
    };
    let mut statement = connection.prepare(sql)?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let version = parse_version(&row.get::<_, String>(0)?)?;
        let key: String = row.get(1)?;
        if row.get::<_, i64>(2)? < 0 {
            return Err(MigrationError::InvalidLedger);
        }
        if versions.last().is_some_and(|target| &version > target) {
            return Err(MigrationError::NewerDatabase);
        }
        let position = manifest
            .iter()
            .zip(versions)
            .position(|(entry, candidate)| candidate == &version && entry.key == key)
            .ok_or(MigrationError::InvalidLedger)?;
        applied.push(position);
    }
    // 相同版本的 key 按编译 manifest 定义顺序，不以字符串排序或数据库返回顺序推断。
    applied.sort_unstable();
    if applied.iter().copied().ne(0..applied.len()) {
        return Err(MigrationError::InvalidLedger);
    }
    Ok(applied.len())
}

fn ledger_is_keyed(connection: &Connection) -> Result<bool> {
    let columns: Vec<(String, String, i64)> = connection
        .prepare("SELECT name, type, pk FROM pragma_table_info('schema_migrations')")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    if columns
        == [
            ("version".into(), "TEXT".into(), 1),
            ("applied_at_ms".into(), "INTEGER".into(), 0),
        ]
    {
        return Ok(false);
    }
    if columns
        == [
            ("version".into(), "TEXT".into(), 1),
            ("migration_key".into(), "TEXT".into(), 2),
            ("applied_at_ms".into(), "INTEGER".into(), 0),
        ]
    {
        return Ok(true);
    }
    Err(MigrationError::InvalidLedger)
}

/// 与追加迁移的业务切换同一事务执行；失败时恢复旧表及原始时间，不先发布新账本。
fn prepare_ledger(connection: &Connection, migration: &Migration) -> Result<()> {
    connection.execute_batch(LEDGER)?;
    if migration.key != "release" && !ledger_is_keyed(connection)? {
        connection.execute_batch(
            "CREATE TABLE schema_migrations_keyed (
                version TEXT NOT NULL,
                migration_key TEXT NOT NULL,
                applied_at_ms INTEGER NOT NULL CHECK(typeof(applied_at_ms)='integer' AND applied_at_ms>=0),
                PRIMARY KEY(version, migration_key)
            );
            INSERT INTO schema_migrations_keyed(version,migration_key,applied_at_ms)
                SELECT version,'release',applied_at_ms FROM schema_migrations;
            DROP TABLE schema_migrations;
            ALTER TABLE schema_migrations_keyed RENAME TO schema_migrations;"
        )?;
    }
    Ok(())
}

/// 事务锁内重新检查账本，避免使用锁外快照执行已完成或跳过的迁移。
/// SQL/校验期间 authorizer 禁止事务控制、危险 PRAGMA 与直接改账本；移除钩子后执行唯一记账点。
fn apply_version(
    connection: &mut Connection,
    migration: &Migration,
    versions: &[Version],
    manifest: &[Migration],
    expected: usize,
    relocation: Option<&crate::host_layout::paths::Relocation>,
    history: Option<&f02_history::Prepared>,
) -> Result<()> {
    if (migration.version == "0.33.1" && migration.key == v0_33_1::KEY) && history.is_none() {
        return Err(MigrationError::Integrity);
    }
    if migration.rebuilds_referenced_tables {
        connection.pragma_update(None, "foreign_keys", false)?;
        let enabled: bool =
            connection.pragma_query_value(None, "foreign_keys", |row| row.get(0))?;
        if enabled {
            return Err(MigrationError::Integrity);
        }
    }

    let outcome = (|| -> Result<()> {
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if completed_prefix(&transaction, versions, manifest)? != expected {
            return Err(MigrationError::InvalidLedger);
        }
        let minimum = compatibility::read(&transaction)?;
        compatibility::admit(
            minimum.as_ref(),
            versions.last().ok_or(MigrationError::InvalidManifest)?,
        )?;
        compatibility::validate_committed(minimum.as_ref(), manifest, expected)?;
        if let Some(history) = history {
            history.verify(&transaction)?;
        }
        prepare_ledger(&transaction, migration)?;
        transaction.authorizer(Some(migration_authorizer))?;
        let outcome = (|| {
            if let Some(history) = history {
                history.switch(&transaction)?;
                if migration.version == "0.33.1" && migration.key == v0_33_1::KEY {
                    history.rekey_recall_generations(&transaction)?;
                }
            }
            (migration.apply)(&transaction)?;
            if let Some(history) = history {
                history.bind_materialization_inputs(&transaction)?;
            }
            if migration.version == "0.27.0"
                && let Some(paths) = relocation
            {
                v0_27_0::relocate(&transaction, paths)?;
            }
            Ok(())
        })();
        transaction.authorizer(None::<fn(AuthContext<'_>) -> Authorization>)?;
        // 显式回滚当前版本，避免把失败版本当作成功；后继入口不会得到执行机会。
        if let Err(error) = outcome {
            transaction.rollback()?;
            return Err(error);
        }
        validate_read_only(&transaction, migration.validate)?;
        compatibility::record(&transaction, migration.min_compatible_host_version)?;
        backup::check_integrity(&transaction)?;
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|d| i64::try_from(d.as_millis()).ok())
            .ok_or(MigrationError::InvalidLedger)?;
        if ledger_is_keyed(&transaction)? {
            transaction.execute(
                "INSERT INTO schema_migrations(version,migration_key,applied_at_ms) VALUES (?1,?2,?3)",
                rusqlite::params![migration.version, migration.key, timestamp],
            )?;
        } else {
            transaction.execute(
                "INSERT INTO schema_migrations(version, applied_at_ms) VALUES (?1, ?2)",
                rusqlite::params![migration.version, timestamp],
            )?;
        }
        if completed_prefix(&transaction, versions, manifest)? != expected + 1 {
            return Err(MigrationError::InvalidLedger);
        }
        compatibility::validate_committed(
            compatibility::read(&transaction)?.as_ref(),
            manifest,
            expected + 1,
        )?;
        transaction.commit()?;
        Ok(())
    })();

    if migration.rebuilds_referenced_tables {
        connection.pragma_update(None, "foreign_keys", true)?;
        let enabled: bool =
            connection.pragma_query_value(None, "foreign_keys", |row| row.get(0))?;
        if !enabled {
            return Err(MigrationError::Integrity);
        }
    }
    outcome
}

fn migration_authorizer(context: AuthContext<'_>) -> Authorization {
    use AuthAction::*;
    match context.action {
        Transaction { .. } | Savepoint { .. } | Attach { .. } | Detach { .. } => {
            Authorization::Deny
        }
        Pragma { pragma_name, .. }
            if !matches!(
                pragma_name.to_ascii_lowercase().as_str(),
                "table_info"
                    | "table_xinfo"
                    | "table_list"
                    | "index_list"
                    | "index_info"
                    | "foreign_key_list"
                    | "foreign_key_check"
                    | "integrity_check"
                    | "quick_check"
            ) =>
        {
            Authorization::Deny
        }
        Insert { table_name }
        | Delete { table_name }
        | Update { table_name, .. }
        | DropTable { table_name }
        | AlterTable { table_name, .. }
        | CreateTrigger { table_name, .. }
        | CreateTable { table_name }
        | CreateIndex { table_name, .. }
        | DropIndex { table_name, .. }
            if table_name.eq_ignore_ascii_case("schema_migrations")
                || table_name.eq_ignore_ascii_case("database_compatibility") =>
        {
            Authorization::Deny
        }
        _ => Authorization::Allow,
    }
}

/// 校验阶段只读；失败不执行任何自动修补，调用方的事务随错误回滚。
fn validate_read_only(
    connection: &Connection,
    validate: fn(&Connection) -> Result<()>,
) -> Result<()> {
    connection.pragma_update(None, "query_only", true)?;
    connection.authorizer(Some(migration_authorizer))?;
    let outcome = validate(connection);
    connection.authorizer(None::<fn(AuthContext<'_>) -> Authorization>)?;
    connection.pragma_update(None, "query_only", false)?;
    outcome
}
