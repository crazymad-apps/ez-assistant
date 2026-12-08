//! 助理事项与定时汇总进度的存储 DTO（v0.36.0 F05）。
//!
//! 事项由接待会话登记，主控查看；可见范围由 Runtime 计算后以 [`MatterFilter`] 传入，
//! Store 只按过滤条件读写，不判断会话身份。

use assistant_protocol::{AssistantContactId, AssistantId, SessionId};
use serde::{Deserialize, Serialize};

/// 单条事项摘要的字节上限。
pub const MAX_MATTER_SUMMARY_BYTES: usize = 1024;
/// 进展与承诺各自的字节上限。
pub const MAX_MATTER_DETAIL_BYTES: usize = 2048;
/// 单个助理同时未结束（进行中或等待主人）的事项上限。
pub const MAX_OPEN_MATTERS: usize = 1000;
/// `save_matter` 的 `InvalidInput` 消息，Runtime 据此给出不同的工具错误。
pub const MATTER_ASSISTANT_MISSING: &str = "assistant does not exist";
pub const MATTER_MISSING: &str = "matter does not exist";
pub const MATTER_LIMIT_REACHED: &str = "open matter limit reached";

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MatterStatus {
    Open,
    WaitingOwner,
    Done,
    Dropped,
}

impl MatterStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::WaitingOwner => "waiting_owner",
            Self::Done => "done",
            Self::Dropped => "dropped",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "open" => Self::Open,
            "waiting_owner" => Self::WaitingOwner,
            "done" => Self::Done,
            "dropped" => Self::Dropped,
            _ => return None,
        })
    }

    /// 计入未结束上限的状态。
    pub fn is_open(self) -> bool {
        matches!(self, Self::Open | Self::WaitingOwner)
    }
}

/// 一条事项。`requester_contact_id` 为空表示主人本人在群里提出。
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct StoredMatter {
    pub matter_id: String,
    pub assistant_id: AssistantId,
    pub requester_contact_id: Option<AssistantContactId>,
    pub place_contact_id: AssistantContactId,
    pub summary: String,
    pub status: MatterStatus,
    pub progress: String,
    pub promises: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub revision: u64,
}

/// 会话可见的事项范围。
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MatterFilter {
    /// 主控：该助理全部事项。
    All,
    /// 私聊：此人提出的事项，含在群里提出的。
    Requester(AssistantContactId),
    /// 群：本群的事项。
    Place(AssistantContactId),
}

impl MatterFilter {
    pub fn admits(&self, matter: &StoredMatter) -> bool {
        match self {
            Self::All => true,
            Self::Requester(id) => matter.requester_contact_id.as_ref() == Some(id),
            Self::Place(id) => &matter.place_contact_id == id,
        }
    }
}

#[derive(Clone, Debug)]
pub struct MatterQuery {
    pub assistant_id: AssistantId,
    pub filter: MatterFilter,
    /// 只取此时间之后更新过的事项。
    pub updated_after_ms: Option<i64>,
    /// 按最后更新时间倒序返回的条数上限。
    pub limit: u32,
}

/// 新建或按修订号更新一条事项。
#[derive(Clone, Debug)]
pub enum MatterChange {
    /// 新建；`matter.revision` 必须为 1。
    Create { matter: StoredMatter },
    /// 只能更新 `filter` 可见的事项。
    Update {
        assistant_id: AssistantId,
        matter_id: String,
        filter: MatterFilter,
        expected_revision: u64,
        summary: String,
        status: MatterStatus,
        progress: String,
        promises: String,
        updated_at_ms: i64,
    },
}

/// 一个活动助理的汇总进度。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MatterDigestState {
    pub assistant_id: AssistantId,
    pub controller_session_id: SessionId,
    /// 0 表示关闭。
    pub interval_minutes: u32,
    /// 已汇总到的事项更新时间。
    pub watermark_ms: i64,
    pub last_run_ms: Option<i64>,
}

/// 一次汇总：推进水位与运行时间；有变化时同一事务接纳送给主控的输入。
#[derive(Clone, Debug)]
pub struct MatterDigestCommit {
    pub assistant_id: AssistantId,
    pub watermark_ms: i64,
    pub ran_at_ms: i64,
    pub input: Option<Box<crate::NewStoredInput>>,
}
