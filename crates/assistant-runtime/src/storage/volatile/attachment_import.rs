//! 易失 Store 只持有附件元数据；在一次锁内发布整批映射，失败不会留下部分接纳。
use super::*;
use crate::{ChatFileSource, ImportSessionFiles};
use std::path::Path;

pub(super) fn opened_hash(
    name: &str,
    file: &mut std::fs::File,
) -> Result<(String, u64, Option<String>), StoreError> {
    use sha2::Digest;
    use std::io::Read;
    let mut hasher = crate::attachment_blob_hasher(name);
    let mut size = 0;
    let mut buffer = [0u8; 64 * 1024];
    let mut header = Vec::with_capacity(512);
    loop {
        let read = file.read(&mut buffer).map_err(|e| {
            StoreError::with_source(StoreErrorKind::Unavailable, "file read failed", e)
        })?;
        if read == 0 {
            break;
        }
        header.extend_from_slice(&buffer[..read.min(512 - header.len())]);
        hasher.update(&buffer[..read]);
        size += read as u64;
    }
    let media = infer::get(&header).map(|kind| kind.mime_type().to_owned());
    Ok((format!("{:x}", hasher.finalize()), size, media))
}

/// 已打开文件在 Store 锁外固定字节身份，附件引用在锁内核对来源。
enum PreparedFile {
    Replay,
    Attachment(AttachmentId),
    Blob {
        name: String,
        hash: String,
        size: u64,
        media: Option<String>,
    },
}

impl PreparedFile {
    async fn prepare(source: ChatFileSource) -> Result<Self, StoreError> {
        match source {
            ChatFileSource::ImportReceiptOnly => Ok(Self::Replay),
            ChatFileSource::SessionAttachment(id) => Ok(Self::Attachment(id)),
            ChatFileSource::Upload(u) => Ok(Self::Blob {
                name: u.original_name,
                hash: u.blob_hash,
                size: u.size_bytes,
                media: u.media_type,
            }),
            ChatFileSource::Opened {
                original_name,
                mut file,
            } => tokio::task::spawn_blocking(move || {
                let (hash, size, media) = opened_hash(&original_name, &mut file)?;
                Ok(Self::Blob {
                    name: original_name,
                    hash,
                    size,
                    media,
                })
            })
            .await
            .map_err(|e| {
                StoreError::with_source(StoreErrorKind::Unavailable, "file read interrupted", e)
            })?,
        }
    }

    fn target_attachment(
        self,
        state: &State,
        from: &SessionId,
        target: &StoredSession,
        id: AttachmentId,
        created_at_ms: i64,
    ) -> Result<StoredAttachment, StoreError> {
        let (name, hash, size, media) = match self {
            Self::Blob {
                name,
                hash,
                size,
                media,
            } => (name, hash, size, media),
            Self::Attachment(source) => {
                let a = state
                    .attachments
                    .get(&source)
                    .filter(|a| &a.session_id == from && a.state == StoredAttachmentState::Ready)
                    .ok_or_else(|| conflict("source attachment unavailable"))?;
                (
                    a.original_name.clone(),
                    a.blob_hash.clone(),
                    a.size_bytes,
                    a.media_type.clone(),
                )
            }
            Self::Replay => return Err(conflict("import receipt no longer exists")),
        };
        let path = crate::attachment_stable_view_path(
            Path::new(&target.environment.session_attachment_directory),
            &id,
            &name,
        );
        Ok(StoredAttachment {
            attachment_id: id,
            session_id: target.session_id.clone(),
            original_name: name,
            agent_readable_path: path.to_string_lossy().into_owned(),
            blob_hash: hash,
            size_bytes: size,
            media_type: media,
            state: StoredAttachmentState::Ready,
            created_at_ms,
        })
    }
}

impl VolatileRuntimeStore {
    pub(super) async fn import_session_files_inner(
        &self,
        request: ImportSessionFiles,
    ) -> Result<Vec<StoredAttachment>, StoreError> {
        let mut files = Vec::with_capacity(request.files.len());
        for (id, source) in request.files {
            // 命中回执后无需读取源文件。跨 await 后在最终接纳点重新检查权威映射。
            let prepared = if self.lock()?.file_imports.contains_key(&id) {
                PreparedFile::Replay
            } else {
                PreparedFile::prepare(source).await?
            };
            files.push((id, prepared));
        }
        let mut state = self.lock()?;
        let target = state
            .sessions
            .get(&request.session_id)
            .filter(|s| s.lifecycle == StoredSessionLifecycle::Active)
            .ok_or_else(|| conflict("target session is unavailable"))?;
        let mut imports = BTreeMap::new();
        let mut added: BTreeMap<AttachmentId, StoredAttachment> = BTreeMap::new();
        let mut result = Vec::with_capacity(files.len());
        for (id, file) in files {
            if let Some(actual) = imports.get(&id).or_else(|| state.file_imports.get(&id)) {
                let attachment = added
                    .get(actual)
                    .or_else(|| state.attachments.get(actual))
                    .filter(|a| a.session_id == request.session_id)
                    .ok_or_else(|| conflict("invalid import receipt"))?;
                result.push(attachment.clone());
                continue;
            }
            let candidate = file.target_attachment(
                &state,
                &request.source_session_id,
                target,
                id.clone(),
                request.created_at_ms,
            )?;
            let existing = added
                .values()
                .chain(state.attachments.values())
                .find(|a| a.session_id == request.session_id && a.blob_hash == candidate.blob_hash);
            let actual = if let Some(existing) = existing {
                existing.clone()
            } else {
                if state.attachments.contains_key(&id) {
                    return Err(conflict("attachment ID is occupied"));
                }
                added.insert(id.clone(), candidate.clone());
                candidate
            };
            imports.insert(id, actual.attachment_id.clone());
            result.push(actual);
        }
        state.file_imports.extend(imports);
        state.attachments.extend(added);
        Ok(result)
    }
}
