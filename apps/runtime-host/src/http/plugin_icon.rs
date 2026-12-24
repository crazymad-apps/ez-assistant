//! 插件图标只读代理与按 SHA 本地只读缓存；仅返回安全图片字节，不暴露磁盘路径。

use std::{path::PathBuf, sync::Arc};

use axum::{
    Extension,
    extract::{Path, Query, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::{HttpState, ReadyServices};
use crate::{
    access::AccessPermit,
    plugins::{PluginPaths, plugin_name, validate_icon_bytes},
};

#[derive(Deserialize)]
pub(super) struct IconQuery {
    sha: Option<String>,
}

fn is_valid_sha(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn ext_for_mime(mime: &str) -> Option<&'static str> {
    match mime {
        "image/png" => Some("png"),
        "image/webp" => Some("webp"),
        "image/svg+xml" => Some("svg"),
        _ => None,
    }
}

fn mime_for_path(path: &str) -> Option<&'static str> {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".png") {
        Some("image/png")
    } else if lower.ends_with(".webp") {
        Some("image/webp")
    } else if lower.ends_with(".svg") {
        Some("image/svg+xml")
    } else {
        None
    }
}

fn icon_response(bytes: Vec<u8>, mime: &'static str, immutable: bool) -> Response {
    let mut response = (StatusCode::OK, bytes).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; sandbox"),
    );
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(if immutable {
            "private, max-age=31536000, immutable"
        } else {
            "private, max-age=300"
        }),
    );
    response
}

fn read_cached_icon(cache_dir: &std::path::Path, sha: &str) -> Option<(Vec<u8>, &'static str)> {
    for (ext, mime) in [
        ("png", "image/png"),
        ("webp", "image/webp"),
        ("svg", "image/svg+xml"),
    ] {
        let candidate = cache_dir.join(format!("{sha}.{ext}"));
        if let Ok(bytes) = std::fs::read(&candidate)
            && !bytes.is_empty()
            && bytes.len() <= 256 * 1024
        {
            return Some((bytes, mime));
        }
    }
    None
}

fn write_cached_icon(cache_dir: &std::path::Path, sha: &str, ext: &str, bytes: &[u8]) {
    if std::fs::create_dir_all(cache_dir).is_err() {
        return;
    }
    let target = cache_dir.join(format!("{sha}.{ext}"));
    if target.exists() {
        return;
    }
    if let Ok(mut temp) = tempfile::NamedTempFile::new_in(cache_dir) {
        use std::io::Write;
        if temp.write_all(bytes).is_ok() {
            let _ = temp.persist_noclobber(&target);
        }
    }
}

/// 读取企业市场缓存图标（带 `?sha=`）或本机已安装插件的包内图标。
pub(super) async fn get_icon(
    State(state): State<HttpState>,
    Extension(services): Extension<Arc<ReadyServices>>,
    Extension(permit): Extension<AccessPermit>,
    Path(name): Path<String>,
    Query(query): Query<IconQuery>,
) -> Response {
    if !plugin_name(&name) {
        return StatusCode::BAD_REQUEST.into_response();
    }

    // 1. 若指定 sha，则优先命中本机只读缓存，未命中时向企业中心代理拉取并核验 SHA 后缓存；
    //    若中心暂不可达，则回退尝试从本机已安装包中读取 SHA 匹配的包内图标。
    if let Some(sha) = query.sha {
        if !is_valid_sha(&sha) {
            return StatusCode::BAD_REQUEST.into_response();
        }
        let cache_dir: PathBuf = services.paths.user_root.join("plugin-icons");
        let sha_read = sha.clone();
        let cache_read = cache_dir.clone();
        if let Ok(Some((bytes, mime))) =
            tokio::task::spawn_blocking(move || read_cached_icon(&cache_read, &sha_read)).await
        {
            return icon_response(bytes, mime, true);
        }
        if let Some(key) = permit.user_key()
            && let Ok((center, token)) = state.access.credentials.current_plugin_center(key)
            && let Ok((bytes, mime)) = center.fetch_plugin_icon(&token, &name, Some(&sha)).await
        {
            let actual_sha = format!("{:x}", Sha256::digest(&bytes));
            let Some(ext) = ext_for_mime(mime) else {
                return StatusCode::BAD_GATEWAY.into_response();
            };
            if actual_sha != sha
                || validate_icon_bytes(&format!("resources/icon.{ext}"), &bytes).is_err()
            {
                return StatusCode::BAD_GATEWAY.into_response();
            }
            let bytes_cache = bytes.clone();
            let sha_cache = sha.clone();
            let _ = tokio::task::spawn_blocking(move || {
                write_cached_icon(&cache_dir, &sha_cache, ext, &bytes_cache);
            })
            .await;
            return icon_response(bytes, mime, true);
        }
        if let Some((bytes, mime)) = read_installed_icon(&services, &name, Some(&sha)).await {
            return icon_response(bytes, mime, true);
        }
        return StatusCode::NOT_FOUND.into_response();
    }

    // 2. 未指定 sha：从本机已安装插件的 icon_path 读取包内图标。
    match read_installed_icon(&services, &name, None).await {
        Some((bytes, mime)) => icon_response(bytes, mime, false),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn read_installed_icon(
    services: &Arc<ReadyServices>,
    name: &str,
    expected_sha: Option<&str>,
) -> Option<(Vec<u8>, &'static str)> {
    let list = services.runtime.list_plugins().await.ok()?;
    let plugin = list.plugins.into_iter().find(|item| item.name == name)?;
    let (pkg_sha, icon_path) = (plugin.sha256?, plugin.icon_path?);
    let mime = mime_for_path(&icon_path)?;
    let _lease = services
        .runtime
        .plugin_config_lease(name, &pkg_sha)
        .await
        .ok()?;
    let user_root = services.paths.user_root.clone();
    let name_owned = name.to_string();
    let icon_rel = icon_path.clone();
    let bytes = tokio::task::spawn_blocking(move || {
        let paths = PluginPaths::read_only(&user_root);
        let package_root = paths.package(&name_owned, &pkg_sha).ok()?;
        let target = package_root.join(&icon_rel);
        let canonical_root = std::fs::canonicalize(&package_root).ok()?;
        let canonical_target = std::fs::canonicalize(&target).ok()?;
        if !canonical_target.starts_with(&canonical_root) {
            return None;
        }
        let meta = std::fs::metadata(&canonical_target).ok()?;
        if !meta.is_file() || meta.len() == 0 || meta.len() > 256 * 1024 {
            return None;
        }
        std::fs::read(&canonical_target).ok()
    })
    .await
    .ok()??;
    if let Some(expected) = expected_sha {
        let actual_sha = format!("{:x}", Sha256::digest(&bytes));
        if actual_sha != expected {
            return None;
        }
    }
    if validate_icon_bytes(&icon_path, &bytes).is_err() {
        return None;
    }
    Some((bytes, mime))
}
