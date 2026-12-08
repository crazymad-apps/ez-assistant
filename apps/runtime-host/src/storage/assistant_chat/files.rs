//! IM 拥有独立文件身份。转交只给同一主控建立稳定附件视图，下载来自 IM 的 Blob 引用。
use super::*;
use crate::storage::{attachment_io, internal_error};
use assistant_runtime::{
    ChatFileLink, ChatFileSource, NewChatFile, StagedBlobUpload, StoredAttachment,
    StoredAttachmentState, StoredChatFile,
};
use sha2::Digest;
use std::{
    io::{Read, Write},
    path::Path,
};

impl StorageEngine {
    pub(in crate::storage) fn save_chat_file(
        &mut self,
        request: NewChatFile,
    ) -> StorageResult<AssistantChatFile> {
        // 来源会话必须属于该助理；未指定时为主人的主控。
        let controller: String = self
            .connection
            .query_row(
                "SELECT s.session_id FROM assistants a JOIN sessions s USING(assistant_id)
             WHERE a.assistant_id=?1 AND a.deleting_at_ms IS NULL
               AND CASE WHEN ?2 IS NULL THEN s.role='controller' AND s.contact_id IS NULL
                        ELSE s.session_id=?2 END",
                params![
                    request.assistant_id.as_str(),
                    request.source_session.as_ref().map(|id| id.as_str())
                ],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql_error)?
            .ok_or_else(invalid_reference)?;
        let (name, hash, size, media_type, relative) =
            self.resolve_session_file_source(&controller, request.source)?;
        let size_bytes = u64::try_from(size).map_err(|_| invalid_data("invalid chat file size"))?;
        let tx = self.connection.transaction().map_err(sql_error)?;
        tx.execute(
            "INSERT INTO attachment_blobs(blob_hash,size_bytes,relative_path,media_type,created_at_ms)
             VALUES(?1,?2,?3,?4,?5) ON CONFLICT(blob_hash) DO NOTHING",
            params![hash, size, relative, media_type, request.created_at_ms],
        ).map_err(sql_error)?;
        let inserted = tx.execute(
            "INSERT INTO assistant_chat_files(file_id,assistant_id,original_name,blob_hash,created_at_ms)
             SELECT ?1,?2,?3,blob_hash,?5 FROM attachment_blobs
             WHERE blob_hash=?4 AND relative_path=?6 AND size_bytes=?7",
            params![request.file_id.as_str(), request.assistant_id.as_str(), name, hash,
                request.created_at_ms, relative, size],
        ).map_err(sql_error)?;
        if inserted != 1 {
            return Err(invalid_data("inconsistent chat blob metadata"));
        }
        tx.commit().map_err(sql_error)?;
        Ok(AssistantChatFile {
            file_id: request.file_id,
            original_name: name,
            size_bytes,
            media_type,
        })
    }

    /// 仅从发送方会话解析已有附件。已打开的文件通过与 IM 发布相同的路径固化正文。
    pub(in crate::storage) fn resolve_session_file_source(
        &self,
        source_session: &str,
        source: ChatFileSource,
    ) -> StorageResult<(String, String, i64, Option<String>, String)> {
        Ok(match source {
            ChatFileSource::ImportReceiptOnly => return Err(invalid_reference()),
            ChatFileSource::SessionAttachment(id) => self
                .connection
                .query_row(
                    "SELECT a.original_name,a.blob_hash,b.size_bytes,b.media_type,b.relative_path
                     FROM attachments a JOIN attachment_blobs b USING(blob_hash)
                     WHERE attachment_id=?1 AND session_id=?2 AND state='ready'",
                    params![id.as_str(), source_session],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )
                .optional()
                .map_err(sql_error)?
                .ok_or_else(invalid_reference)?,
            ChatFileSource::Upload(upload) => self.import_chat_blob(upload)?,
            ChatFileSource::Opened {
                original_name,
                mut file,
            } => {
                attachment_io::validate_original_name(&original_name)?;
                let (upload, _guard) =
                    stage_open_file(&self.upload_staging_directory, original_name, &mut file)?;
                self.import_chat_blob(upload)?
            }
        })
    }

    pub(in crate::storage) fn import_chat_blob(
        &self,
        upload: StagedBlobUpload,
    ) -> StorageResult<(String, String, i64, Option<String>, String)> {
        let staging = Path::new(&upload.staging_path);
        attachment_io::validate_original_name(&upload.original_name)?;
        attachment_io::validate_blob_hash(&upload.blob_hash)?;
        attachment_io::validate_staging_path(
            &self.upload_staging_directory,
            staging,
            upload.size_bytes,
        )?;
        attachment_io::validate_staging_hash(staging, &upload.original_name, &upload.blob_hash)?;
        let data = self.blobs_directory.parent().expect("blobs inside data");
        let (relative, _) = attachment_io::ensure_blob(
            data,
            staging,
            &upload.original_name,
            &upload.blob_hash,
            upload.size_bytes,
        )?;
        Ok((
            upload.original_name,
            upload.blob_hash,
            i64::try_from(upload.size_bytes).map_err(|_| invalid_reference())?,
            upload.media_type,
            relative.to_string_lossy().into_owned(),
        ))
    }

