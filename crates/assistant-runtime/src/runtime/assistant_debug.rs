//! v0.37.1 助理调试视图：按一个助理汇总图谱、分页读取助理间来往记录、以调试口径读取会话，
//! 以及清空助理名下的会话。除清空外全部只读；清空沿用通用清空的全部步骤。

use super::{
    AssistantRuntime, SessionAccess,
    assistant::lookup_assistant,
    assistant_work::{execution_status, is_work_session},
};
use crate::{
    AssistantLookup, MatterFilter, MatterQuery, PeerExchangeQuery, RuntimeError, RuntimeResult,
    SessionSummaryQuery, StoredWorkspaceLifecycle,
};
use std::collections::BTreeSet;

use assistant_protocol::{
    AssistantContactId, AssistantDebugContact, AssistantDebugGraph, AssistantDebugMatterStatus,
    AssistantDebugReadRequest, AssistantDebugReadResult, AssistantDebugSession,
    AssistantDebugSessionKind, AssistantDebugWorkspace, AssistantId, AssistantPeerExchangeCursor,
    AssistantPeerExchangePage, ClearSessionRequest, ClearSessionResult, ContextPageRequest,
    FeedbackStatus, GetAssistantDebugGraphRequest, ListAssistantPeerExchangesRequest,
    ListSchedulesRequest, ScheduleOwner, SessionListFilter, SessionRoleSnapshot,
};

/// 每一侧（主人或一位联系人）最多列出的归档会话数；活动会话全部列出。
const ARCHIVED_SESSIONS_PER_SIDE: u32 = 20;
/// 每一侧活动会话的读取上限，远大于工作会话上限，只防异常数据撑大响应。
const ACTIVE_SESSIONS_PER_SIDE: u32 = 200;
const DEFAULT_EXCHANGE_LIMIT: u32 = 50;
const MAX_EXCHANGE_LIMIT: u32 = 200;
/// 汇总未汇总事项时的读取上限，与未结束事项上限一致。
const MATTER_SCAN_LIMIT: u32 = crate::MAX_OPEN_MATTERS as u32;
const SCHEDULE_PAGE_LIMIT: u32 = 50;

impl AssistantRuntime {
    /// 汇总一个助理的会话、联系人、来往助理、所在群与计划。
    ///
    /// # Errors
    /// 助理不存在或 Store 不可用时失败。
    pub async fn get_assistant_debug_graph(
        &self,
        request: GetAssistantDebugGraphRequest,
    ) -> RuntimeResult<AssistantDebugGraph> {
        self.ensure_running()?;
        let assistant_id = request.assistant_id;
        lookup_assistant(
            self.store.as_ref(),
            AssistantLookup::Id(assistant_id.clone()),
        )
        .await?
        .ok_or(RuntimeError::AssistantNotFound)?;

        let channels = self.assistant_channels(Some(&assistant_id)).await?;
        let stored_contacts = self
            .store
            .assistant_contacts(assistant_id.clone())
            .await
            .map_err(|source| RuntimeError::from_store("read assistant contacts", source))?;
        let confirmations = self.contact_confirmations.list(&assistant_id)?;
        let watermark = self
            .store
            .matter_digest_states()
            .await
            .map_err(|source| RuntimeError::from_store("read matter digest states", source))?
            .into_iter()
            .find(|state| state.assistant_id == assistant_id)
            .map(|state| state.watermark_ms);
        let matters = self
            .store
            .assistant_matters(MatterQuery {
                assistant_id: assistant_id.clone(),
                filter: MatterFilter::All,
                updated_after_ms: watermark,
                limit: MATTER_SCAN_LIMIT,
            })
            .await
            .map_err(|source| RuntimeError::from_store("read assistant matters", source))?;

        let mut sessions = self.debug_sessions(&assistant_id, None).await?;
        let mut contacts = Vec::new();
        for contact in stored_contacts {
            let Some(channel) = channels
                .iter()
                .find(|channel| channel.channel_id == contact.channel_id)
            else {
                continue;
            };
            sessions.extend(
                self.debug_sessions(&assistant_id, Some(&contact.contact_id))
                    .await?,
            );
            let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
            contacts.push(AssistantDebugContact {
                reception_mode: contact.reception(channel).mode,
                unsummarized_matter_count: count(
                    matters
                        .iter()
                        .filter(|matter| {
                            matter.requester_contact_id.as_ref() == Some(&contact.contact_id)
                                || matter.place_contact_id == contact.contact_id
                        })
                        .count(),
                ),
                pending_confirmation_count: count(
                    confirmations
                        .iter()
                        .filter(|item| item.contact_id == contact.contact_id)
                        .count(),
                ),
                contact: assistant_protocol::AssistantContactSnapshot {
                    contact_id: contact.contact_id,
                    channel_id: contact.channel_id,
                    platform: channel.platform,
                    display_name: contact.display_name,
                    last_message_at_ms: contact.last_message_at_ms,
                    group_reception: contact.group_reception,
                },
            });
        }

        let peers = self
            .store
            .assistant_peer_summaries(assistant_id.clone())
            .await
            .map_err(|source| RuntimeError::from_store("read assistant peers", source))?;
        let groups = self
            .list_assistant_groups()
            .await?
            .groups
            .into_iter()
            .filter(|group| group.members.contains(&assistant_id))
            .collect();
        let schedules = self
            .list_schedules(ListSchedulesRequest {
                page: Some(ContextPageRequest {
                    offset: None,
                    limit: Some(SCHEDULE_PAGE_LIMIT),
                }),
                owner: Some(ScheduleOwner::Assistant {
                    assistant_id: assistant_id.clone(),
                }),
            })
            .await?
            .schedules;
        let matters = matters
            .into_iter()
            .map(|matter| assistant_protocol::AssistantDebugMatter {
                matter_id: matter.matter_id,
                requester_contact_id: matter.requester_contact_id,
                place_contact_id: matter.place_contact_id,
                summary: matter.summary,
                status: match matter.status {
                    crate::MatterStatus::Open => AssistantDebugMatterStatus::Open,
                    crate::MatterStatus::WaitingOwner => AssistantDebugMatterStatus::WaitingOwner,
                    crate::MatterStatus::Done => AssistantDebugMatterStatus::Done,
                    crate::MatterStatus::Dropped => AssistantDebugMatterStatus::Dropped,
                },
                progress: matter.progress,
                promises: matter.promises,
                updated_at_ms: matter.updated_at_ms,
            })
            .collect();
        let workspaces = self.debug_workspaces(&sessions)?;
        Ok(AssistantDebugGraph {
            assistant_id,
            sessions,
            contacts,
            peers,
            groups,
            schedules,
            matters,
            workspaces,
        })
    }

