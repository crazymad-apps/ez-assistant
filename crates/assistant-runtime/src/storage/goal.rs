//! Goal 控制器的持久化边界 DTO。

use agent_types::{FileReferencesPart, MessageId, TextPart, UserMessage};
use assistant_protocol::{GoalId, InputId, McpServerKey, RunId, SessionId};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", content = "part", rename_all = "snake_case")]
pub enum StoredGoalObjectivePart {
    Text(TextPart),
    FileReferences(FileReferencesPart),
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StoredGoalObjective {
    pub source_message_id: MessageId,
    pub payload: Vec<StoredGoalObjectivePart>,
    pub payload_hash: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StoredGoalState {
    Running,
    Paused,
    Completed,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StoredGoalPauseReason {
    Blocked {
        summary: String,
    },
    UserStopped,
    RunLimitReached,
    /// 仅用于读取已发布版本的暂停原因；当前执行不再产生该原因。
    TokenLimitReached,
    ConsecutiveFailures,
    RecoveryRequired,
    Forked,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StoredGoalBudget {
    pub max_runs: u32,
    /// 已发布 schema 的遗留列，仅作存储往返；不进入执行限制或公开投影。
    pub max_total_tokens: u64,
    pub max_consecutive_failures: u32,
    pub used_runs: u32,
    pub used_total_tokens: u64,
    pub usage_complete: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StoredGoal {
    pub goal_id: GoalId,
    pub session_id: SessionId,
    pub objective: StoredGoalObjective,
    /// Goal 自动续跑继承的用户 MCP 选择；不包含目录、权限或连接状态。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_server_key: Option<McpServerKey>,
    pub state: StoredGoalState,
    pub pause_reason: Option<StoredGoalPauseReason>,
    pub generation: u64,
    pub turn: u32,
    pub budget: StoredGoalBudget,
    pub consecutive_failures: u32,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub completed_at_ms: Option<i64>,
}

/// 用户停止当前 Goal 所需的 CAS 事实。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GoalStop {
    pub session_id: SessionId,
    pub goal_id: GoalId,
    pub expected_generation: u64,
    pub stopped_goal: StoredGoal,
}

/// Stop 事务对排队 continuation 与活动 Run 的权威处理结果。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GoalStopResult {
    pub goal: StoredGoal,
    pub removed_input_ids: Vec<InputId>,
    pub cancelling_run_id: Option<RunId>,
}

/// 清除暂停或已完成 Goal 控制器所需的 CAS 事实。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GoalClear {
    pub session_id: SessionId,
    pub goal_id: GoalId,
    pub expected_generation: u64,
}

/// 将暂存的用户输入绑定到恢复后的 Goal generation。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GoalHeldInputResume {
    pub session_id: SessionId,
    pub input_id: InputId,
    pub expected_goal_id: GoalId,
    pub expected_generation: u64,
    pub resumed_goal: StoredGoal,
    pub message: UserMessage,
    /// 认领主控送达的任务时以它开始新 Goal（第一代），此时会话没有 Goal（已完成的 Goal 在结算时
    /// 已删除）；`expected_*` 为新 Goal 的标识与第 0 代。只接受主控送达的排队输入。
    pub starts_goal: bool,
    /// 主控送达的任务沿派工时的答复路线；直接用户输入为空。
    pub reply_route: Option<crate::ReplyRoute>,
}

impl GoalHeldInputResume {
    /// 直接用户输入沿自身通道返回；主控送达的任务沿派工时的答复路线。
    pub fn binding(&self) -> super::GoalInputBinding {
        super::GoalInputBinding {
            goal_id: self.resumed_goal.goal_id.clone(),
            generation: self.resumed_goal.generation,
            turn: self.resumed_goal.turn,
            reply_route: self.reply_route.clone(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GoalHeldInputResumeResult {
    pub goal: StoredGoal,
    pub input: crate::StoredInput,
    pub run: Option<crate::StoredRun>,
}
