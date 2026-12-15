//! IM 文件预览和下载共用当前用户、助理与文件身份，始终读取交付时保存的副本。
use super::{
    MAX_IMAGE_PREVIEW_BYTES, MAX_TEXT_PREVIEW_BYTES, files, host, invalid_request,
    preview_media_type, preview_open_file, previewable_media_type, resource_error,
    resource_unavailable,
};
use crate::http::{HttpState, ReadyServices};
use assistant_protocol::{
    AssistantChatFile, AssistantConfirmationId, AssistantFileId, AssistantGroupId, AssistantId,
    RuntimeErrorCode, RuntimeErrorInfo,
};
use axum::{
    Extension,
    extract::{Path as RoutePath, State},
    http::{HeaderMap, header},
    response::{IntoResponse, Response},
};
use quick_xml::{Reader, events::Event};
use std::{fs::File, io::Read, path::Path, sync::Arc};
use tokio::sync::OwnedSemaphorePermit;

async fn open(
    state: &HttpState,
    services: &ReadyServices,
    (assistant, file): (String, String),
) -> Result<(File, AssistantChatFile, OwnedSemaphorePermit), RuntimeErrorInfo> {
    let id =
        AssistantId::new(assistant).map_err(|_| invalid_request("invalid assistant identity"))?;
    let file =
        AssistantFileId::new(file).map_err(|_| invalid_request("invalid chat file identity"))?;
    let stored = services
        .runtime
        .resolve_chat_file(id, file)
        .await
        .map_err(|e| e.to_protocol_info())?;
    open_stored(state, stored).await
}

async fn open_group(
    state: &HttpState,
    services: &ReadyServices,
    (group, file): (String, String),
) -> Result<(File, AssistantChatFile, OwnedSemaphorePermit), RuntimeErrorInfo> {
    let id = AssistantGroupId::new(group).map_err(|_| invalid_request("invalid group identity"))?;
    let file =
        AssistantFileId::new(file).map_err(|_| invalid_request("invalid group file identity"))?;
    let stored = services
        .runtime
        .resolve_group_file(id, file)
        .await
        .map_err(|e| e.to_protocol_info())?;
    open_stored(state, stored).await
}

async fn open_stored(
    state: &HttpState,
    stored: assistant_runtime::StoredChatFile,
) -> Result<(File, AssistantChatFile, OwnedSemaphorePermit), RuntimeErrorInfo> {
    let permit = host::permit(state)?;
    host::read(move || {
        let file = files::open_resolved(Path::new(&stored.blob_path), false)?;
        if file.metadata().map_err(files::error)?.len() != stored.file.size_bytes {
            return Err(resource_unavailable());
        }
        Ok((file, stored.file, permit))
    })
    .await
}

type Opened = Result<(File, AssistantChatFile, OwnedSemaphorePermit), RuntimeErrorInfo>;

fn download_opened(opened: Opened) -> Response {
    match opened {
        Ok((file, info, permit)) => host::download(file, Path::new(&info.original_name), permit),
        Err(e) => resource_error(e),
    }
}

async fn preview_opened(opened: Opened, headers: HeaderMap) -> Response {
    let (file, info, permit) = match opened {
        Ok(result) => result,
        Err(e) => return resource_error(e),
    };
    preview_verified_file(
        file,
        &info.original_name,
        info.size_bytes,
        info.media_type.as_deref(),
        permit,
        headers,
    )
    .await
}

pub(in crate::http) async fn download_assistant_chat_file(
    State(state): State<HttpState>,
    Extension(services): Extension<Arc<ReadyServices>>,
    RoutePath(ids): RoutePath<(String, String)>,
) -> Response {
    download_opened(open(&state, &services, ids).await)
}

pub(in crate::http) async fn preview_assistant_chat_file(
    State(state): State<HttpState>,
    Extension(services): Extension<Arc<ReadyServices>>,
    RoutePath(ids): RoutePath<(String, String)>,
    headers: HeaderMap,
) -> Response {
    preview_opened(open(&state, &services, ids).await, headers).await
}

pub(in crate::http) async fn download_assistant_group_file(
    State(state): State<HttpState>,
    Extension(services): Extension<Arc<ReadyServices>>,
    RoutePath(ids): RoutePath<(String, String)>,
) -> Response {
    download_opened(open_group(&state, &services, ids).await)
}

pub(in crate::http) async fn preview_assistant_group_file(
    State(state): State<HttpState>,
    Extension(services): Extension<Arc<ReadyServices>>,
    RoutePath(ids): RoutePath<(String, String)>,
    headers: HeaderMap,
) -> Response {
    preview_opened(open_group(&state, &services, ids).await, headers).await
}

async fn open_confirmation(
    state: &HttpState,
    services: &ReadyServices,
    (assistant, confirmation, file_index): (String, String, usize),
) -> Result<
    (
        assistant_runtime::OpenedConfirmationAttachment,
        OwnedSemaphorePermit,
    ),
    RuntimeErrorInfo,
> {
    let assistant_id =
        AssistantId::new(assistant).map_err(|_| invalid_request("invalid assistant identity"))?;
    let confirmation_id = AssistantConfirmationId::new(confirmation)
        .map_err(|_| invalid_request("invalid confirmation identity"))?;
    let permit = host::permit(state)?;
    let opened = services
        .runtime
        .open_confirmation_attachment(&assistant_id, &confirmation_id, file_index)
        .await
        .map_err(|e| e.to_protocol_info())?;
    Ok((opened, permit))
}

