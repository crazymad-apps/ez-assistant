//! Host 文件读取基础。Session 先校验根，任意目录入口不附加 Session 边界；两者都从已打开句柄读取。
//!
//! 平台差异：Unix 以 `openat`+`O_NOFOLLOW` 从 `/` 逐组件打开；Windows 以最终组件
//! 逐级目录句柄固定、reparse 拒绝和完整 File ID 核验（规范见 v0.25.3 技术方案 4.2）。

use assistant_protocol::{
    HostFileEntry, ListHostFilesResult, PreviewSessionResourceFileResult, RuntimeErrorCode,
    RuntimeErrorInfo, SessionResourceEntryKind, SessionResourceEntryState,
    SessionResourcePreviewKind,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
#[cfg(unix)]
use rustix::fs::{Dir, Mode, OFlags, open, openat};
#[cfg(unix)]
use std::path::Component;
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

pub(super) const MAX_DIRECTORY_ENTRIES: usize = 2_000;
const TEXT_LIMIT: u64 = 4 * 1024 * 1024;
const MEDIA_LIMIT: u64 = 16 * 1024 * 1024;
const GENERATED: &[&str] = &[
    "target",
    "node_modules",
    "dist",
    "build",
    ".build",
    "DerivedData",
    "coverage",
];

pub(super) fn error(error: impl Into<std::io::Error>) -> RuntimeErrorInfo {
    let error = error.into();
    let message = match error.kind() {
        std::io::ErrorKind::PermissionDenied => "没有权限读取此路径。",
        std::io::ErrorKind::NotFound => "路径不存在或符号链接已失效。",
        _ => "无法读取此路径，请检查文件类型、权限或路径是否已变化。",
    };
    RuntimeErrorInfo::new(RuntimeErrorCode::ResourceNotPreviewable, message)
}

pub(super) fn path_text(path: &Path) -> Result<String, RuntimeErrorInfo> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| super::invalid_request("路径包含无法显示的字符。"))
}

#[cfg(test)]
pub(super) fn host_path(value: Option<&str>) -> Result<PathBuf, RuntimeErrorInfo> {
    host_path_guarded(value, None)
}

pub(super) fn host_path_guarded(
    value: Option<&str>,
    paths: Option<&crate::user_paths::UserPaths>,
) -> Result<PathBuf, RuntimeErrorInfo> {
    let path = match value {
        None => dirs::home_dir().ok_or_else(super::resource_unavailable)?,
        Some(value) if value.starts_with("file:") => {
            let url =
                reqwest::Url::parse(value).map_err(|_| super::invalid_request("文件链接无效。"))?;
            if url.host_str().is_some_and(|host| host != "localhost")
                || url.query().is_some()
                || url.fragment().is_some()
            {
                return Err(super::invalid_request("文件链接必须指向当前 Host。"));
            }
            url.to_file_path()
                .map_err(|_| super::invalid_request("文件链接无效。"))?
        }
        Some(value) => PathBuf::from(value),
    };
    if !path.is_absolute() || path.as_os_str().as_encoded_bytes().contains(&0) {
        return Err(super::invalid_request("请输入 Host 上的绝对路径。"));
    }
    if let Some(paths) = paths {
        paths.resolve(&path, false).map_err(error)?;
    }
    let path = canonicalize(&path)?;
    path_text(&path)?;
    Ok(path)
}

pub(crate) fn canonicalize(path: &Path) -> Result<PathBuf, RuntimeErrorInfo> {
    #[cfg(windows)]
    {
        crate::platform::resource_file::local_path(path).map_err(|_| {
            super::invalid_request("仅支持本机盘符绝对路径，不支持 UNC、设备路径或路径穿越。")
        })?;
        crate::platform::resource_file::canonicalize(path).map_err(error)
    }
    #[cfg(unix)]
    std::fs::canonicalize(path).map_err(error)
}

