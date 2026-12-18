//! 助理主控工具使用冻结的来源身份。新建只登记空会话，派工与执行分别接纳。
use super::{AssistantRuntime, assistant::lookup_assistant, controller::delivery_idempotency_key};
use crate::{
    AssistantLookup, RuntimeError, RuntimeResult, SessionRole, SessionSummaryQuery,
    StoredAssistant, session::SessionController,
};
use assistant_protocol::{
    AssistantId, CustomAgentSelection, CustomAgentSnapshot, IdempotencyKey, InputId, RunId,
    SessionId, ToolCallId, WorkspaceId,
};
use std::sync::{Arc, Weak};

const SESSION_PREFIX: &str = "work_";
/// 统计已归档会话时每页读取的数量。
const ARCHIVED_PAGE: u32 = 200;
/// 列出的最近归档会话数。
const ARCHIVED_SHOWN: usize = 20;

/// 工作会话身份由 Runtime 派生。事件发布的同步边界可据此屏蔽内部执行流。
pub(crate) fn is_work_session(id: &SessionId) -> bool {
    id.as_str().starts_with(SESSION_PREFIX)
}

mod files;
mod peers;
mod questions;
mod retention;
mod tools;
mod workspaces;
pub(super) use files::{import_files, report_files};
pub(super) use tools::work_tool_set;

pub(super) struct NewWorkSession {
    pub(super) session_id: SessionId,
    pub(super) owner: AssistantId,
    pub(super) specialist: Option<CustomAgentSnapshot>,
    /// 接待会话及其工作会话所属的联系人；主人一侧为空。
    pub(super) contact_id: Option<assistant_protocol::AssistantContactId>,
}

#[derive(Clone)]
pub(super) struct WorkController {
    pub(super) runtime: Weak<AssistantRuntime>,
    pub(super) owner: AssistantId,
    pub(super) session: Arc<SessionController>,
    pub(super) run: RunId,
    pub(super) chain: InputId,
    /// 本轮由人的来信直接触发时才有；用于待确认事项写明群里的发言人。
    pub(super) reply: Option<Arc<super::assistant_chat::publish::ChatReply>>,
}

#[derive(serde::Serialize)]
pub(in crate::runtime) struct WorkSummary {
    session_id: SessionId,
    title: String,
    workspace_id: Option<WorkspaceId>,
    specialist: Option<CustomAgentSelection>,
    running: Option<bool>,
    queued: usize,
    pending_questions: Option<Vec<PendingQuestion>>,
}

#[derive(serde::Serialize)]
pub(in crate::runtime) struct WorkList {
    sessions: Vec<WorkSummary>,
    archived_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    archived: Option<Vec<ArchivedWork>>,
}

#[derive(serde::Serialize)]
struct ArchivedWork {
    session_id: SessionId,
    title: String,
    workspace_id: Option<WorkspaceId>,
    archived_at: Option<String>,
}

#[derive(serde::Serialize)]
struct PendingQuestion {
    request_id: String,
    mode: assistant_protocol::FeedbackMode,
    questions: Vec<assistant_protocol::FeedbackQuestion>,
}

impl WorkController {
    fn runtime(&self) -> RuntimeResult<Arc<AssistantRuntime>> {
        self.runtime
            .upgrade()
            .ok_or(RuntimeError::ControllerUnavailable)
    }

    pub(super) async fn assistant(
        &self,
        runtime: &AssistantRuntime,
    ) -> RuntimeResult<StoredAssistant> {
        if self
            .session
            .lock_state()?
            .active_run
            .as_ref()
            .is_none_or(|active| active.run_id != self.run || active.cancellation.is_cancelled())
        {
            return Err(RuntimeError::ControllerUnavailable);
        }
        if self.session.assistant_id.as_ref() != Some(&self.owner)
            || self.session.role()? != SessionRole::Controller
        {
            return Err(RuntimeError::ControllerUnavailable);
        }
        let assistant = lookup_assistant(
            runtime.store.as_ref(),
            AssistantLookup::Id(self.owner.clone()),
        )
        .await?
        .ok_or(RuntimeError::ControllerUnavailable)?;
        if let Some(contact_id) = &self.session.contact_id {
            let valid_reception = runtime
                .store
                .assistant_contacts(self.owner.clone())
                .await
                .map_err(|e| RuntimeError::from_store("verify reception controller", e))?
                .into_iter()
                .any(|contact| {
                    &contact.contact_id == contact_id
                        && contact.reception_session_id.as_ref() == Some(self.session.id())
                });
            if !valid_reception {
                return Err(RuntimeError::ControllerUnavailable);
            }
        } else if assistant.controller_session_id != *self.session.id() {
            return Err(RuntimeError::ControllerUnavailable);
        }
        Ok(assistant)
    }

