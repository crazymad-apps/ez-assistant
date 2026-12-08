//! SQLite 决定正文的所有权。释放引用、上传复用和文件删除都在同一 Store worker 上执行。
use super::{StorageEngine, StorageResult, attachment_io, internal_error, invalid_data};
use crate::platform;
use rusqlite::OptionalExtension;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

fn sql(error: rusqlite::Error) -> assistant_runtime::StoreError {
    super::database_write_error("attachment blob collection failed", error)
}
fn io_error(error: io::Error) -> assistant_runtime::StoreError {
    internal_error("attachment blob directory could not be inspected", error)
}

fn managed_directory(metadata: &fs::Metadata) -> bool {
    metadata.is_dir() && !platform::is_reparse_or_link(metadata)
}

fn remove_blob_file(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() || platform::is_reparse_or_link(&metadata) {
        return Err(io::Error::other("expected a regular managed blob"));
    }
    // 上传提交会设置 Windows 只读属性；删除前只解除已失去全部引用的普通正文的该属性。
    #[cfg(windows)]
    if metadata.permissions().readonly() {
        let mut permissions = metadata.permissions();
        permissions.set_readonly(false);
        fs::set_permissions(path, permissions)?;
    }
    fs::remove_file(path)
}

impl StorageEngine {
    pub(super) fn managed_blob_path(&self, hash: &str, relative: &Path) -> StorageResult<PathBuf> {
        attachment_io::validate_blob_hash(hash)?;
        let name = relative
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| invalid_data("invalid blob filename"))?;
        if relative != attachment_io::blob_relative_path(hash, name) {
            return Err(invalid_data("invalid registered blob path"));
        }
        let sha = self.blobs_directory.join("sha256");
        let bucket = sha.join(&hash[..2]);
        for dir in [&self.blobs_directory, &sha, &bucket] {
            match fs::symlink_metadata(dir) {
                Ok(m) if managed_directory(&m) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                _ => return Err(invalid_data("invalid managed blob directory")),
            }
        }
        Ok(bucket.join(name))
    }

    pub(super) fn collect_released_blobs(&mut self) {
        if !self.blob_collection_started {
            return;
        }
        if let Err(error) = self.release_blob_rows() {
            eprintln!("event=blob_gc_failed error={error}");
        }
    }

    fn release_blob_rows(&mut self) -> StorageResult<()> {
        let tx = self.connection.transaction().map_err(sql)?;
        let rows = tx
            .prepare(
                "SELECT blob_hash,relative_path,size_bytes FROM attachment_blobs b
            WHERE b.blob_hash NOT IN (
                SELECT blob_hash FROM attachments WHERE blob_hash IS NOT NULL
                UNION ALL SELECT blob_hash FROM assistant_chat_files
                UNION ALL SELECT blob_hash FROM assistant_group_files
                UNION ALL SELECT avatar_blob_hash FROM assistants WHERE avatar_blob_hash IS NOT NULL
            )",
            )
            .map_err(sql)?
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })
            .map_err(sql)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sql)?;
        if rows.is_empty() {
            return Ok(());
        }
        eprintln!(
            "event=blob_gc_candidates count={} bytes={}",
            rows.len(),
            rows.iter().map(|r| i128::from(r.2)).sum::<i128>()
        );
        {
            let mut remove = tx
                .prepare("DELETE FROM attachment_blobs WHERE blob_hash=?1")
                .map_err(sql)?;
            for (hash, _, _) in &rows {
                remove.execute([hash]).map_err(sql)?;
            }
        }
        tx.commit().map_err(sql)?;
        for (hash, path, _) in rows {
            self.unlink_blob(&hash, Path::new(&path));
        }
        Ok(())
    }

    fn unlink_blob(&self, hash: &str, relative: &Path) {
        let result =
            self.managed_blob_path(hash, relative)
                .and_then(|path| match remove_blob_file(&path) {
                    Ok(()) => Ok(()),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                    Err(e) => Err(io_error(e)),
                });
        if let Err(error) = result {
            eprintln!("event=blob_gc_unlink_failed hash={hash} error={error}");
        }
    }

    pub(super) fn collect_startup_blobs(&mut self) -> StorageResult<()> {
        self.blob_collection_started = true;
        self.release_blob_rows()?;
        let sha = self.blobs_directory.join("sha256");
        if !managed_directory(&fs::symlink_metadata(&self.blobs_directory).map_err(io_error)?) {
            return Err(invalid_data("invalid blob root"));
        }
        match fs::symlink_metadata(&sha) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Ok(m) if managed_directory(&m) => {}
            _ => return Err(invalid_data("invalid blob digest directory")),
        }
        let mut registered = self
            .connection
            .prepare("SELECT relative_path FROM attachment_blobs WHERE blob_hash=?1")
            .map_err(sql)?;
        let mut pending = Vec::new();
        for bucket in fs::read_dir(sha).map_err(io_error)? {
            let bucket = bucket.map_err(io_error)?;
            if !managed_directory(&fs::symlink_metadata(bucket.path()).map_err(io_error)?) {
                continue;
            }
            for file in fs::read_dir(bucket.path()).map_err(io_error)? {
                let file = file.map_err(io_error)?;
                if !file.file_type().map_err(io_error)?.is_file() {
                    continue;
                }
                let path = file.path();
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                let hash = name.split('.').next().unwrap_or_default();
                if attachment_io::validate_blob_hash(hash).is_err() {
                    continue;
                }
                let relative = attachment_io::blob_relative_path(hash, name);
                if self
                    .blobs_directory
                    .parent()
                    .expect("blob data directory")
                    .join(&relative)
                    != path
                {
                    continue;
                }
                let row: Option<String> = registered
                    .query_row([hash], |r| r.get(0))
                    .optional()
                    .map_err(sql)?;
                if row.as_deref().map(Path::new) != Some(relative.as_path()) {
                    pending.push((
                        hash.to_owned(),
                        relative,
                        file.metadata().map_err(io_error)?.len(),
                    ));
                }
            }
        }
        if !pending.is_empty() {
            eprintln!(
                "event=blob_gc_unregistered count={} bytes={}",
                pending.len(),
                pending.iter().map(|r| u128::from(r.2)).sum::<u128>()
            );
            for (hash, path, _) in pending {
                self.unlink_blob(&hash, &path);
            }
        }
        Ok(())
    }
}
