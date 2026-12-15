//! Attachment 文件名、Blob 路径和 Session 稳定视图的局部文件系统规则。

#[cfg(unix)]
use std::os::unix::fs::symlink;
use std::{
    fs, io,
    io::{BufReader, Read},
    path::{Component, Path, PathBuf},
};

use assistant_protocol::AttachmentId;
use assistant_runtime::{StoreError, StoreErrorKind};
use sha2::Digest;

use super::{StorageResult, internal_error, invalid_data};
use crate::attachment_hash;
use crate::config_source::prepare_private_directory;
use crate::platform;

pub(super) fn validate_original_name(name: &str) -> StorageResult<()> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.len() > 1024
        || name.contains('/')
        || name.contains('\\')
        || Path::new(name)
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(StoreError::new(
            StoreErrorKind::InvalidInput,
            "attachment file name is invalid",
        ));
    }
    Ok(())
}

const MAX_BLOB_EXTENSION_BYTES: usize = 180;

fn original_extension(original_name: &str) -> Option<&str> {
    let extension = Path::new(original_name).extension()?.to_str()?;
    if extension.is_empty()
        || extension.len() > MAX_BLOB_EXTENSION_BYTES
        || extension.chars().any(char::is_control)
    {
        None
    } else {
        Some(extension)
    }
}

fn blob_file_name(blob_hash: &str, original_name: &str) -> String {
    original_extension(original_name).map_or_else(
        || blob_hash.to_owned(),
        |extension| format!("{blob_hash}.{extension}"),
    )
}

/// 按已登记的内容摘要定位正文，避免结构化读取跟随可变的 Session 视图。
pub(crate) fn attachment_blob_path(
    attachment: &assistant_runtime::StoredAttachment,
) -> Option<std::path::PathBuf> {
    validate_blob_hash(&attachment.blob_hash).ok()?;
    validate_original_name(&attachment.original_name).ok()?;
    Some(blob_relative_path(
        &attachment.blob_hash,
        &attachment.original_name,
    ))
}

pub(super) fn blob_relative_path(blob_hash: &str, original_name: &str) -> PathBuf {
    PathBuf::from("blobs")
        .join("sha256")
        .join(&blob_hash[..2])
        .join(blob_file_name(blob_hash, original_name))
}

/// v0.14.1 之前的 Blob 没有保留原始扩展名，只用于启动迁移识别。
pub(super) fn legacy_blob_relative_path(blob_hash: &str) -> PathBuf {
    PathBuf::from("blobs")
        .join("sha256")
        .join(&blob_hash[..2])
        .join(blob_hash)
}

pub(super) fn validate_blob_hash(blob_hash: &str) -> StorageResult<()> {
    if blob_hash.len() != 64
        || !blob_hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(StoreError::new(
            StoreErrorKind::InvalidInput,
            "attachment blob hash is invalid",
        ));
    }
    Ok(())
}

pub(super) fn validate_staging_path(
    staging_directory: &Path,
    staging_path: &Path,
    expected_size: u64,
) -> StorageResult<()> {
    if staging_path.parent() != Some(staging_directory)
        || staging_path.extension().and_then(|value| value.to_str()) != Some("part")
    {
        return Err(StoreError::new(
            StoreErrorKind::InvalidInput,
            "attachment staging path is invalid",
        ));
    }
    let metadata = fs::symlink_metadata(staging_path).map_err(|source| {
        internal_error("attachment staging file could not be inspected", source)
    })?;
    if !metadata.file_type().is_file() || metadata.len() != expected_size {
        return Err(StoreError::new(
            StoreErrorKind::InvalidInput,
            "attachment staging file is invalid",
        ));
    }
    Ok(())
}

pub(super) fn ensure_blob(
    data_directory: &Path,
    staging_path: &Path,
    original_name: &str,
    blob_hash: &str,
    expected_size: u64,
) -> StorageResult<(PathBuf, bool)> {
    let relative = blob_relative_path(blob_hash, original_name);
    let blob = data_directory.join(&relative);
    let parent = blob.parent().expect("blob path has a parent");
    prepare_private_directory(parent).map_err(|source| {
        internal_error("attachment blob directory could not be prepared", source)
    })?;
    match fs::symlink_metadata(&blob) {
        Ok(metadata) => {
            if !metadata.file_type().is_file() || metadata.len() != expected_size {
                return Err(invalid_data("stored attachment blob is invalid"));
            }
            if hash_blob_file(&blob, original_name)? != blob_hash {
                return Err(invalid_data("stored attachment blob hash is invalid"));
            }
            fs::remove_file(staging_path).map_err(|source| {
                internal_error(
                    "duplicate attachment staging file could not be removed",
                    source,
                )
            })?;
            Ok((relative, false))
        }
        Err(source) if source.kind() == io::ErrorKind::NotFound => {
            fs::rename(staging_path, &blob).map_err(|source| {
                internal_error("attachment blob could not be committed", source)
            })?;
            platform::set_private_readonly_at(&blob).map_err(|source| {
                internal_error("attachment blob permissions could not be set", source)
            })?;
            super::sync_directory(parent)?;
            Ok((relative, true))
        }
        Err(source) => Err(internal_error(
            "attachment blob could not be inspected",
            source,
        )),
    }
}

