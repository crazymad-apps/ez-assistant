//! 助理右侧栏的只读浏览：私聊文件与图片、查找聊天内容。
//!
//! 只读取 IM 表与 IM 文件，不涉及助理内部会话；助理不存在或正在删除时按「不存在」处理。

use assistant_protocol::{
    AssistantChatSearchHit, ListAssistantChatFilesRequest, ListAssistantChatFilesResult,
    SearchAssistantChatRequest, SearchAssistantChatResult,
};

use super::super::AssistantRuntime;
use crate::{ChatBrowse, ChatBrowseResult, RuntimeError, RuntimeResult};

const MAX_FILES_PAGE: u32 = 100;
const DEFAULT_FILES_PAGE: u32 = 60;
const MAX_SEARCH_PAGE: u32 = 50;
const DEFAULT_SEARCH_PAGE: u32 = 20;
const MAX_QUERY_CHARS: usize = 100;
/// 摘要在关键字前后保留的字符数。
const EXCERPT_BEFORE: usize = 24;
const EXCERPT_AFTER: usize = 64;

fn invalid(reason: &'static str) -> RuntimeError {
    RuntimeError::InvalidRequest { reason }
}

impl AssistantRuntime {
    /// 按时间倒序列出私聊中已随消息发送的文件；`images_only` 只取图片。
    ///
    /// # Errors
    /// 助理不存在或正在删除、分页参数无效或 Store 不可用时返回错误。
    pub async fn list_assistant_chat_files(
        &self,
        request: ListAssistantChatFilesRequest,
    ) -> RuntimeResult<ListAssistantChatFilesResult> {
        self.chat_assistant(&request.assistant_id).await?;
        let limit = request.limit.unwrap_or(DEFAULT_FILES_PAGE);
        if !(1..=MAX_FILES_PAGE).contains(&limit)
            || request.before.is_some_and(|cursor| cursor.sequence <= 0)
        {
            return Err(invalid("invalid assistant chat file page"));
        }
        let ChatBrowseResult::Files(mut files) = self
            .store
            .browse_chat(
                request.assistant_id,
                ChatBrowse::Files {
                    images_only: request.images_only,
                    before: request.before,
                    limit: limit + 1,
                },
            )
            .await
            .map_err(|e| RuntimeError::from_store("list assistant chat files", e))?
        else {
            return Err(RuntimeError::InternalStateUnavailable {
                component: "assistant chat file browse",
            });
        };
        let more = files.len() > limit as usize;
        files.truncate(limit as usize);
        let next_cursor = files.last().filter(|_| more).map(|entry| {
            assistant_protocol::AssistantChatFileCursor {
                sequence: entry.sequence,
                position: entry.position,
            }
        });
        Ok(ListAssistantChatFilesResult { files, next_cursor })
    }

    /// 按关键字搜索本私聊的消息文字与文件名，结果按时间倒序，文字命中给出关键字附近的摘要。
    ///
    /// # Errors
    /// 助理不存在或正在删除、关键字为空或过长、分页参数无效或 Store 不可用时返回错误。
    pub async fn search_assistant_chat(
        &self,
        request: SearchAssistantChatRequest,
    ) -> RuntimeResult<SearchAssistantChatResult> {
        self.chat_assistant(&request.assistant_id).await?;
        let query = request.query.trim().to_owned();
        if query.is_empty() || query.chars().count() > MAX_QUERY_CHARS {
            return Err(invalid("search query must contain 1 to 100 characters"));
        }
        let limit = request.limit.unwrap_or(DEFAULT_SEARCH_PAGE);
        if !(1..=MAX_SEARCH_PAGE).contains(&limit)
            || request.before_sequence.is_some_and(|n| n <= 0)
        {
            return Err(invalid("invalid assistant chat search page"));
        }
        let ChatBrowseResult::Search(mut rows) = self
            .store
            .browse_chat(
                request.assistant_id,
                ChatBrowse::Search {
                    query: query.clone(),
                    before: request.before_sequence,
                    limit: limit + 1,
                },
            )
            .await
            .map_err(|e| RuntimeError::from_store("search assistant chat", e))?
        else {
            return Err(RuntimeError::InternalStateUnavailable {
                component: "assistant chat search",
            });
        };
        let more = rows.len() > limit as usize;
        rows.truncate(limit as usize);
        let next_cursor = rows.last().filter(|_| more).map(|row| row.sequence);
        let hits = rows
            .into_iter()
            .map(|row| AssistantChatSearchHit {
                excerpt: row.text.as_deref().map(|text| excerpt(text, &query)),
                message_id: row.message_id,
                sequence: row.sequence,
                sender: row.sender,
                created_at_ms: row.created_at_ms,
                file: row.file,
            })
            .collect();
        Ok(SearchAssistantChatResult { hits, next_cursor })
    }
}

/// 截取关键字附近的一段文字，空白合并为单个空格；截断处加省略号。
/// 匹配只忽略 ASCII 大小写，与 Store 的 `LIKE` 口径一致；找不到时从开头截取。
fn excerpt(text: &str, query: &str) -> String {
    let chars: Vec<char> = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .collect();
    let needle: Vec<char> = query.chars().map(|c| c.to_ascii_lowercase()).collect();
    let start = (0..chars.len().saturating_sub(needle.len()).saturating_add(1))
        .find(|&i| {
            chars[i..]
                .iter()
                .zip(&needle)
                .all(|(a, b)| a.to_ascii_lowercase() == *b)
                && chars.len() - i >= needle.len()
        })
        .unwrap_or(0);
    let from = start.saturating_sub(EXCERPT_BEFORE);
    let to = (start + needle.len() + EXCERPT_AFTER).min(chars.len());
    let mut result = String::new();
    if from > 0 {
        result.push('…');
    }
    result.extend(&chars[from..to]);
    if to < chars.len() {
        result.push('…');
    }
    result
}

#[cfg(test)]
mod tests {
    use super::excerpt;

    #[test]
    fn excerpt_keeps_the_keyword_with_context_and_marks_truncation() {
        let text = format!("{}运费单列{}", "前".repeat(40), "后".repeat(100));
        let cut = excerpt(&text, "运费");
        assert!(cut.starts_with('…') && cut.ends_with('…'));
        assert!(cut.contains("运费单列"));
        assert_eq!(
            excerpt("Quote   Table\nready", "table"),
            "Quote Table ready"
        );
        assert_eq!(excerpt("短文字", "不存在"), "短文字");
    }
}