    /// 接待会话的工具上下文，供待确认事项写明提出人。
    pub(super) fn reception_context(&self) -> super::assistant_reception::ReceptionToolContext {
        super::assistant_reception::ReceptionToolContext {
            runtime: self.runtime.clone(),
            assistant_id: self.owner.clone(),
            session: self.session.clone(),
            run_id: self.run.clone(),
            reply: self.reply.clone(),
        }
    }

    fn key(&self, call: &ToolCallId) -> RuntimeResult<IdempotencyKey> {
        delivery_idempotency_key(self.session.id(), &self.run, call)
    }

    pub(in crate::runtime) async fn create(
        &self,
        title: String,
        workspace_id: Option<WorkspaceId>,
        specialist: Option<CustomAgentSelection>,
        key: &IdempotencyKey,
    ) -> RuntimeResult<SessionId> {
        let runtime = self.runtime()?;
        // 自行办理的工作会话只使用私有会话目录；委托办理按助理设置，可用主人的工作区。
        let workspace_id = match &self.session.contact_id {
            Some(contact) if !runtime.delegates_work(&self.owner, contact).await? => None,
            _ => workspace_id,
        };
        let _operation = runtime.operation_gate.read().await;
        runtime.ensure_running()?;
        let _assistant = runtime.assistant_mutation_gate.lock().await;
        let assistant = self.assistant(&runtime).await?.item.assistant;
        let session_id =
            SessionId::new(format!("{SESSION_PREFIX}{}", key.as_str())).map_err(|_| {
                RuntimeError::InternalStateUnavailable {
                    component: "work session id",
                }
            })?;
        let query = SessionSummaryQuery {
            assistant_id: Some(self.owner.clone()),
            contact_id: self.session.contact_id.clone(),
            session_id: Some(session_id.clone()),
            filter: assistant_protocol::SessionListFilter::All,
            role: Some(assistant_protocol::SessionRoleSnapshot::Standard),
            ..Default::default()
        };
        if !runtime
            .store
            .query_session_summaries(query)
            .await
            .map_err(|e| RuntimeError::from_store("find work creation receipt", e))?
            .is_empty()
        {
            return Ok(session_id);
        }
        let title = title.trim();
        if title.is_empty() || title.chars().count() > AssistantRuntime::MAX_SESSION_TITLE_CHARS {
            return Err(RuntimeError::InvalidRequest {
                reason: "会话标题需要 1 到 80 个字符",
            });
        }
        let specialist = if let Some(agent) = specialist {
            if !assistant.specialist_agents.contains(&agent) {
                return Err(RuntimeError::InvalidRequest {
                    reason: "助理未配备指定来源的专业智能体",
                });
            }
            Some(
                runtime
                    .freeze_session_agent(&agent, workspace_id.as_ref(), |status| {
                        status != assistant_protocol::AgentDependencyStatus::Available
                    })
                    .await
                    .map_err(|error| match error {
                        RuntimeError::ConfigurationUnavailable => RuntimeError::InvalidRequest {
                            reason: "指定来源的专业智能体或其依赖不可用，请核对配备和依赖",
                        },
                        other => other,
                    })?,
            )
        } else {
            None
        };
        let _workspace = runtime.workspace_mutation_gate.lock().await;
        if self.rows(&runtime).await?.len() >= crate::MAX_ASSISTANT_WORK_SESSIONS {
            return Err(retention::work_session_limit());
        }
        runtime
            .create_owned_session(
                assistant_protocol::CreateSessionRequest {
                    title: Some(title.into()),
                    workspace_id,
                    model_selection: assistant.work_model_selection.or(assistant.model_selection),
                },
                SessionRole::Standard,
                title,
                None,
                Some(NewWorkSession {
                    owner: self.owner.clone(),
                    session_id: session_id.clone(),
                    specialist,
                    // 工作会话归属创建它的主控：接待会话创建的属于该联系人。
                    contact_id: self.session.contact_id.clone(),
                }),
            )
            .await?;
        Ok(session_id)
    }

