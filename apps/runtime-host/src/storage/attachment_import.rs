//! 工作会话和助理协作共用的文件交接。目标 Session 独立持有附件，原始交接身份用于重试。
use std::path::Path;

use assistant_protocol::AttachmentId;
use assistant_runtime::{
    ChatFileSource, ImportSessionFiles, StoreError, StoredAttachment, StoredAttachmentState,
};
use rusqlite::{OptionalExtension, params};

use super::{
    StorageEngine, StorageResult, attachment_io, database_write_error, filesystem, invalid_data,
};

fn sql(error: rusqlite::Error) -> StoreError {
    database_write_error("session file import could not be persisted", error)
}

impl StorageEngine {
    /// 单一 Store worker 串行执行，来源会话权限由 Runtime 在发起交接前校验。
    /// Blob 先固化，附件与映射在同一事务提交。失败留下的无引用正文由启动恢复回收。
    /// 可重建的视图在提交后建立，崩溃重试先读映射，无须重新访问原文件。
    pub(super) fn import_session_files(
        &mut self,
        request: ImportSessionFiles,
    ) -> StorageResult<Vec<StoredAttachment>> {
        let tx = self.connection.unchecked_transaction().map_err(sql)?;
        let dir: String = tx.query_row(
            "SELECT r.attachment_directory FROM session_resources r JOIN sessions s USING(session_id)
             WHERE s.session_id=?1 AND s.lifecycle='active'",
            [request.session_id.as_str()], |row| row.get(0),
        ).optional().map_err(sql)?.ok_or_else(|| invalid_data("target session is unavailable"))?;
        let mut attachments = Vec::with_capacity(request.files.len());
        for (id, source) in request.files {
            filesystem::validate_attachment_component(&id)?;
            let existing: Option<String> = tx
                .query_row(
                    "SELECT attachment_id FROM assistant_file_imports WHERE import_id=?1",
                    [id.as_str()],
                    |r| r.get(0),
                )
                .optional()
                .map_err(sql)?;
            let attachment = if let Some(existing) = existing {
                let existing = AttachmentId::new(existing)
                    .map_err(|_| invalid_data("invalid imported attachment ID"))?;
                self.attachment_by_id(&existing)?
                    .filter(|a| a.session_id == request.session_id)
                    .ok_or_else(|| invalid_data("import receipt belongs to another target"))?
            } else {
                let attachment = self.register_session_file(
                    &request.source_session_id,
                    &request.session_id,
                    &id,
                    source,
                    Path::new(&dir),
                    request.created_at_ms,
                )?;
                tx.execute(
                    "INSERT INTO assistant_file_imports(import_id,attachment_id) VALUES(?1,?2)",
                    params![id.as_str(), attachment.attachment_id.as_str()],
                )
                .map_err(sql)?;
                attachment
            };
            attachments.push(attachment);
        }
        tx.commit().map_err(sql)?;
        for attachment in &mut attachments {
            self.validate_or_repair_attachment(attachment)?;
            if attachment.state != StoredAttachmentState::Ready {
                self.connection
                    .execute(
                        "UPDATE attachments SET state='ready' WHERE attachment_id=?1",
                        [attachment.attachment_id.as_str()],
                    )
                    .map_err(sql)?;
                attachment.state = StoredAttachmentState::Ready;
            }
        }
        Ok(attachments)
    }

    /// 在本批事务内登记目标引用，交接和普通上传共享 (session_id, blob_hash) 唯一约束。
    fn register_session_file(
        &self,
        source_session: &assistant_protocol::SessionId,
        target: &assistant_protocol::SessionId,
        import_id: &AttachmentId,
        source: ChatFileSource,
        directory: &Path,
        created_at: i64,
    ) -> StorageResult<StoredAttachment> {
        let (name, hash, size, media, relative) =
            self.resolve_session_file_source(source_session.as_str(), source)?;
        attachment_io::validate_original_name(&name)?;
        attachment_io::validate_blob_hash(&hash)?;
        if let Some(existing) = self.attachment_by_blob_hash(target, &hash)? {
            return Ok(existing);
        }
        self.connection.execute("INSERT INTO attachment_blobs(blob_hash,size_bytes,relative_path,media_type,created_at_ms)
             VALUES(?1,?2,?3,?4,?5) ON CONFLICT(blob_hash) DO NOTHING",
             params![hash,size,relative,media,created_at]).map_err(sql)?;
        let view = attachment_io::stable_view_path(directory, import_id, &name);
        let path = view
            .to_str()
            .ok_or_else(|| invalid_data("imported attachment path must be UTF-8"))?;
        let changed = self.connection.execute(
            "INSERT INTO attachments(attachment_id,session_id,blob_hash,original_name,agent_readable_path,state,created_at_ms)
             SELECT ?1,?2,blob_hash,?3,?4,'unavailable',?5 FROM attachment_blobs WHERE blob_hash=?6 AND relative_path=?7 AND size_bytes=?8",
            params![import_id.as_str(), target.as_str(), name,path,created_at,hash,relative,size],
        ).map_err(sql)?;
        if changed != 1 {
            return Err(invalid_data("inconsistent imported blob metadata"));
        }
        self.attachment_by_id(import_id)?
            .ok_or_else(|| invalid_data("imported attachment missing"))
    }
}
