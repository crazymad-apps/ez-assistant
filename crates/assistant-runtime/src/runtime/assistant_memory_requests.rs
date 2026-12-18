//! 分身对助理记忆的变更申请（v0.37.2 F01）。
//!
//! 分身只能自主维护本联系人的分身记忆；助理记忆对分身只读，改动经
//! `request_assistant_memory_change` 登记为申请，由主人在助理面板批准、修改后批准或驳回。

use std::collections::BTreeMap;

use agent_memory::{PinnedMemoryCategory, PinnedMemoryDraft, PinnedMemoryEntry};
use agent_tools::{
    Tool, ToolContext, ToolError, ToolExecuteFuture, ToolRegistry, ToolResolution, ToolSetSnapshot,
};
use agent_types::ToolName;
use assistant_protocol::{
    AssistantContactId, AssistantId, AssistantMemoryRequestAction as ActionProjection,
    AssistantMemoryRequestDecision, AssistantMemoryRequestSnapshot, ClearContactMemoriesRequest,
    ListAssistantMemoryRequestsRequest, ListAssistantMemoryRequestsResult,
    ListPinnedMemoriesResult, ResolveAssistantMemoryRequestRequest,
    ResolveAssistantMemoryRequestResult, RuntimeEvent,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{
    AssistantRuntime,
    assistant::lookup_assistant,
    assistant_reception::ReceptionToolContext,
    controller::ControllerAuthorizationFacts,
    memory::{allocate_memory_id, invalid_memory, memory_store_error, project_memory},
    now_ms,
};
use crate::{
    AssistantLookup, MemoryProposal, MemoryRequestAction, MemoryRequestResolution,
    MemoryRequestSubmission, MemoryRequestTarget, PinnedMemoryCreatedBy, PinnedMemoryMutation,
    PinnedMemoryScope, RuntimeError, RuntimeResult, StoreErrorKind, StoredMemoryRequest,
    StoredPinnedMemory,
};

/// 申请理由的上限。
const MAX_REASON_BYTES: usize = 2 * 1024;

impl AssistantRuntime {
    pub async fn list_assistant_memory_requests(
        &self,
        request: ListAssistantMemoryRequestsRequest,
    ) -> RuntimeResult<ListAssistantMemoryRequestsResult> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        self.ensure_assistant(&request.assistant_id).await?;
        Ok(ListAssistantMemoryRequestsResult {
            requests: self.memory_request_snapshots(&request.assistant_id).await?,
        })
    }

    pub async fn resolve_assistant_memory_request(
        &self,
        request: ResolveAssistantMemoryRequestRequest,
    ) -> RuntimeResult<ResolveAssistantMemoryRequestResult> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let assistant_id = request.assistant_id;
        self.ensure_assistant(&assistant_id).await?;
        let pending = self
            .store
            .list_memory_requests(assistant_id.clone())
            .await
            .map_err(|source| RuntimeError::from_store("load memory requests", source))?
            .into_iter()
            .find(|item| item.request_id == request.request_id)
            .ok_or(missing_request())?;
        let scope = PinnedMemoryScope::Assistant(assistant_id.clone());
        let collection = self
            .store
            .load_pinned_collection(scope.clone())
            .await
            .map_err(|source| memory_store_error(&scope, "load assistant memories", source))?;
        let resolution = match resolution(&pending, request.decision, &collection, &scope)? {
            Some(resolution) => resolution,
            // 目标已删除或助理记忆已满：申请保留，交给主人重新决定。
            None => return self.memory_resolution(&assistant_id, false).await,
        };
        match self
            .store
            .resolve_memory_request(assistant_id.clone(), pending.request_id, resolution)
            .await
        {
            Ok(_) => {
                self.publish(RuntimeEvent::AssistantMemoryRequestsChanged {
                    assistant_id: assistant_id.clone(),
                });
                self.memory_resolution(&assistant_id, true).await
            }
            Err(source) if source.kind() == StoreErrorKind::Conflict => {
                self.memory_resolution(&assistant_id, false).await
            }
            Err(source) if source.kind() == StoreErrorKind::InvalidInput => Err(missing_request()),
            Err(source) => Err(RuntimeError::from_store("resolve memory request", source)),
        }
    }

    pub async fn clear_contact_memories(
        &self,
        request: ClearContactMemoriesRequest,
    ) -> RuntimeResult<ListPinnedMemoriesResult> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        self.ensure_assistant(&request.assistant_id).await?;
        let scope = PinnedMemoryScope::Contact {
            assistant_id: request.assistant_id,
            contact_id: request.contact_id,
        };
        self.store
            .clear_pinned_memories(scope.clone())
            .await
            .map_err(|source| memory_store_error(&scope, "clear contact memories", source))?;
        Ok(ListPinnedMemoriesResult {
            collection: self.load_pinned_collection(&scope).await?,
        })
    }

    async fn ensure_assistant(&self, assistant_id: &AssistantId) -> RuntimeResult<()> {
        lookup_assistant(
            self.store.as_ref(),
            AssistantLookup::Id(assistant_id.clone()),
        )
        .await?
        .ok_or(RuntimeError::AssistantNotFound)?;
        Ok(())
    }

    async fn memory_resolution(
        &self,
        assistant_id: &AssistantId,
        applied: bool,
    ) -> RuntimeResult<ResolveAssistantMemoryRequestResult> {
        Ok(ResolveAssistantMemoryRequestResult {
            applied,
            requests: self.memory_request_snapshots(assistant_id).await?,
            collection: self
                .load_pinned_collection(&PinnedMemoryScope::Assistant(assistant_id.clone()))
                .await?,
        })
    }

    async fn memory_request_snapshots(
        &self,
        assistant_id: &AssistantId,
    ) -> RuntimeResult<Vec<AssistantMemoryRequestSnapshot>> {
        let requests = self
            .store
            .list_memory_requests(assistant_id.clone())
            .await
            .map_err(|source| RuntimeError::from_store("load memory requests", source))?;
        if requests.is_empty() {
            return Ok(Vec::new());
        }
        let scope = PinnedMemoryScope::Assistant(assistant_id.clone());
        let memories: BTreeMap<String, StoredPinnedMemory> = self
            .store
            .load_pinned_collection(scope.clone())
            .await
            .map_err(|source| memory_store_error(&scope, "load assistant memories", source))?
            .memories
            .into_iter()
            .map(|memory| (memory.entry.id.as_str().to_owned(), memory))
            .collect();
        let names: BTreeMap<AssistantContactId, String> = self
            .store
            .assistant_contacts(assistant_id.clone())
            .await
            .map_err(|source| RuntimeError::from_store("load assistant contacts", source))?
            .into_iter()
            .map(|contact| (contact.contact_id, contact.display_name))
            .collect();
        Ok(requests
            .into_iter()
            .map(|request| {
                let current = request
                    .target
                    .as_ref()
                    .and_then(|target| memories.get(target.memory_id.as_str()))
                    .cloned()
                    .map(project_memory);
                AssistantMemoryRequestSnapshot {
                    contact_name: names.get(&request.contact_id).cloned().unwrap_or_default(),
                    request_id: request.request_id,
                    contact_id: request.contact_id,
                    source_session_id: request.source_session_id,
                    action: match request.action {
                        MemoryRequestAction::Create => ActionProjection::Create,
                        MemoryRequestAction::Update => ActionProjection::Update,
                        MemoryRequestAction::Delete => ActionProjection::Delete,
                    },
                    target_memory_id: request
                        .target
                        .as_ref()
                        .map(|target| target.memory_id.as_str().to_owned()),
                    original_category: request
                        .target
                        .as_ref()
                        .map(|target| target.original_category.clone()),
                    original_content: request
                        .target
                        .as_ref()
                        .map(|target| target.original_content.clone()),
                    original_revision: request.target.as_ref().map(|t| t.original_revision),
                    current,
                    proposed_category: request.proposal.as_ref().map(|p| p.category.clone()),
                    proposed_content: request.proposal.map(|p| p.content),
                    reason: request.reason,
                    created_at_ms: request.created_at_ms,
                }
            })
            .collect())
    }
}