/// 待确认附件下载：每次读取经 Runtime 重算 SHA-256 校验，提交后被改写则拒绝返回。
pub(in crate::http) async fn download_assistant_confirmation_file(
    State(state): State<HttpState>,
    Extension(services): Extension<Arc<ReadyServices>>,
    RoutePath(ids): RoutePath<(String, String, usize)>,
) -> Response {
    match open_confirmation(&state, &services, ids).await {
        Ok((opened, permit)) => {
            host::download(opened.file, Path::new(&opened.original_name), permit)
        }
        Err(e) => resource_error(e),
    }
}

/// 待确认附件预览：与 IM 附件共用预览与 `.docx` 文本抽取路径，每次读取前先完成哈希校验。
pub(in crate::http) async fn preview_assistant_confirmation_file(
    State(state): State<HttpState>,
    Extension(services): Extension<Arc<ReadyServices>>,
    RoutePath(ids): RoutePath<(String, String, usize)>,
    headers: HeaderMap,
) -> Response {
    let (opened, permit) = match open_confirmation(&state, &services, ids).await {
        Ok(result) => result,
        Err(e) => return resource_error(e),
    };
    preview_verified_file(
        opened.file,
        &opened.original_name,
        opened.size_bytes,
        opened.media_type.as_deref(),
        permit,
        headers,
    )
    .await
}

async fn preview_verified_file(
    file: File,
    original_name: &str,
    size_bytes: u64,
    media_type: Option<&str>,
    permit: OwnedSemaphorePermit,
    headers: HeaderMap,
) -> Response {
    if (original_name.to_ascii_lowercase().ends_with(".docx")
        && !media_type.is_some_and(|mime| mime.starts_with("image/")))
        || media_type
            == Some("application/vnd.openxmlformats-officedocument.wordprocessingml.document")
    {
        if size_bytes > MAX_IMAGE_PREVIEW_BYTES {
            return resource_error(too_large());
        }
        return match host::read(move || {
            let _permit = permit;
            word_text(file)
        })
        .await
        {
            Ok(text) => (
                [
                    (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
                    (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                ],
                text,
            )
                .into_response(),
            Err(e) => resource_error(e),
        };
    }
    match media_type
        .and_then(previewable_media_type)
        .or_else(|| preview_media_type(original_name))
    {
        Some(mime) => preview_open_file(file, mime, headers, Some(permit)).await,
        None => resource_error(not_previewable()),
    }
}

fn too_large() -> RuntimeErrorInfo {
    RuntimeErrorInfo::new(RuntimeErrorCode::ResourceTooLarge, "文件超过预览大小限制。")
}
fn not_previewable() -> RuntimeErrorInfo {
    RuntimeErrorInfo::new(
        RuntimeErrorCode::ResourceNotPreviewable,
        "暂不支持该文件的内容预览。",
    )
}

/// 只读取 Word 主文档的文字与段落，不解包至磁盘，也不访问文档内引用的外部资源。
fn word_text(file: File) -> Result<String, RuntimeErrorInfo> {
    let mut archive = zip::ZipArchive::new(file).map_err(|_| not_previewable())?;
    let part = archive
        .by_name("word/document.xml")
        .map_err(|_| not_previewable())?;
    if part.size() > MAX_TEXT_PREVIEW_BYTES {
        return Err(too_large());
    }
    let mut xml = Vec::new();
    part.take(MAX_TEXT_PREVIEW_BYTES + 1)
        .read_to_end(&mut xml)
        .map_err(|_| not_previewable())?;
    if xml.len() as u64 > MAX_TEXT_PREVIEW_BYTES {
        return Err(too_large());
    }
    let mut reader = Reader::from_reader(xml.as_slice());
    let mut text_run = false;
    let mut text = String::new();
    loop {
        match reader.read_event().map_err(|_| not_previewable())? {
            Event::Start(e) if e.local_name().as_ref() == b"t" => text_run = true,
            Event::End(e) if e.local_name().as_ref() == b"t" => text_run = false,
            Event::End(e) if e.local_name().as_ref() == b"p" => text.push('\n'),
            Event::Empty(e) => match e.local_name().as_ref() {
                b"tab" => text.push('\t'),
                b"br" | b"cr" => text.push('\n'),
                _ => {}
            },
            Event::Text(e) if text_run => {
                text.push_str(&e.xml10_content().map_err(|_| not_previewable())?)
            }
            Event::CData(e) if text_run => {
                text.push_str(&e.decode().map_err(|_| not_previewable())?)
            }
            Event::GeneralRef(e) if text_run => {
                if let Some(ch) = e.resolve_char_ref().map_err(|_| not_previewable())? {
                    text.push(ch);
                } else {
                    let name = e.decode().map_err(|_| not_previewable())?;
                    text.push_str(
                        quick_xml::escape::resolve_predefined_entity(&name)
                            .ok_or_else(not_previewable)?,
                    );
                }
            }
            Event::DocType(_) => return Err(not_previewable()),
            Event::Eof => break,
            _ => {}
        }
    }
    if text.trim().is_empty() {
        return Err(not_previewable());
    }
    Ok(text)
}