    pub(in crate::storage) fn get_chat_file(
        &self,
        id: AssistantId,
        file_id: AssistantFileId,
    ) -> StorageResult<Option<StoredChatFile>> {
        let mut stmt = self.connection.prepare(
            "SELECT f.file_id,f.original_name,b.size_bytes,b.media_type,b.blob_hash,b.relative_path
            FROM assistant_chat_files f JOIN attachment_blobs b USING(blob_hash) JOIN assistants a USING(assistant_id)
            WHERE a.assistant_id=?1 AND f.file_id=?2 AND a.deleting_at_ms IS NULL").map_err(sql_error)?;
        let mut rows = stmt
            .query(params![id.as_str(), file_id.as_str()])
            .map_err(sql_error)?;
        let Some(row) = rows.next().map_err(sql_error)? else {
            return Ok(None);
        };
        let file = file_meta(row)?;
        let hash: String = row.get(4).map_err(sql_error)?;
        let registered: String = row.get(5).map_err(sql_error)?;
        self.verified_chat_file(file, hash, &registered).map(Some)
    }

    /// 校验登记的 Blob 路径与实际文件，返回交付时保存的副本。聊天与群文件共用。
    pub(in crate::storage) fn verified_chat_file(
        &self,
        file: AssistantChatFile,
        hash: String,
        registered: &str,
    ) -> StorageResult<StoredChatFile> {
        attachment_io::validate_blob_hash(&hash)?;
        let relative = attachment_io::blob_relative_path(&hash, &file.original_name);
        if Path::new(registered) != relative {
            return Err(invalid_data("invalid chat blob path"));
        }
        let path = self
            .blobs_directory
            .parent()
            .expect("blobs inside data")
            .join(relative);
        let metadata = std::fs::symlink_metadata(&path)
            .map_err(|e| internal_error("chat blob could not be opened", e))?;
        if !metadata.file_type().is_file() || metadata.len() != file.size_bytes {
            return Err(invalid_data("chat blob is unavailable"));
        }
        Ok(StoredChatFile {
            file,
            blob_hash: hash,
            blob_path: path.to_string_lossy().into_owned(),
        })
    }

    pub(in crate::storage) fn link_chat_file(
        &mut self,
        link: ChatFileLink,
    ) -> StorageResult<StoredAttachment> {
        let dir: String = self.connection.query_row(
            "SELECT r.attachment_directory FROM session_resources r JOIN sessions s USING(session_id)
             WHERE s.session_id=?1 AND s.assistant_id=?2 AND s.role='controller'",
            params![link.session_id.as_str(), link.assistant_id.as_str()], |row| row.get(0),
        ).optional().map_err(sql_error)?.ok_or_else(invalid_reference)?;
        let file = self
            .get_chat_file(link.assistant_id, link.file_id)?
            .ok_or_else(invalid_reference)?;
        self.attach_chat_file(
            &link.session_id,
            &dir,
            file,
            link.attachment_id,
            link.created_at_ms,
        )
    }

    /// 在会话附件目录登记文件的稳定视图；同一内容已登记时返回原附件。聊天与群文件共用。
    pub(in crate::storage) fn attach_chat_file(
        &mut self,
        session_id: &assistant_protocol::SessionId,
        dir: &str,
        file: StoredChatFile,
        attachment_id: assistant_protocol::AttachmentId,
        created_at_ms: i64,
    ) -> StorageResult<StoredAttachment> {
        if let Some(existing) = self.attachment_by_blob_hash(session_id, &file.blob_hash)? {
            return Ok(existing);
        }
        let view = attachment_io::stable_view_path(
            Path::new(dir),
            &attachment_id,
            &file.file.original_name,
        );
        let created =
            attachment_io::ensure_stable_view(&view, &file.blob_hash, &file.file.original_name)?;
        let path = view.to_string_lossy().into_owned();
        if let Err(error) = self.connection.execute(
            "INSERT INTO attachments(attachment_id,session_id,blob_hash,original_name,agent_readable_path,state,created_at_ms)
            VALUES(?1,?2,?3,?4,?5,'ready',?6)",params![attachment_id.as_str(),session_id.as_str(),file.blob_hash,file.file.original_name,path,created_at_ms]) {
            if created {
                let _ = std::fs::remove_file(&view);
            }
            return Err(database_write_error("chat attachment could not be registered", error));
        }
        Ok(StoredAttachment {
            attachment_id,
            session_id: session_id.clone(),
            original_name: file.file.original_name,
            blob_hash: file.blob_hash,
            size_bytes: file.file.size_bytes,
            media_type: file.file.media_type,
            agent_readable_path: path,
            state: StoredAttachmentState::Ready,
            created_at_ms,
        })
    }
}

fn stage_open_file(
    dir: &Path,
    name: String,
    file: &mut std::fs::File,
) -> StorageResult<(StagedBlobUpload, tempfile::NamedTempFile)> {
    let io_error = |e| internal_error("publish file could not be staged", e);
    let mut staging = tempfile::Builder::new()
        .suffix(".part")
        .tempfile_in(dir)
        .map_err(io_error)?;
    let mut hasher = crate::attachment_hash::new_hasher(&name);
    let mut size = 0;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buf).map_err(io_error)?;
        if read == 0 {
            break;
        }
        size += read as u64;
        if size > crate::http::MAX_ATTACHMENT_BYTES {
            return Err(invalid_reference());
        }
        staging.write_all(&buf[..read]).map_err(io_error)?;
        hasher.update(&buf[..read]);
    }
    staging.as_file().sync_all().map_err(io_error)?;
    let media_type = crate::image::sniff_media_type(staging.path())
        .map_err(|_| invalid_data("cannot inspect published file"))?;
    Ok((
        StagedBlobUpload {
            original_name: name,
            staging_path: staging.path().to_string_lossy().into_owned(),
            blob_hash: format!("{:x}", hasher.finalize()),
            size_bytes: size,
            media_type: Some(media_type),
        },
        staging,
    ))
}