fn hash_blob_file(path: &Path, original_name: &str) -> StorageResult<String> {
    let file = fs::File::open(path)
        .map_err(|source| internal_error("attachment blob could not be opened", source))?;
    let mut reader = BufReader::new(file);
    let mut hasher = attachment_hash::new_hasher(original_name);
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = reader
            .read(&mut buffer)
            .map_err(|source| internal_error("attachment blob could not be read", source))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

pub(super) fn validate_staging_hash(
    path: &Path,
    original_name: &str,
    expected_hash: &str,
) -> StorageResult<()> {
    if hash_blob_file(path, original_name)? != expected_hash {
        return Err(StoreError::new(
            StoreErrorKind::InvalidInput,
            "attachment staging hash is invalid",
        ));
    }
    Ok(())
}

pub(super) fn stable_view_path(
    attachment_directory: &Path,
    attachment_id: &AttachmentId,
    original_name: &str,
) -> PathBuf {
    assistant_runtime::attachment_stable_view_path(
        attachment_directory,
        attachment_id,
        original_name,
    )
}

pub(super) fn relative_blob_link(blob_hash: &str, original_name: &str) -> PathBuf {
    PathBuf::from("../../../../")
        .join("blobs")
        .join("sha256")
        .join(&blob_hash[..2])
        .join(blob_file_name(blob_hash, original_name))
}

#[cfg(unix)]
fn legacy_relative_blob_link(blob_hash: &str) -> PathBuf {
    PathBuf::from("../../../../")
        .join("blobs")
        .join("sha256")
        .join(&blob_hash[..2])
        .join(blob_hash)
}

/// 创建缺失视图；遇到任何已有未知对象都 fail-closed，不覆盖用户可观察内容。
///
/// 平台差异：Unix 以相对 symlink 指向 Blob；Windows 普通用户无 symlink 特权，
/// 改为复制 Blob 字节（Blob 内容寻址且发布后只读，副本与链接等价可读）。
pub(super) fn ensure_stable_view(
    view: &Path,
    blob_hash: &str,
    original_name: &str,
) -> StorageResult<bool> {
    let expected = relative_blob_link(blob_hash, original_name);
    match fs::symlink_metadata(view) {
        // Windows 副本也必须匹配内容身份；未知或损坏对象不能被当作有效视图。
        #[cfg(windows)]
        Ok(metadata)
            if metadata.file_type().is_file() && !platform::is_reparse_or_link(&metadata) =>
        {
            if hash_blob_file(view, original_name)? != blob_hash {
                return Err(invalid_data(
                    "attachment view content does not match its blob",
                ));
            }
            Ok(false)
        }
        #[cfg(unix)]
        Ok(metadata) if metadata.file_type().is_symlink() => {
            let target = fs::read_link(view)
                .map_err(|source| internal_error("attachment view could not be read", source))?;
            if target == expected {
                return Ok(false);
            }
            if target != legacy_relative_blob_link(blob_hash) {
                return Err(invalid_data("attachment view points to an unexpected blob"));
            }
            fs::remove_file(view).map_err(|source| {
                internal_error("legacy attachment view could not be removed", source)
            })?;
            symlink(&expected, view).map_err(|source| {
                internal_error("attachment view could not be migrated", source)
            })?;
            super::sync_directory(view.parent().expect("attachment view has a parent"))?;
            Ok(true)
        }
        Ok(_) => Err(invalid_data("attachment view is not a symbolic link")),
        Err(source) if source.kind() == io::ErrorKind::NotFound => {
            let parent = view.parent().expect("attachment view has a parent");
            prepare_private_directory(parent).map_err(|source| {
                internal_error("attachment view directory could not be prepared", source)
            })?;
            #[cfg(unix)]
            symlink(&expected, view)
                .map_err(|source| internal_error("attachment view could not be created", source))?;
            #[cfg(windows)]
            copy_stable_view(&expected, view, parent)?;
            super::sync_directory(parent)?;
            Ok(true)
        }
        Err(source) => Err(internal_error(
            "attachment view could not be inspected",
            source,
        )),
    }
}

/// Windows 稳定视图：把 expected 相对目标解析到绝对 Blob 路径并复制字节。
#[cfg(windows)]
fn copy_stable_view(expected: &Path, view: &Path, parent: &Path) -> StorageResult<()> {
    let blob = parent.join(expected);
    fs::copy(&blob, view)
        .map_err(|source| internal_error("attachment view could not be created", source))?;
    Ok(())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn existing_windows_view_requires_matching_content() {
        let root = tempfile::tempdir().unwrap();
        let view = root.path().join("view.txt");
        let name = "original.txt";
        let hash = attachment_hash::digest_bytes(name, b"expected");
        fs::write(&view, b"expected").unwrap();
        assert!(!ensure_stable_view(&view, &hash, name).unwrap());
        fs::write(&view, b"replaced").unwrap();
        assert!(ensure_stable_view(&view, &hash, name).is_err());
        assert_eq!(fs::read(view).unwrap(), b"replaced");
    }
}
