//! Session Attachment 的独立流式 multipart 上传入口。

use std::{io, path::PathBuf};

use assistant_protocol::{RuntimeErrorCode, RuntimeErrorInfo, SessionId};
use assistant_runtime::{RuntimeError, StagedAttachmentUpload};
use axum::{
    Extension, Json,
    extract::{Multipart, Path},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Serialize;
use sha2::Digest;
use tokio::io::AsyncWriteExt;

use super::{MAX_ATTACHMENT_BYTES, error::runtime_status};
use crate::{access::AccessPermit, attachment_hash};

#[derive(Serialize)]
struct UploadErrorBody {
    error: RuntimeErrorInfo,
}

pub(super) async fn upload_attachment(
    axum::Extension(services): axum::Extension<std::sync::Arc<super::ReadyServices>>,
    Path(session_id): Path<String>,
    Extension(permit): Extension<AccessPermit>,
    multipart: Multipart,
) -> Response {
    let session_id = match SessionId::new(session_id) {
        Ok(value) => value,
        Err(_) => return upload_error(invalid_upload("session id is invalid")),
    };
    if let Err(error) = services.runtime.begin_attachment_upload(&session_id).await {
        return runtime_error(error);
    }

    let (_guard, received) = match receive_file(
        &services.paths.user_root,
        permit,
        multipart,
        MAX_ATTACHMENT_BYTES,
    )
    .await
    {
        Ok(value) => value,
        Err(error) => return upload_error(error),
    };
    let result = services
        .runtime
        .finalize_attachment_upload(StagedAttachmentUpload {
            session_id,
            original_name: received.original_name,
            staging_path: received.staging_path,
            blob_hash: received.blob_hash,
            size_bytes: received.size_bytes,
            media_type: received.media_type,
        })
        .await;
    match result {
        Ok(mut result) => {
            let thumbnail_source = PathBuf::from(&result.attachment.agent_readable_path);
            if result
                .attachment
                .media_type
                .as_deref()
                .is_some_and(|value| value.starts_with("image/"))
            {
                tokio::task::spawn_blocking(move || {
                    let _ = crate::image::ensure_thumbnail(&thumbnail_source);
                });
            }
            // Agent-readable storage paths stay inside Runtime/Host. The Desktop only needs the
            // stable Attachment identity and display metadata after a successful upload.
            result.attachment.agent_readable_path.clear();
            (StatusCode::OK, Json(result)).into_response()
        }
        Err(error) => runtime_error(error),
    }
}

/// 两种上传共用流式尺寸、名称、类型与凭据复核；guard 持有到 Store 接纳结束。
async fn receive_file(
    root: &std::path::Path,
    permit: AccessPermit,
    mut multipart: Multipart,
    limit: u64,
) -> Result<(tempfile::TempPath, assistant_runtime::StagedBlobUpload), RuntimeErrorInfo> {
    let mut field = match multipart.next_field().await {
        Ok(Some(field)) if field.name() == Some("file") => field,
        Ok(_) => {
            return Err(invalid_upload(
                "multipart must contain exactly one file field",
            ));
        }
        Err(_) => return Err(invalid_upload("multipart first field is invalid")),
    };
    let original_name = match field.file_name() {
        Some(name) if valid_original_name(name) => name.to_owned(),
        _ => return Err(invalid_upload("uploaded file name is invalid")),
    };
    let (staging_path, mut staging) = match create_staging_file(root).await {
        Ok(value) => value,
        Err(_) => return Err(storage_unavailable()),
    };

    let mut hasher = attachment_hash::new_hasher(&original_name);
    let mut size_bytes = 0_u64;
    loop {
        let chunk = match field.chunk().await {
            Ok(Some(chunk)) => chunk,
            Ok(None) => break,
            Err(_) => {
                return Err(invalid_upload("multipart file stream is invalid"));
            }
        };
        size_bytes = match size_bytes.checked_add(chunk.len() as u64) {
            Some(size) if size <= limit => size,
            _ => {
                return Err(RuntimeErrorInfo::new(
                    RuntimeErrorCode::AttachmentTooLarge,
                    "attachment exceeds the configured size limit",
                ));
            }
        };
        hasher.update(&chunk);
        if staging.write_all(&chunk).await.is_err() {
            return Err(storage_unavailable());
        }
    }
    drop(field);
    match multipart.next_field().await {
        Ok(None) => {}
        Ok(Some(_)) => {
            return Err(invalid_upload(
                "multipart must contain exactly one file field",
            ));
        }
        Err(_) => {
            return Err(invalid_upload("multipart trailing body is invalid"));
        }
    }
    if staging.flush().await.is_err() || staging.sync_all().await.is_err() {
        return Err(storage_unavailable());
    }
    drop(staging);

    let media_type = match tokio::task::spawn_blocking({
        let path = staging_path.to_path_buf();
        move || crate::image::sniff_media_type(&path)
    })
    .await
    {
        Ok(Ok(value)) => Some(value),
        _ => {
            return Err(invalid_upload("uploaded file type could not be detected"));
        }
    };

    if let Err(error) = permit.check() {
        return Err(error.protocol_info());
    }
    let received = assistant_runtime::StagedBlobUpload {
        original_name,
        staging_path: staging_path.to_string_lossy().into_owned(),
        blob_hash: format!("{:x}", hasher.finalize()),
        size_bytes,
        media_type,
    };
    Ok((staging_path, received))
}

pub(super) async fn upload_assistant_chat_file(
    Extension(services): Extension<std::sync::Arc<super::ReadyServices>>,
    Path(id): Path<String>,
    Extension(permit): Extension<AccessPermit>,
    multipart: Multipart,
) -> Response {
    let Ok(id) = assistant_protocol::AssistantId::new(id) else {
        return upload_error(invalid_upload("invalid assistant id"));
    };
    if let Err(e) = services.runtime.begin_chat_upload(&id).await {
        return runtime_error(e);
    }
    let (_guard, upload) = match receive_file(
        &services.paths.user_root,
        permit,
        multipart,
        MAX_ATTACHMENT_BYTES,
    )
    .await
    {
        Ok(value) => value,
        Err(e) => return upload_error(e),
    };
    match services.runtime.upload_chat_file(id, upload).await {
        Ok(file) => Json(file).into_response(),
        Err(e) => runtime_error(e),
    }
}

pub(super) async fn upload_assistant_group_file(
    Extension(services): Extension<std::sync::Arc<super::ReadyServices>>,
    Path(id): Path<String>,
    Extension(permit): Extension<AccessPermit>,
    multipart: Multipart,
) -> Response {
    let Ok(id) = assistant_protocol::AssistantGroupId::new(id) else {
        return upload_error(invalid_upload("invalid group id"));
    };
    if let Err(e) = services.runtime.begin_group_upload(&id).await {
        return runtime_error(e);
    }
    let (_guard, upload) = match receive_file(
        &services.paths.user_root,
        permit,
        multipart,
        MAX_ATTACHMENT_BYTES,
    )
    .await
    {
        Ok(value) => value,
        Err(e) => return upload_error(e),
    };
    match services.runtime.upload_group_file(id, upload).await {
        Ok(file) => Json(file).into_response(),
        Err(e) => runtime_error(e),
    }
}

/// TempPath 由上传 future 持有：取消时只清理 staging，不删除 Runtime 已搬走的提交结果。
pub(super) async fn create_staging_file(
    user_root: &std::path::Path,
) -> io::Result<(tempfile::TempPath, tokio::fs::File)> {
    let directory = user_root.join("data/staging/uploads");
    // 文件与 guard 在同一阻塞操作内创建；等待者取消时，返回值被丢弃也会自动清理。
    let (file, path) = tokio::task::spawn_blocking(move || {
        tempfile::Builder::new()
            .suffix(".part")
            .tempfile_in(directory)
            .map(|file| file.into_parts())
    })
    .await
    .map_err(io::Error::other)??;
    Ok((path, tokio::fs::File::from_std(file)))
}

pub(super) fn valid_original_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && name.len() <= 1024
        && !name.contains('/')
        && !name.contains('\\')
}