/// 把主人的决定换成 Store 的处理；`None` 表示目标已不存在或记忆已满，申请保留。
fn resolution(
    request: &StoredMemoryRequest,
    decision: AssistantMemoryRequestDecision,
    collection: &crate::PinnedMemoryCollection,
    scope: &PinnedMemoryScope,
) -> RuntimeResult<Option<MemoryRequestResolution>> {
    let content = match decision {
        AssistantMemoryRequestDecision::Reject => {
            return Ok(Some(MemoryRequestResolution::Reject));
        }
        AssistantMemoryRequestDecision::Approve => None,
        AssistantMemoryRequestDecision::ApproveEdited { category, content } => {
            if request.action == MemoryRequestAction::Delete {
                return Err(RuntimeError::InvalidRequest {
                    reason: "a delete request cannot be approved with edits",
                });
            }
            Some(MemoryProposal { category, content })
        }
    };
    let edited = content.is_some();
    let proposal = content.or_else(|| request.proposal.clone());
    let changed_at_ms = now_ms()?;
    let limits = scope.limits();
    let current = request.target.as_ref().and_then(|target| {
        collection
            .memories
            .iter()
            .find(|memory| memory.entry.id == target.memory_id)
    });
    let mutation = match (request.action, request.target.as_ref(), proposal) {
        (MemoryRequestAction::Create, _, Some(proposal)) => {
            if collection.memories.len() >= limits.max_entries.get() {
                return Ok(None);
            }
            let entry = PinnedMemoryEntry {
                id: allocate_memory_id()?,
                category: PinnedMemoryCategory::new(proposal.category)
                    .map_err(|_| invalid_memory())?,
                content: proposal.content,
                attributes: BTreeMap::new(),
            };
            entry.validate(&limits).map_err(|_| invalid_memory())?;
            PinnedMemoryMutation::Create {
                entry,
                created_by: if edited {
                    PinnedMemoryCreatedBy::User
                } else {
                    PinnedMemoryCreatedBy::AgentTool {
                        session_id: request.source_session_id.clone(),
                    }
                },
                expected_collection_revision: collection.revision,
                changed_at_ms,
            }
        }
        (MemoryRequestAction::Update, Some(target), Some(proposal)) => {
            let Some(current) = current else {
                return Ok(None);
            };
            let entry = PinnedMemoryEntry {
                id: target.memory_id.clone(),
                category: PinnedMemoryCategory::new(proposal.category)
                    .map_err(|_| invalid_memory())?,
                content: proposal.content,
                attributes: current.entry.attributes.clone(),
            };
            entry.validate(&limits).map_err(|_| invalid_memory())?;
            PinnedMemoryMutation::Replace {
                entry,
                // 原样批准要求目标自申请后未变；修改后批准以主人看到的当前内容为准。
                expected_revision: if edited {
                    current.revision
                } else {
                    target.original_revision
                },
                changed_at_ms,
            }
        }
        (MemoryRequestAction::Delete, Some(target), _) => {
            if current.is_none() {
                return Ok(None);
            }
            PinnedMemoryMutation::Delete {
                id: target.memory_id.clone(),
                expected_revision: target.original_revision,
                changed_at_ms,
            }
        }
        _ => {
            return Err(RuntimeError::InternalStateUnavailable {
                component: "memory request",
            });
        }
    };
    // 写入后超出快照上限与条数已满同样处理：不生效，申请保留，主人整理后再批准。
    if !crate::memory::snapshot_fits(&limits, &collection.memories, &mutation) {
        return Ok(None);
    }
    Ok(Some(MemoryRequestResolution::Apply(mutation)))
}