    /// 会话用到的工作区，含已移除的；记录已不存在的略过，由界面按缺名处理。
    fn debug_workspaces(
        &self,
        sessions: &[AssistantDebugSession],
    ) -> RuntimeResult<Vec<AssistantDebugWorkspace>> {
        let ids: BTreeSet<_> = sessions
            .iter()
            .filter_map(|session| session.summary.workspace_id.as_ref())
            .collect();
        let registry =
            self.workspaces
                .read()
                .map_err(|_| RuntimeError::InternalStateUnavailable {
                    component: "workspace registry",
                })?;
        Ok(ids
            .into_iter()
            .filter_map(|id| registry.get(id))
            .map(|workspace| AssistantDebugWorkspace {
                workspace_id: workspace.workspace_id.clone(),
                label: workspace.label.clone(),
                removed: workspace.lifecycle == StoredWorkspaceLifecycle::Removed,
            })
            .collect())
    }

    /// 一侧的全部活动会话与最近的归档会话。定时执行会话不在 Store 摘要中。
    async fn debug_sessions(
        &self,
        assistant_id: &AssistantId,
        contact_id: Option<&AssistantContactId>,
    ) -> RuntimeResult<Vec<AssistantDebugSession>> {
        let mut rows = Vec::new();
        for (filter, limit) in [
            (SessionListFilter::Active, ACTIVE_SESSIONS_PER_SIDE),
            (SessionListFilter::Archived, ARCHIVED_SESSIONS_PER_SIDE),
        ] {
            // 经 Runtime 读取：已加载的会话用内存摘要覆盖，卡片才能显示运行中与排队。
            rows.extend(
                self.query_session_summaries(SessionSummaryQuery {
                    assistant_id: Some(assistant_id.clone()),
                    contact_id: contact_id.cloned(),
                    filter,
                    limit,
                    ..Default::default()
                })
                .await?,
            );
        }
        let mut sessions = Vec::with_capacity(rows.len());
        for summary in rows {
            let kind = match summary.role {
                SessionRoleSnapshot::Controller if contact_id.is_none() => {
                    AssistantDebugSessionKind::Controller
                }
                SessionRoleSnapshot::Controller => AssistantDebugSessionKind::Reception,
                SessionRoleSnapshot::Standard if is_work_session(&summary.session_id) => {
                    AssistantDebugSessionKind::Work
                }
                SessionRoleSnapshot::Standard => continue,
            };
            let pending_question_count = execution_status(self, assistant_id, &summary)
                .await
                .requests
                .map(|requests| {
                    let pending = requests
                        .iter()
                        .filter(|request| request.status == FeedbackStatus::Pending)
                        .count();
                    u32::try_from(pending).unwrap_or(u32::MAX)
                });
            sessions.push(AssistantDebugSession {
                kind,
                contact_id: contact_id.cloned(),
                summary,
                pending_question_count,
            });
        }
        Ok(sessions)
    }

