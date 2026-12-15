//! 助理右侧栏的只读查询：私聊文件列表与聊天内容搜索。
//!
//! 两个查询都限定在同一个未在删除的助理内，借助 `(assistant_id, sequence)` 索引按顺序号倒序分页。
//! 单个私聊的规模下用 `LIKE` 匹配即可，不引入全文索引（F03 技术方案第五节）。

use assistant_protocol::{
    AssistantChatFile, AssistantChatFileEntry, AssistantChatSender, AssistantFileId, AssistantId,
    AssistantMessageId,
};
use assistant_runtime::{ChatBrowse, ChatBrowseResult, ChatSearchRow};
use rusqlite::params;

use super::{file_meta, sql_error};
use crate::storage::{StorageEngine, StorageResult, invalid_data};

/// 转义 `LIKE` 的通配符，使关键字按字面匹配；转义符为反斜杠。
fn like_pattern(query: &str) -> String {
    let mut pattern = String::with_capacity(query.len() + 2);
    pattern.push('%');
    for c in query.chars() {
        if matches!(c, '%' | '_' | '\\') {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern.push('%');
    pattern
}

fn sender(raw: &str) -> StorageResult<AssistantChatSender> {
    match raw {
        "owner" => Ok(AssistantChatSender::Owner),
        "contact" => Ok(AssistantChatSender::Contact),
        "assistant" => Ok(AssistantChatSender::Assistant),
        _ => Err(invalid_data("invalid chat sender")),
    }
}

impl StorageEngine {
    pub(in crate::storage) fn browse_chat(
        &self,
        assistant_id: AssistantId,
        browse: ChatBrowse,
    ) -> StorageResult<ChatBrowseResult> {
        match browse {
            ChatBrowse::Files {
                images_only,
                before,
                limit,
            } => self.chat_file_page(&assistant_id, images_only, before, limit),
            ChatBrowse::Search {
                query,
                before,
                limit,
            } => self.search_chat(&assistant_id, &query, before, limit),
        }
    }

    fn chat_file_page(
        &self,
        id: &AssistantId,
        images_only: bool,
        before: Option<assistant_protocol::AssistantChatFileCursor>,
        limit: u32,
    ) -> StorageResult<ChatBrowseResult> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT f.file_id,f.original_name,b.size_bytes,b.media_type,
                        m.message_id,m.sequence,f.position,m.sender,m.created_at_ms
                 FROM assistant_chat_files f
                 JOIN assistant_chat_messages m ON m.message_id=f.message_id
                 JOIN attachment_blobs b ON b.blob_hash=f.blob_hash
                 WHERE f.assistant_id=?1 AND m.assistant_id=?1 AND m.contact_id IS NULL
                   AND EXISTS(SELECT 1 FROM assistants WHERE assistant_id=?1 AND deleting_at_ms IS NULL)
                   AND (?2 IS NULL OR m.sequence<?2 OR (m.sequence=?2 AND f.position>?3))
                   AND (?4=0 OR b.media_type LIKE 'image/%')
                 ORDER BY m.sequence DESC, f.position ASC LIMIT ?5",
            )
            .map_err(sql_error)?;
        let mut rows = statement
            .query(params![
                id.as_str(),
                before.map(|cursor| cursor.sequence),
                before.map(|cursor| cursor.position),
                images_only,
                limit
            ])
            .map_err(sql_error)?;
        let mut files = Vec::new();
        while let Some(row) = rows.next().map_err(sql_error)? {
            files.push(AssistantChatFileEntry {
                file: file_meta(row)?,
                message_id: AssistantMessageId::new(row.get::<_, String>(4).map_err(sql_error)?)
                    .map_err(|_| invalid_data("invalid chat message identity"))?,
                sequence: row.get(5).map_err(sql_error)?,
                position: row.get(6).map_err(sql_error)?,
                sender: sender(&row.get::<_, String>(7).map_err(sql_error)?)?,
                created_at_ms: row.get(8).map_err(sql_error)?,
            });
        }
        Ok(ChatBrowseResult::Files(files))
    }

    fn search_chat(
        &self,
        id: &AssistantId,
        query: &str,
        before: Option<i64>,
        limit: u32,
    ) -> StorageResult<ChatBrowseResult> {
        // 图文消息的文字在 parts_json 的 text 片段中；旧消息只有 body_text。
        let mut statement = self
            .connection
            .prepare(
                "SELECT h.message_id,h.sequence,h.sender,h.created_at_ms,h.text_hit,
                        f.file_id,f.original_name,b.size_bytes,b.media_type FROM (
                    SELECT m.message_id,m.sequence,m.sender,m.created_at_ms,
                      COALESCE(
                        (SELECT json_extract(j.value,'$.text')
                           FROM json_each(CASE WHEN json_valid(m.parts_json) THEN m.parts_json ELSE '[]' END) j
                          WHERE json_extract(j.value,'$.type')='text'
                            AND json_extract(j.value,'$.text') LIKE ?2 ESCAPE '\\'
                          LIMIT 1),
                        CASE WHEN m.body_text LIKE ?2 ESCAPE '\\' THEN m.body_text END) AS text_hit,
                      (SELECT f.position FROM assistant_chat_files f
                        WHERE f.message_id=m.message_id AND f.original_name LIKE ?2 ESCAPE '\\'
                        ORDER BY f.position LIMIT 1) AS file_hit
                    FROM assistant_chat_messages m
                    WHERE m.assistant_id=?1 AND m.contact_id IS NULL AND (?3 IS NULL OR m.sequence<?3)
                      AND EXISTS(SELECT 1 FROM assistants WHERE assistant_id=?1 AND deleting_at_ms IS NULL)
                 ) h
                 LEFT JOIN assistant_chat_files f ON f.message_id=h.message_id AND f.position=h.file_hit
                 LEFT JOIN attachment_blobs b ON b.blob_hash=f.blob_hash
                 WHERE h.text_hit IS NOT NULL OR h.file_hit IS NOT NULL
                 ORDER BY h.sequence DESC LIMIT ?4",
            )
            .map_err(sql_error)?;
        let mut rows = statement
            .query(params![id.as_str(), like_pattern(query), before, limit])
            .map_err(sql_error)?;
        let mut hits = Vec::new();
        while let Some(row) = rows.next().map_err(sql_error)? {
            hits.push(ChatSearchRow {
                message_id: AssistantMessageId::new(row.get::<_, String>(0).map_err(sql_error)?)
                    .map_err(|_| invalid_data("invalid chat message identity"))?,
                sequence: row.get(1).map_err(sql_error)?,
                sender: sender(&row.get::<_, String>(2).map_err(sql_error)?)?,
                created_at_ms: row.get(3).map_err(sql_error)?,
                text: row.get(4).map_err(sql_error)?,
                file: match row.get::<_, Option<String>>(5).map_err(sql_error)? {
                    Some(file_id) => Some(AssistantChatFile {
                        file_id: AssistantFileId::new(file_id)
                            .map_err(|_| invalid_data("invalid chat file identity"))?,
                        original_name: row.get(6).map_err(sql_error)?,
                        size_bytes: u64::try_from(row.get::<_, i64>(7).map_err(sql_error)?)
                            .map_err(|_| invalid_data("invalid chat file size"))?,
                        media_type: row.get(8).map_err(sql_error)?,
                    }),
                    None => None,
                },
            });
        }
        Ok(ChatBrowseResult::Search(hits))
    }
}

#[cfg(test)]
mod tests {
    use super::like_pattern;

    #[test]
    fn like_pattern_matches_wildcards_literally() {
        assert_eq!(like_pattern("50%_off\\"), "%50\\%\\_off\\\\%");
    }
}
