//! 在 SQLite 可写连接之前核验文件与日志，拒绝可能触发恢复或 sidecar 写入的输入。
//!
//! 例外是进程中断残留的 rollback journal：它由 [`recover_rollback_journal`] 在准入前交给
//! SQLite 按标准流程处理，处理后仍须通过下面的全部检查（2026-11-30 用户确认）。

use super::{MigrationError, Result};
use rusqlite::{Connection, OpenFlags, TransactionBehavior};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};

/// 进程在写事务中途被终止（断电、强制退出、崩溃）会残留 rollback journal。SQLite 对此有标准
/// 恢复：日志为 hot 时打开即回滚到事务前状态；日志头未同步时它不是 hot，主库未被改动，下一次
/// 写事务会覆盖并删除它。若一律拒绝，Host 每次启动都会失败且用户无法自行处理。
///
/// 这里只处理 DELETE 模式数据库的非空 rollback journal：WAL／SHM、非 DELETE 模式或主库缺失时
/// 不做任何事，交给 [`ExistingDatabase::inspect`] 按原规则拒绝。调用方必须已持有 Host 实例锁，
/// 保证没有其他产品进程同时访问；SQLite 自身的文件锁仍然生效。
///
/// 返回是否执行了恢复。恢复后日志必须消失且完整性检查通过，否则仍返回 `UnsafeJournal`。
pub(super) fn recover_rollback_journal(path: &Path) -> Result<bool> {
    if companion_exists(path, "-wal")? || companion_exists(path, "-shm")? {
        return Ok(false);
    }
    if !nonempty_journal(path)? || !rollback_mode_database(path)? {
        return Ok(false);
    }
    let sqlite_path = sqlite_path(path)?;
    let mut connection = Connection::open_with_flags(
        &sqlite_path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    connection.busy_timeout(super::super::BUSY_TIMEOUT)?;
    // 第一次读取时 SQLite 检测 hot journal 并回滚。
    connection.query_row("PRAGMA schema_version", [], |row| row.get::<_, i64>(0))?;
    if nonempty_journal(path)? {
        // 剩下的是未同步头部的非 hot 日志：写回相同的 user_version，让 SQLite 在一次真实写事务中
        // 覆盖并删除它；不改变任何业务数据。
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version: i64 = transaction.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        transaction.pragma_update(None, "user_version", version)?;
        transaction.commit()?;
    }
    super::backup::check_integrity(&connection)?;
    connection.close().map_err(|(_, error)| error)?;
    if nonempty_journal(path)? {
        return Err(MigrationError::UnsafeJournal);
    }
    Ok(true)
}

fn companion_exists(path: &Path, suffix: &str) -> Result<bool> {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    match fs::symlink_metadata(Path::new(&name)) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn nonempty_journal(path: &Path) -> Result<bool> {
    let mut name = path.as_os_str().to_os_string();
    name.push("-journal");
    match fs::symlink_metadata(Path::new(&name)) {
        Ok(metadata) => Ok(!(metadata.is_file() && metadata.len() == 0)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// 主库是普通文件且文件头为 rollback journal 模式（读写版本均为 1）。
fn rollback_mode_database(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => return Ok(false),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    }
    let mut header = [0; 100];
    let mut options = fs::OpenOptions::new();
    options.read(true);
    crate::platform::apply_read_no_follow(&mut options);
    if options.open(path)?.read_exact(&mut header).is_err() {
        return Ok(false);
    }
    Ok(&header[..16] == b"SQLite format 3\0" && header[18] == 1 && header[19] == 1)
}

/// SQLite NOFOLLOW 会拒绝祖先目录别名（例如 macOS /var），不只拒绝最终文件。
/// data 目录本身仍须为真实目录；只解析其祖先，不解析最终数据库文件，保留 NOFOLLOW 保护。
pub(super) fn sqlite_path(path: &Path) -> Result<PathBuf> {
    let directory = path.parent().ok_or(MigrationError::InvalidPath)?;
    if !fs::symlink_metadata(directory)?.is_dir() {
        return Err(MigrationError::InvalidPath);
    }
    Ok(directory
        .canonicalize()?
        .join(path.file_name().ok_or(MigrationError::InvalidPath)?))
}

/// 只读预检期间保留打开的文件，后续连接前后核对文件身份与内容变更线索。
/// 不建立磁盘锁、注册表或第二份数据状态；产品实例锁由外层 Host 持有。
pub(super) struct ExistingDatabase {
    file: fs::File,
    metadata: fs::Metadata,
}

impl ExistingDatabase {
    /// NotFound 才是新库；目录别名、非普通文件和不能安全只读的日志状态均失败。
    pub(super) fn inspect(path: &Path) -> Result<Option<Self>> {
        if let Some(parent) = path.parent() {
            match fs::symlink_metadata(parent) {
                Ok(metadata) if !metadata.is_dir() => return Err(MigrationError::InvalidPath),
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    return Err(error.into());
                }
                _ => {}
            }
        }
        check_journals(path)?;
        let metadata = match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_file() => metadata,
            Ok(_) => return Err(MigrationError::InvalidPath),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let mut options = fs::OpenOptions::new();
        options.read(true);
        crate::platform::apply_read_no_follow(&mut options);
        let mut file = options.open(path)?;
        if !same_snapshot(&metadata, &file.metadata()?)? {
            return Err(MigrationError::DatabaseChanged);
        }
        let mut header = [0; 100];
        file.read_exact(&mut header)
            .map_err(|_| MigrationError::Integrity)?;
        if &header[..16] != b"SQLite format 3\0" {
            return Err(MigrationError::Integrity);
        }
        if header[18] != 1 || header[19] != 1 {
            return Err(MigrationError::UnsafeJournal);
        }
        let inspected = Self { file, metadata };
        inspected.check_unchanged(path)?;
        Ok(Some(inspected))
    }

    pub(super) fn check_unchanged(&self, path: &Path) -> Result<()> {
        check_journals(path)?;
        if !same_snapshot(&self.metadata, &fs::symlink_metadata(path)?)?
            || !same_snapshot(&self.metadata, &self.file.metadata()?)?
        {
            return Err(MigrationError::DatabaseChanged);
        }
        Ok(())
    }
}

fn same_snapshot(left: &fs::Metadata, right: &fs::Metadata) -> Result<bool> {
    if !crate::platform::same_file_identity(left, right) {
        return Ok(false);
    }
    Ok(right.is_file() && left.len() == right.len() && left.modified()? == right.modified()?)
}

fn check_journals(path: &Path) -> Result<()> {
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut name = path.as_os_str().to_os_string();
        name.push(suffix);
        match fs::symlink_metadata(Path::new(&name)) {
            // 无锁读取不能可靠判断 journal 是否 hot；保守拒绝所有非空 journal。
            Ok(metadata) if suffix == "-journal" && metadata.is_file() && metadata.len() == 0 => {}
            Ok(_) => return Err(MigrationError::UnsafeJournal),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    const ROWS: i64 = 2_000;

    fn seeded(directory: &Path) -> PathBuf {
        let path = directory.join("runtime.sqlite3");
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch("CREATE TABLE t(x INTEGER NOT NULL, pad TEXT NOT NULL);")
            .unwrap();
        connection
            .execute(
                "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?1)
                 INSERT INTO t SELECT i, printf('%0200d', i) FROM n",
                [ROWS],
            )
            .unwrap();
        path
    }

    fn sum(path: &Path) -> i64 {
        Connection::open(path)
            .unwrap()
            .query_row("SELECT SUM(x) FROM t", [], |row| row.get(0))
            .unwrap()
    }

    fn journal(path: &Path) -> PathBuf {
        path.with_file_name("runtime.sqlite3-journal")
    }

    /// 在写事务进行中复制主库与日志，得到与进程被强杀相同的磁盘现场：缓存溢出已把修改写进
    /// 主库，日志头已同步（hot journal）。恢复后必须回到事务开始前的内容，日志被删除。
    #[test]
    fn hot_journal_left_by_a_killed_writer_is_rolled_back() {
        let source = tempfile::tempdir().unwrap();
        let crashed = tempfile::tempdir().unwrap();
        let path = seeded(source.path());
        let original = sum(&path);
        let mut writer = Connection::open(&path).unwrap();
        writer.pragma_update(None, "cache_size", 2).unwrap();
        let transaction = writer.transaction().unwrap();
        transaction.execute("UPDATE t SET x = x + 1", []).unwrap();
        let copy = crashed.path().join("runtime.sqlite3");
        fs::copy(&path, &copy).unwrap();
        fs::copy(journal(&path), journal(&copy)).unwrap();
        drop(transaction);
        let mut header = [0; 8];
        fs::File::open(journal(&copy))
            .unwrap()
            .read_exact(&mut header)
            .unwrap();
        assert_ne!(header, [0; 8], "fixture must contain a hot journal");

        assert!(recover_rollback_journal(&copy).unwrap());
        assert!(!journal(&copy).exists());
        assert_eq!(sum(&copy), original);
        assert!(ExistingDatabase::inspect(&copy).unwrap().is_some());
    }

    /// 头部未同步的残留日志不是 hot：主库不变，日志被清理。
    #[test]
    fn stale_journal_is_removed_without_changing_data() {
        let directory = tempfile::tempdir().unwrap();
        let path = seeded(directory.path());
        let original = sum(&path);
        fs::write(journal(&path), [0; 4096]).unwrap();
        assert!(matches!(
            ExistingDatabase::inspect(&path),
            Err(MigrationError::UnsafeJournal)
        ));

        assert!(recover_rollback_journal(&path).unwrap());
        assert!(!journal(&path).exists());
        assert_eq!(sum(&path), original);
        assert!(ExistingDatabase::inspect(&path).unwrap().is_some());
    }

    /// WAL 伴随文件、没有日志或主库不存在时不做任何事，仍由准入按原规则判断。
    #[test]
    fn recovery_leaves_wal_missing_and_clean_databases_alone() {
        let directory = tempfile::tempdir().unwrap();
        let path = seeded(directory.path());
        assert!(!recover_rollback_journal(&path).unwrap());

        fs::write(journal(&path), [0; 512]).unwrap();
        fs::write(path.with_file_name("runtime.sqlite3-wal"), [1; 32]).unwrap();
        let before = fs::read(&path).unwrap();
        assert!(!recover_rollback_journal(&path).unwrap());
        assert_eq!(fs::read(&path).unwrap(), before);
        assert!(journal(&path).exists());
        assert!(matches!(
            ExistingDatabase::inspect(&path),
            Err(MigrationError::UnsafeJournal)
        ));

        let missing = directory.path().join("missing.sqlite3");
        fs::write(missing.with_file_name("missing.sqlite3-journal"), [0; 512]).unwrap();
        assert!(!recover_rollback_journal(&missing).unwrap());
        assert!(!missing.exists());
    }

    /// 仅目录和符号链接，不创建或打开 SQLite 文件。
    #[test]
    fn sqlite_path_resolves_ancestors_without_following_data_or_database_aliases() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        fs::create_dir_all(home.join("data")).unwrap();
        let alias = root.path().join("alias");
        symlink(&home, &alias).unwrap();
        let leaf = alias.join("data/runtime.sqlite3");
        let resolved = sqlite_path(&leaf).unwrap();
        assert_eq!(
            resolved,
            home.canonicalize().unwrap().join("data/runtime.sqlite3")
        );
        symlink(&home, &leaf).unwrap();
        assert_eq!(sqlite_path(&leaf).unwrap(), resolved);
        assert!(matches!(
            ExistingDatabase::inspect(&leaf),
            Err(MigrationError::InvalidPath)
        ));
        let data_alias = root.path().join("data-alias");
        symlink(home.join("data"), &data_alias).unwrap();
        assert!(matches!(
            sqlite_path(&data_alias.join("runtime.sqlite3")),
            Err(MigrationError::InvalidPath)
        ));
    }
}