fn missing_request() -> RuntimeError {
    RuntimeError::InvalidRequest {
        reason: "memory request does not exist",
    }
}

/// 装配给委托办理与自行办理的分身：`request_assistant_memory_change`。
pub(super) fn memory_request_tools(
    context: ReceptionToolContext,
    contact_id: AssistantContactId,
) -> Result<ToolSetSnapshot, agent_tools::RegisterToolError> {
    let mut registry = ToolRegistry::new();
    registry.register(RequestMemoryChangeTool {
        context,
        contact_id,
    })?;
    Ok(registry.snapshot())
}

#[derive(Clone, Copy, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum ActionInput {
    Create,
    Update,
    Delete,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RequestInput {
    action: ActionInput,
    /// Required for update and delete: the id of the entry in assistant_memories.
    #[serde(default)]
    memory_id: Option<String>,
    /// Required for create and update.
    #[serde(default)]
    category: Option<String>,
    /// Required for create and update: the complete new text of the entry.
    #[serde(default)]
    content: Option<String>,
    /// Why the assistant as a whole needs this change, in one or two sentences.
    reason: String,
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum RequestReceipt {
    /// 已登记，等待主人处理。
    Submitted {
        request_id: String,
        note: &'static str,
    },
    /// 已有相同的待处理申请。
    AlreadySubmitted {
        request_id: String,
        note: &'static str,
    },
}

const PENDING_NOTE: &str =
    "Your owner will review it. It is not applied yet; do not tell anyone it is done.";

struct RequestMemoryChangeTool {
    context: ReceptionToolContext,
    contact_id: AssistantContactId,
}

impl Tool for RequestMemoryChangeTool {
    type Input = RequestInput;
    type ResolvedInput = RequestInput;
    type Output = RequestReceipt;

    fn name(&self) -> ToolName {
        ToolName::new("request_assistant_memory_change").expect("static tool name")
    }

    fn description(&self) -> String {
        "Ask your owner to add, change or remove an entry in assistant_memories, which you can only read. Use it only for changes useful to the assistant as a whole; keep facts about this contact or group in your own memory with the memory tools. Nothing changes until your owner approves.".into()
    }

    fn resolve(&self, input: RequestInput) -> Result<ToolResolution<RequestInput>, ToolError> {
        let needs_target = input.action != ActionInput::Create;
        let needs_content = input.action != ActionInput::Delete;
        if input.memory_id.is_some() != needs_target {
            return Err(ToolError::invalid_input(
                "give memory_id for update and delete, and omit it for create",
            ));
        }
        if (input.category.is_some() && input.content.is_some()) != needs_content
            || (!needs_content && (input.category.is_some() || input.content.is_some()))
        {
            return Err(ToolError::invalid_input(
                "give category and content for create and update, and omit them for delete",
            ));
        }
        if input.reason.trim().is_empty() || input.reason.len() > MAX_REASON_BYTES {
            return Err(ToolError::invalid_input(
                "give a short reason of at most 2 KB",
            ));
        }
        let semantic = serde_json::to_value(&input)
            .map_err(|_| ToolError::invalid_input("invalid memory request"))?;
        Ok(ToolResolution::with_facts(
            input,
            ControllerAuthorizationFacts,
            semantic,
        ))
    }

    fn execute<'a>(
        &'a self,
        input: RequestInput,
        _context: ToolContext,
    ) -> ToolExecuteFuture<'a, RequestReceipt> {
        Box::pin(async move {
            let runtime = self.context.runtime().map_err(tool_error)?;
            let assistant_id = self.context.assistant_id.clone();
            let scope = PinnedMemoryScope::Assistant(assistant_id.clone());
            let limits = scope.limits();
            let target = match &input.memory_id {
                Some(memory_id) => {
                    let collection = runtime
                        .store
                        .load_pinned_collection(scope.clone())
                        .await
                        .map_err(|source| {
                            tool_error(memory_store_error(
                                &scope,
                                "load assistant memories",
                                source,
                            ))
                        })?;
                    let memory = collection
                        .memories
                        .into_iter()
                        .find(|memory| memory.entry.id.as_str() == memory_id)
                        .ok_or_else(|| {
                            ToolError::execution(
                                "no such entry in assistant_memories; use an id shown there",
                            )
                        })?;
                    Some(MemoryRequestTarget {
                        memory_id: memory.entry.id,
                        original_category: memory.entry.category.into_inner(),
                        original_content: memory.entry.content,
                        original_revision: memory.revision,
                    })
                }
                None => None,
            };
            let proposal = match (input.category, input.content) {
                (Some(category), Some(content)) => {
                    let draft = PinnedMemoryDraft {
                        category: PinnedMemoryCategory::new(category.clone()).map_err(|_| {
                            ToolError::invalid_input("category is invalid or too long")
                        })?,
                        content: content.clone(),
                        attributes: BTreeMap::new(),
                    };
                    draft
                        .validate(&limits)
                        .map_err(|_| ToolError::invalid_input("content is invalid or too long"))?;
                    Some(MemoryProposal { category, content })
                }
                _ => None,
            };
            let request_id = crate::id::generate("amr")
                .map_err(|_| ToolError::execution("request id is unavailable"))?;
            let submission = runtime
                .store
                .submit_memory_request(StoredMemoryRequest {
                    request_id,
                    assistant_id: assistant_id.clone(),
                    contact_id: self.contact_id.clone(),
                    source_session_id: self.context.session.id().clone(),
                    action: match input.action {
                        ActionInput::Create => MemoryRequestAction::Create,
                        ActionInput::Update => MemoryRequestAction::Update,
                        ActionInput::Delete => MemoryRequestAction::Delete,
                    },
                    target,
                    proposal,
                    reason: input.reason,
                    created_at_ms: now_ms().map_err(tool_error)?,
                })
                .await
                .map_err(|source| {
                    if source.kind() == StoreErrorKind::InvalidInput {
                        ToolError::execution("this chat is no longer available")
                    } else {
                        tool_error(RuntimeError::from_store("submit memory request", source))
                    }
                })?;
            match submission {
                MemoryRequestSubmission::Created(request) => {
                    runtime.publish(RuntimeEvent::AssistantMemoryRequestsChanged { assistant_id });
                    Ok(RequestReceipt::Submitted {
                        request_id: request.request_id,
                        note: PENDING_NOTE,
                    })
                }
                MemoryRequestSubmission::Existing(request) => {
                    Ok(RequestReceipt::AlreadySubmitted {
                        request_id: request.request_id,
                        note: PENDING_NOTE,
                    })
                }
                MemoryRequestSubmission::LimitReached => Err(ToolError::execution(
                    "too many requests are waiting for your owner; wait until they are handled",
                )),
            }
        })
    }
}

fn tool_error(error: RuntimeError) -> ToolError {
    ToolError::execution(error.to_protocol_info().message)
}