    async fn rows(
        &self,
        runtime: &AssistantRuntime,
    ) -> RuntimeResult<Vec<assistant_protocol::SessionSummary>> {
        runtime
            .active_work_sessions(&self.owner, self.session.contact_id.as_ref())
            .await
    }

    /// 已归档的工作会话数量，以及按归档时间从近到远的最近几个。
    ///
    /// 只要数量时读一页即止，数量因此最多为一页；要列表时读完全部，
    /// 否则创建较早、最近才归档的会话会漏掉。
    async fn archived(
        &self,
        runtime: &AssistantRuntime,
        with_rows: bool,
    ) -> RuntimeResult<(usize, Option<Vec<ArchivedWork>>)> {
        let mut rows = Vec::new();
        let mut offset = 0;
        loop {
            let page = runtime
                .store
                .query_session_summaries(SessionSummaryQuery {
                    assistant_id: Some(self.owner.clone()),
                    contact_id: self.session.contact_id.clone(),
                    role: Some(assistant_protocol::SessionRoleSnapshot::Standard),
                    filter: assistant_protocol::SessionListFilter::Archived,
                    offset,
                    limit: ARCHIVED_PAGE,
                    ..Default::default()
                })
                .await
                .map_err(|e| RuntimeError::from_store("list archived work sessions", e))?;
            let is_last = page.len() < ARCHIVED_PAGE as usize;
            rows.extend(
                page.into_iter()
                    .filter(|row| is_work_session(&row.session_id)),
            );
            if is_last || !with_rows {
                break;
            }
            offset += ARCHIVED_PAGE;
        }
        let count = rows.len();
        if !with_rows {
            return Ok((count, None));
        }
        rows.sort_by_key(|row| std::cmp::Reverse(row.archived_at_ms));
        rows.truncate(ARCHIVED_SHOWN);
        let recent = rows
            .into_iter()
            .map(|row| ArchivedWork {
                session_id: row.session_id,
                title: row.title,
                workspace_id: row.workspace_id,
                archived_at: row
                    .archived_at_ms
                    .and_then(super::subscriptions::local_time),
            })
            .collect();
        Ok((count, Some(recent)))
    }

    async fn list(&self, include_archived: bool) -> RuntimeResult<WorkList> {
        let runtime = self.runtime()?;
        self.assistant(&runtime).await?;
        let mut rows = Vec::new();
        for row in self.rows(&runtime).await? {
            let status = execution_status(&runtime, &self.owner, &row).await;
            if !status.active {
                continue;
            }
            let pending = status.requests.map(|requests| {
                requests
                    .into_iter()
                    .filter(|r| r.status == assistant_protocol::FeedbackStatus::Pending)
                    .map(|r| PendingQuestion {
                        request_id: r.request_id,
                        mode: r.mode,
                        questions: r.questions,
                    })
                    .collect()
            });
            rows.push(WorkSummary {
                session_id: row.session_id,
                title: row.title,
                workspace_id: row.workspace_id,
                specialist: row.custom_agent,
                running: status.running,
                queued: status.queued,
                pending_questions: pending,
            });
        }
        let (archived_count, archived) = self.archived(&runtime, include_archived).await?;
        Ok(WorkList {
            sessions: rows,
            archived_count,
            archived,
        })
    }

