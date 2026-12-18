use std::path::{Path, PathBuf};

use assistant_protocol::{AssistantId, AttachmentId, SessionId, WorkspaceId};

use super::{AcceptedInput, NewStoredInput, NewStoredSession, StoredGoal, StoredSession};

/// 域分隔符固定摘要语义，避免未来把普通文件内容摘要误当成 Blob 身份。
const HASH_DOMAIN: &[u8] = b"ez-assistant-attachment-v1\0";

/// 创建已写入原始文件名帧的 SHA-256；调用方随后按顺序写入文件字节。
///
/// 文件名长度使用大端 u64 编码，避免文件名与正文直接拼接产生边界歧义。
pub fn attachment_blob_hasher(original_name: &str) -> sha2::Sha256 {
    use sha2::{Digest, Sha256};
    let name = original_name.as_bytes();
    let mut hasher = Sha256::new();
    hasher.update(HASH_DOMAIN);
    hasher.update((name.len() as u64).to_be_bytes());
    hasher.update(name);
    hasher
}

/// Workspace 的持久化生命周期。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StoredWorkspaceLifecycle {
    Active,
    Removed,
}

/// Host Store 恢复或写入完成的 Workspace 投影。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredWorkspace {
    pub workspace_id: WorkspaceId,
    pub label: String,
    /// Host canonicalize 后保存的可选用户目录；`None` 时实际工作位置是 `agent_directory`。
    pub user_directory: Option<String>,
    pub additional_directories: Vec<String>,
    pub agent_directory: String,
    pub lifecycle: StoredWorkspaceLifecycle,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub removed_at_ms: Option<i64>,
    /// 新建它的助理；助理删除时置空。
    pub created_by: Option<AssistantId>,
}

impl StoredWorkspace {
    /// 返回新 Session 和目录消费者应使用的非空实际工作位置。
    pub fn effective_working_directory(&self) -> &str {
        self.user_directory
            .as_deref()
            .unwrap_or(self.agent_directory.as_str())
    }
}

/// Attachment 的正文及 Session 稳定视图是否可供 Agent 读取。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StoredAttachmentState {
    Ready,
    Unavailable,
}

/// Host Store 恢复或写入完成的 Attachment 事实。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredAttachment {
    pub attachment_id: AttachmentId,
    pub session_id: SessionId,
    pub original_name: String,
    /// 由原始文件名和文件字节共同计算的 Blob 身份摘要。
    pub blob_hash: String,
    pub size_bytes: u64,
    /// Host 按文件签名检测的实际 MIME；旧 Blob 可以为空。
    pub media_type: Option<String>,
    pub agent_readable_path: String,
    pub state: StoredAttachmentState,
    pub created_at_ms: i64,
}

/// Host 已流式接收并校验、等待 Store 原子完成的 Attachment 上传。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NewAttachmentUpload {
    pub attachment_id: AttachmentId,
    pub session_id: SessionId,
    pub original_name: String,
    pub staging_path: String,
    /// 由原始文件名和文件字节共同计算的 Blob 身份摘要。
    pub blob_hash: String,
    pub size_bytes: u64,
    pub media_type: Option<String>,
    pub created_at_ms: i64,
}

/// 新会话首次发送需要由同一 Store 业务操作提交的完整事实。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NewStoredSessionMaterialization {
    pub schedule_execution_id: Option<assistant_protocol::ScheduleExecutionId>,
    pub session: NewStoredSession,
    pub attachments: Vec<NewAttachmentUpload>,
    pub input: NewStoredInput,
}

/// Store 已可靠提交或按 materialization key 恢复的首次发送结果。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredSessionMaterialization {
    pub session: StoredSession,
    pub attachments: Vec<StoredAttachment>,
    pub accepted: AcceptedInput,
    pub goal: Option<StoredGoal>,
}

/// 生成 Session Attachment 稳定视图路径。
///
/// Runtime 用它在可靠提交前冻结规范 `FileReference`，Host Store 使用同一约定创建实际视图。
pub fn attachment_stable_view_path(
    attachment_directory: &Path,
    attachment_id: &AttachmentId,
    original_name: &str,
) -> PathBuf {
    attachment_directory
        .join(attachment_id.as_str())
        .join(safe_attachment_display_name(original_name))
}

fn safe_attachment_display_name(name: &str) -> String {
    let mut result = String::new();
    for character in name.chars() {
        let character = if character.is_control() {
            '_'
        } else {
            character
        };
        if result.len() + character.len_utf8() > 180 {
            break;
        }
        result.push(character);
    }
    if result.is_empty() || result == "." || result == ".." {
        "attachment".to_owned()
    } else {
        result
    }
}

/// Runtime 请求 Store 登记或按 canonical path 恢复 Workspace。
///
/// 主目录已登记时，主人的登记覆盖名称与附加目录并恢复已移除的记录；助理的登记
/// （`created_by` 非空）原样返回已有记录，不修改也不恢复，由调用方按生命周期处理。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NewWorkspaceRegistration {
    pub workspace_id: WorkspaceId,
    pub label: String,
    pub requested_primary_directory: Option<String>,
    pub requested_additional_directories: Vec<String>,
    pub changed_at_ms: i64,
    pub created_by: Option<AssistantId>,
}

/// Runtime 请求 Store 更新一条 Workspace 的完整当前元数据。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceUpdate {
    pub workspace_id: WorkspaceId,
    pub label: String,
    pub requested_primary_directory: Option<String>,
    pub requested_additional_directories: Vec<String>,
    pub changed_at_ms: i64,
}

/// Runtime 请求 Store 假删 Workspace。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceRemoval {
    pub workspace_id: WorkspaceId,
    pub changed_at_ms: i64,
}

/// Runtime 请求 Store 按稳定 ID 恢复 Workspace。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceRestoration {
    pub workspace_id: WorkspaceId,
    pub changed_at_ms: i64,
}