pub(super) async fn cleanup(path: &std::path::Path) {
    match tokio::fs::remove_file(path).await {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(_) => {}
    }
}

pub(super) fn runtime_error(error: RuntimeError) -> Response {
    upload_error(error.to_protocol_info())
}

fn upload_error(error: RuntimeErrorInfo) -> Response {
    (runtime_status(error.code), Json(UploadErrorBody { error })).into_response()
}

fn invalid_upload(message: &'static str) -> RuntimeErrorInfo {
    RuntimeErrorInfo::new(RuntimeErrorCode::AttachmentUploadInvalid, message)
}

fn storage_unavailable() -> RuntimeErrorInfo {
    RuntimeErrorInfo::new(
        RuntimeErrorCode::StorageUnavailable,
        "runtime storage is unavailable",
    )
}

pub(super) async fn upload_assistant_avatar(
    Extension(services): Extension<std::sync::Arc<super::ReadyServices>>,
    Path(id): Path<String>,
    Extension(permit): Extension<AccessPermit>,
    multipart: Multipart,
) -> Response {
    let Ok(id) = assistant_protocol::AssistantId::new(id) else {
        return runtime_error(RuntimeError::AssistantNotFound);
    };
    if let Err(error) = services.runtime.begin_chat_upload(&id).await {
        return runtime_error(error);
    }
    let (_guard, upload) = match receive_file(
        &services.paths.user_root,
        permit,
        multipart,
        assistant_runtime::MAX_ASSISTANT_AVATAR_BYTES,
    )
    .await
    {
        Ok(value) => value,
        Err(e)
            if matches!(
                e.code,
                RuntimeErrorCode::AttachmentTooLarge | RuntimeErrorCode::AttachmentUploadInvalid
            ) =>
        {
            return runtime_error(RuntimeError::AssistantAvatarInvalid);
        }
        Err(e) => return upload_error(e),
    };
    match services.runtime.set_assistant_avatar(id, upload).await {
        Ok(snapshot) => Json(snapshot).into_response(),
        Err(e) => runtime_error(e),
    }
}
pub(super) async fn get_assistant_avatar(
    Extension(services): Extension<std::sync::Arc<super::ReadyServices>>,
    Path(id): Path<String>,
    Extension(permit): Extension<AccessPermit>,
    headers: axum::http::HeaderMap,
) -> Response {
    use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, ETAG, IF_NONE_MATCH};
    let Ok(id) = assistant_protocol::AssistantId::new(id) else {
        return runtime_error(RuntimeError::AssistantNotFound);
    };
    let avatar = match services.runtime.assistant_avatar(id).await {
        Ok(avatar) => avatar,
        Err(e) => return runtime_error(e),
    };
    if let Err(error) = permit.check() {
        return upload_error(error.protocol_info());
    }
    let etag = format!("\"{}\"", avatar.hash);
    let cached = headers
        .get_all(IF_NONE_MATCH)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .any(|tag| tag == "*" || tag.strip_prefix("W/").unwrap_or(tag) == etag);
    let cache = [(ETAG, etag.as_str()), (CACHE_CONTROL, "private, no-cache")];
    if cached {
        return (StatusCode::NOT_MODIFIED, cache).into_response();
    }
    (cache, [(CONTENT_TYPE, avatar.media_type)], avatar.bytes).into_response()
}