/// canonicalize 的结果不是永久授权。逐级以目录句柄打开且拒绝再次跟随链接，校验后替换的链接无法改变读取目标。
/// NONBLOCK 避免被替换成 FIFO 时阻塞；最终文件类型由句柄核验。
#[cfg(unix)]
pub(crate) fn open_resolved(path: &Path, directory: bool) -> Result<File, RuntimeErrorInfo> {
    if !path.is_absolute() {
        return Err(super::invalid_request("文件路径必须为绝对路径。"));
    }
    let mut fd = open(
        "/",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(error)?;
    let parts: Vec<_> = path
        .components()
        .filter(|c| !matches!(c, Component::RootDir))
        .collect();
    for (index, part) in parts.iter().enumerate() {
        let Component::Normal(name) = part else {
            return Err(super::invalid_request("文件路径不是规范路径。"));
        };
        let mut flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
        if directory || index + 1 < parts.len() {
            flags |= OFlags::DIRECTORY;
        }
        fd = openat(&fd, *name, flags, Mode::empty()).map_err(error)?;
    }
    let file = File::from(fd);
    let metadata = file.metadata().map_err(error)?;
    if (directory && !metadata.is_dir()) || (!directory && !metadata.is_file()) {
        return Err(super::invalid_request("请选择普通文件或目录。"));
    }
    Ok(file)
}

/// Windows 逐级固定目录并拒绝 reparse，返回核验过身份的最终句柄。
#[cfg(windows)]
pub(crate) fn open_resolved(path: &Path, directory: bool) -> Result<File, RuntimeErrorInfo> {
    crate::platform::resource_file::open(path, directory)
        .map(|opened| opened.file)
        .map_err(error)
}
#[cfg(test)]
pub(super) fn list(
    directory: &Path,
    boundary: Option<&Path>,
    hidden: bool,
    generated: bool,
) -> Result<ListHostFilesResult, RuntimeErrorInfo> {
    list_guarded(directory, boundary, hidden, generated, None)
}

pub(super) fn list_guarded(
    directory: &Path,
    boundary: Option<&Path>,
    hidden: bool,
    generated: bool,
    paths: Option<&crate::user_paths::UserPaths>,
) -> Result<ListHostFilesResult, RuntimeErrorInfo> {
    if let Some(paths) = paths {
        paths.resolve(directory, false).map_err(error)?;
    }
    let file = open_resolved(directory, true)?;
    let names = directory_entry_names(&file, directory)?;
    let mut result = ListHostFilesResult {
        path: path_text(directory)?,
        parent_path: directory.parent().map(path_text).transpose()?,
        entries: vec![],
        truncated: false,
        skipped_entries: 0,
    };
    for (scanned, name) in names.into_iter().enumerate() {
        if scanned == MAX_DIRECTORY_ENTRIES {
            result.truncated = true;
            break;
        }
        let Some(name) = name else {
            result.skipped_entries += 1;
            continue;
        };
        if (!hidden && name.starts_with('.')) || (!generated && is_generated(&name)) {
            continue;
        }
        let candidate = directory.join(&name);
        if paths.is_some_and(|p| p.resolve(&candidate, false).is_err()) {
            continue;
        }
        #[cfg(unix)]
        let known_directory = std::fs::metadata(&candidate).is_ok_and(|m| m.is_dir());
        #[cfg(windows)]
        let known_directory = std::fs::symlink_metadata(&candidate).is_ok_and(|m| m.is_dir());
        let is_symbolic_link = std::fs::symlink_metadata(&candidate)
            .is_ok_and(|m| crate::platform::is_reparse_or_link(&m));
        let resolved = canonicalize(&candidate);
        let (kind, state, size) = match resolved {
            Ok(path) if boundary.is_some_and(|root| !path.starts_with(root)) => (
                SessionResourceEntryKind::File,
                SessionResourceEntryState::OutsideRoot,
                None,
            ),
            Ok(path) => match open_resolved(&path, true)
                .or_else(|_| open_resolved(&path, false))
                .and_then(|f| f.metadata().map_err(error))
            {
                Ok(m) if m.is_dir() => (
                    SessionResourceEntryKind::Directory,
                    SessionResourceEntryState::Available,
                    None,
                ),
                Ok(m) => (
                    SessionResourceEntryKind::File,
                    SessionResourceEntryState::Available,
                    Some(m.len()),
                ),
                Err(_) => (
                    if known_directory {
                        SessionResourceEntryKind::Directory
                    } else {
                        SessionResourceEntryKind::File
                    },
                    SessionResourceEntryState::Unsupported,
                    None,
                ),
            },
            Err(_) => (
                if known_directory {
                    SessionResourceEntryKind::Directory
                } else {
                    SessionResourceEntryKind::File
                },
                SessionResourceEntryState::Unsupported,
                None,
            ),
        };
        result.entries.push(HostFileEntry {
            path: path_text(&candidate)?,
            display_name: name,
            kind,
            state,
            size_bytes: size,
            is_symbolic_link,
        });
    }
    if result
        .parent_path
        .as_ref()
        .is_some_and(|p| paths.is_some_and(|paths| paths.resolve(Path::new(p), false).is_err()))
    {
        result.parent_path = None;
    }
    result.entries.sort_by(|a, b| {
        (b.kind == SessionResourceEntryKind::Directory)
            .cmp(&(a.kind == SessionResourceEntryKind::Directory))
            .then_with(|| {
                a.display_name
                    .to_lowercase()
                    .cmp(&b.display_name.to_lowercase())
            })
            .then_with(|| a.display_name.cmp(&b.display_name))
    });
    Ok(result)
}

/// 平台各自的目录列举来源；无法以 UTF-8 表示的条目以 `None` 透出，由调用方计入
/// `skipped_entries`，不伪造可操作路径。
#[cfg(unix)]
fn directory_entry_names(
    file: &File,
    _directory: &Path,
) -> Result<Vec<Option<String>>, RuntimeErrorInfo> {
    let reader = Dir::read_from(file).map_err(error)?;
    let mut names = Vec::new();
    for entry in reader {
        let entry = entry.map_err(error)?;
        let bytes = entry.file_name().to_bytes();
        if bytes == b"." || bytes == b".." {
            continue;
        }
        names.push(std::str::from_utf8(bytes).ok().map(str::to_owned));
        if names.len() > MAX_DIRECTORY_ENTRIES {
            break;
        }
    }
    Ok(names)
}

#[cfg(windows)]
fn directory_entry_names(
    file: &File,
    directory: &Path,
) -> Result<Vec<Option<String>>, RuntimeErrorInfo> {
    // read_dir 按路径列举，因此在整个扫描期间固定全部父目录并确认与调用方句柄同源。
    let guarded = crate::platform::resource_file::open(directory, true).map_err(error)?;
    if crate::platform::resource_file::identity(file).map_err(error)?
        != crate::platform::resource_file::identity(&guarded.file).map_err(error)?
    {
        return Err(super::invalid_request("目录在读取前已变化，请重试。"));
    }
    let reader = std::fs::read_dir(directory).map_err(error)?;
    let mut names = Vec::new();
    for entry in reader {
        let entry = entry.map_err(error)?;
        names.push(entry.file_name().into_string().ok());
        if names.len() > MAX_DIRECTORY_ENTRIES {
            break;
        }
    }
    Ok(names)
}

pub(super) fn is_generated(name: &str) -> bool {
    GENERATED.contains(&name)
}

fn model3d_media_type(path: &Path) -> Option<&'static str> {
    match path
        .extension()
        .and_then(std::ffi::OsStr::to_str)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("glb") => Some("model/gltf-binary"),
        Some("gltf") => Some("model/gltf+json"),
        Some("stl") => Some("model/stl"),
        Some("obj") => Some("model/obj"),
        _ => None,
    }
}