    /// 与另一位助理的来往消息，最新在前。
    ///
    /// # Errors
    /// 条数越界、助理不存在或 Store 不可用时失败。
    pub async fn list_assistant_peer_exchanges(
        &self,
        request: ListAssistantPeerExchangesRequest,
    ) -> RuntimeResult<AssistantPeerExchangePage> {
        self.ensure_running()?;
        let limit = request.limit.unwrap_or(DEFAULT_EXCHANGE_LIMIT);
        if !(1..=MAX_EXCHANGE_LIMIT).contains(&limit) {
            return Err(RuntimeError::InvalidRequest {
                reason: "peer exchange limit must be between 1 and 200",
            });
        }
        lookup_assistant(
            self.store.as_ref(),
            AssistantLookup::Id(request.assistant_id.clone()),
        )
        .await?
        .ok_or(RuntimeError::AssistantNotFound)?;
        let mut exchanges = self
            .store
            .assistant_peer_exchanges(PeerExchangeQuery {
                assistant_id: request.assistant_id,
                peer_id: request.peer_id,
                before: request.before,
                limit: limit + 1,
            })
            .await
            .map_err(|source| RuntimeError::from_store("read assistant peer exchanges", source))?;
        let next_cursor = if exchanges.len() > limit as usize {
            exchanges.truncate(limit as usize);
            exchanges.last().map(|last| AssistantPeerExchangeCursor {
                created_at_ms: last.created_at_ms,
                message_id: last.message_id.clone(),
            })
        } else {
            None
        };
        Ok(AssistantPeerExchangePage {
            exchanges,
            next_cursor,
        })
    }

    /// 以调试口径执行一次会话读取：可读助理名下的工作会话与分身会话，并展示内部内容。
    ///
    /// # Errors
    /// 会话不属于任何助理时按不存在处理；其余同对应的通用读取。
    pub async fn assistant_debug_read(
        &self,
        request: AssistantDebugReadRequest,
    ) -> RuntimeResult<AssistantDebugReadResult> {
        let access = SessionAccess::AssistantDebug;
        Ok(match request {
            AssistantDebugReadRequest::SessionView(request) => {
                AssistantDebugReadResult::SessionView(Box::new(
                    self.session_view(request, access).await?,
                ))
            }
            AssistantDebugReadRequest::ChildTaskView(request) => {
                AssistantDebugReadResult::ChildTaskView(Box::new(
                    self.child_task_view(request, access).await?,
                ))
            }
            AssistantDebugReadRequest::ConversationPage(request) => {
                AssistantDebugReadResult::ConversationPage(
                    self.conversation_page(request, access).await?,
                )
            }
            AssistantDebugReadRequest::PageAroundMessage(request) => {
                AssistantDebugReadResult::PageAroundMessage(
                    self.conversation_page_around_message(request, access)
                        .await?,
                )
            }
            AssistantDebugReadRequest::PageAroundRun(request) => {
                AssistantDebugReadResult::PageAroundRun(
                    self.conversation_page_around_run(request, access).await?,
                )
            }
            AssistantDebugReadRequest::ToolDetail(request) => AssistantDebugReadResult::ToolDetail(
                Box::new(self.tool_detail(request, access).await?),
            ),
            AssistantDebugReadRequest::SystemContext(request) => {
                AssistantDebugReadResult::SystemContext(self.system_context(request, access).await?)
            }
        })
    }

    /// 清空助理名下的主控、分身或工作会话；步骤与通用清空相同。
    ///
    /// # Errors
    /// 会话不属于任何助理时按不存在处理；会话忙、有子任务或审批、分身有待确认事项时拒绝。
    pub async fn clear_assistant_debug_session(
        &self,
        request: ClearSessionRequest,
    ) -> RuntimeResult<ClearSessionResult> {
        self.clear_session_as(request, SessionAccess::AssistantDebug)
            .await
    }
}