    pub(super) async fn target(
        &self,
        runtime: &AssistantRuntime,
        id: &SessionId,
    ) -> RuntimeResult<Arc<SessionController>> {
        if !is_work_session(id) {
            return Err(RuntimeError::SessionNotFound {
                session_id: id.clone(),
            });
        }
        let query = SessionSummaryQuery {
            assistant_id: Some(self.owner.clone()),
            contact_id: self.session.contact_id.clone(),
            session_id: Some(id.clone()),
            filter: assistant_protocol::SessionListFilter::All,
            role: Some(assistant_protocol::SessionRoleSnapshot::Standard),
            ..Default::default()
        };
        if runtime
            .store
            .query_session_summaries(query)
            .await
            .map_err(|e| RuntimeError::from_store("verify work session owner", e))?
            .is_empty()
        {
            return Err(RuntimeError::SessionNotFound {
                session_id: id.clone(),
            });
        }
        runtime.session_loader.prepare_scoped(id, true).await
    }

    async fn archive(&self, id: &SessionId) -> RuntimeResult<()> {
        let runtime = self.runtime()?;
        let _op = runtime.operation_gate.read().await;
        self.assistant(&runtime).await?;
        let target = self.target(&runtime, id).await?;
        let _mutation = target.mutation().await;
        if target.lock_state()?.lifecycle == assistant_protocol::SessionLifecycle::Archived {
            return Ok(());
        }
        // 先在同一变更锁下取消当轮，再关闭队列。归档事实可阻止后续重启领取。
        runtime.cancel_pending_feedback_locked(&target).await?;
        let active = target
            .lock_state()?
            .active_run
            .as_ref()
            .map(|r| r.run_id.clone());
        if let Some(id) = active {
            runtime.cancel_active_run_locked(&target, &id).await?;
        }
        runtime
            .commit_work_session_archive(&target, super::now_ms()?)
            .await
    }
}

/// 助理名下会话的当前执行状态，供派工工具的工作会话列表与调试图谱共用。
pub(in crate::runtime) struct ExecutionStatus {
    /// 已加载时取内存生命周期；未加载时按 Store 摘要。
    pub(in crate::runtime) active: bool,
    /// 未加载的会话不在执行；状态锁不可读时为空。
    pub(in crate::runtime) running: Option<bool>,
    pub(in crate::runtime) queued: usize,
    /// 全部提问（含已结束的）；读取失败时为空。
    pub(in crate::runtime) requests: Option<Vec<assistant_protocol::FeedbackRequestSnapshot>>,
}

/// 已加载并准备执行的会话读内存状态，否则用 Store 摘要与提问记录。只读；读取失败只记日志并留空对应项。
pub(in crate::runtime) async fn execution_status(
    runtime: &AssistantRuntime,
    owner: &AssistantId,
    row: &assistant_protocol::SessionSummary,
) -> ExecutionStatus {
    let mut status = ExecutionStatus {
        active: row.lifecycle == assistant_protocol::SessionLifecycle::Active,
        running: Some(false),
        queued: row.queued_input_count as usize,
        requests: None,
    };
    match runtime.session_loader.cached(&row.session_id) {
        Ok(Some(session)) => match session.lock_state() {
            Ok(state) => {
                status.active = state.lifecycle == assistant_protocol::SessionLifecycle::Active;
                status.running = Some(state.active_run.is_some());
                if state.execution_prepared {
                    status.queued = state
                        .inputs
                        .values()
                        .filter(|i| i.stored.state == crate::StoredInputState::Queued)
                        .count();
                    status.requests = Some(state.feedback.values().cloned().collect());
                }
            }
            Err(error) => {
                status.running = None;
                eprintln!(
                    "event=work_execution_state_unreadable assistant_id={owner} session_id={} error={error}",
                    row.session_id
                );
            }
        },
        Ok(None) => {}
        Err(error) => {
            status.running = None;
            eprintln!(
                "event=work_execution_state_unreadable assistant_id={owner} session_id={} error={error}",
                row.session_id
            );
        }
    }
    if status.requests.is_none() {
        match runtime.store.load_feedback(&row.session_id).await {
            Ok(rows) => status.requests = Some(rows),
            Err(error) => eprintln!(
                "event=work_questions_unreadable assistant_id={owner} session_id={} error={error}",
                row.session_id
            ),
        }
    }
    status
}