fn is_glb_header(bytes: &[u8]) -> bool {
    bytes.len() >= 12 && &bytes[..4] == b"glTF"
}

fn is_binary_stl(bytes: &[u8]) -> bool {
    if bytes.len() < 84 {
        return false;
    }
    let tri_count = u32::from_le_bytes([bytes[80], bytes[81], bytes[82], bytes[83]]) as u64;
    let expected = 84_u64.saturating_add(tri_count.saturating_mul(50));
    if expected != bytes.len() as u64 {
        return false;
    }
    let looks_ascii = bytes.starts_with(b"solid")
        && !bytes.contains(&0)
        && std::str::from_utf8(bytes)
            .is_ok_and(|text| text.contains("facet normal") && text.contains("endsolid"));
    !looks_ascii
}

/// 读取预算约束真实读取量，不依赖开始时的 metadata；使用同一个句柄嗅探和读取，避免路径替换。
pub(super) fn preview(path: &Path) -> Result<PreviewSessionResourceFileResult, RuntimeErrorInfo> {
    let mut file = open_resolved(path, false)?;
    let mut head = [0; 8192];
    let length = file.read(&mut head).map_err(error)?;
    file.seek(SeekFrom::Start(0)).map_err(error)?;
    let mime = infer::get(&head[..length])
        .map(|m| m.mime_type())
        .unwrap_or("application/octet-stream");
    let image = matches!(
        mime,
        "image/png" | "image/jpeg" | "image/gif" | "image/webp"
    );
    let pdf = mime == "application/pdf";
    let model_mime = model3d_media_type(path);
    let sniffed_glb = is_glb_header(&head[..length]);
    let bytes = read_bounded(
        file,
        if image || pdf || sniffed_glb || model_mime.is_some() {
            MEDIA_LIMIT
        } else {
            TEXT_LIMIT
        },
    )?;
    let size_bytes = bytes.len() as u64;
    if image {
        let mut reader = image::ImageReader::new(std::io::Cursor::new(&bytes))
            .with_guessed_format()
            .map_err(error)?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(16_384);
        limits.max_image_height = Some(16_384);
        limits.max_alloc = Some(160_000_000);
        reader.limits(limits);
        let decoded = reader.decode().map_err(|_| {
            RuntimeErrorInfo::new(
                RuntimeErrorCode::ResourceNotPreviewable,
                "图片无效或超过尺寸限制。",
            )
        })?;
        if u64::from(decoded.width()) * u64::from(decoded.height()) > 40_000_000 {
            return Err(too_large());
        }
    }
    if image || pdf {
        return Ok(PreviewSessionResourceFileResult {
            kind: if image {
                SessionResourcePreviewKind::Image
            } else {
                SessionResourcePreviewKind::Pdf
            },
            media_type: mime.into(),
            size_bytes,
            text: None,
            data_base64: Some(STANDARD.encode(bytes)),
        });
    }
    if is_glb_header(&bytes) {
        return Ok(PreviewSessionResourceFileResult {
            kind: SessionResourcePreviewKind::Model3d,
            media_type: "model/gltf-binary".into(),
            size_bytes,
            text: None,
            data_base64: Some(STANDARD.encode(bytes)),
        });
    }
    if let Some(model_mime) = model_mime {
        if model_mime == "model/stl" && is_binary_stl(&bytes) {
            return Ok(PreviewSessionResourceFileResult {
                kind: SessionResourcePreviewKind::Model3d,
                media_type: model_mime.into(),
                size_bytes,
                text: None,
                data_base64: Some(STANDARD.encode(bytes)),
            });
        }
        if model_mime == "model/gltf-binary" {
            return Err(RuntimeErrorInfo::new(
                RuntimeErrorCode::ResourceNotPreviewable,
                "GLB 文件头无效，无法预览。",
            ));
        }
        if size_bytes > TEXT_LIMIT && !bytes.contains(&0) && std::str::from_utf8(&bytes).is_ok() {
            return Ok(PreviewSessionResourceFileResult {
                kind: SessionResourcePreviewKind::Model3d,
                media_type: model_mime.into(),
                size_bytes,
                text: None,
                data_base64: Some(STANDARD.encode(bytes)),
            });
        }
    }
    if size_bytes > TEXT_LIMIT {
        return Err(too_large());
    }
    if bytes.contains(&0) {
        return Err(RuntimeErrorInfo::new(
            RuntimeErrorCode::ResourceNotPreviewable,
            "此文件不能作为文本预览，请下载查看。",
        ));
    }
    let text = String::from_utf8(bytes).map_err(|_| {
        RuntimeErrorInfo::new(
            RuntimeErrorCode::ResourceNotPreviewable,
            "此文件不是 UTF-8 文本，请下载查看。",
        )
    })?;
    let mime = super::preview_media_type(path.file_name().and_then(|n| n.to_str()).unwrap_or(""))
        .filter(|m| m.starts_with("text/") || m.starts_with("application/json") || m.starts_with("model/"))
        .unwrap_or("text/plain; charset=utf-8");
    Ok(PreviewSessionResourceFileResult {
        kind: SessionResourcePreviewKind::Text,
        media_type: mime.into(),
        size_bytes,
        text: Some(text),
        data_base64: None,
    })
}

pub(super) fn read_bounded(reader: impl Read, limit: u64) -> Result<Vec<u8>, RuntimeErrorInfo> {
    let mut bytes = Vec::new();
    reader
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(error)?;
    if bytes.len() as u64 > limit {
        return Err(too_large());
    }
    Ok(bytes)
}

fn too_large() -> RuntimeErrorInfo {
    RuntimeErrorInfo::new(
        RuntimeErrorCode::ResourceTooLarge,
        "文件超过预览限制，请下载查看。",
    )
}

#[cfg(test)]
#[cfg(unix)]
mod tests;
