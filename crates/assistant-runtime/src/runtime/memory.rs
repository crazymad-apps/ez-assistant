//! Persona、Pinned Memory 与冻结 System Context 的产品命令。

use agent_memory::{PinnedMemoryCategory, PinnedMemoryEntry, PinnedMemoryId};
use assistant_protocol::{
    CreatePinnedMemoryRequest, DeletePinnedMemoryRequest, GetMemoryCapabilitiesRequest,
    GetMemoryCapabilitiesResult, GetPersonaRequest, GetPersonaResult, GetSystemContextRequest,
    GetSystemContextResult, ListPinnedMemoriesRequest, ListPinnedMemoriesResult,
    MemoryCapabilities, PersonaSnapshot as PersonaProjection, PinnedMemoryCollectionSnapshot,
    PinnedMemoryCreatedBy as CreatedByProjection, PinnedMemoryMutationResult as MutationProjection,
    PinnedMemorySnapshot, SetPersonaRequest, SetPersonaResult, SystemContextSnapshot,
    UpdatePinnedMemoryRequest,
};

use super::{AssistantRuntime, now_ms};
use crate::{
    PersonaMutation, PinnedMemoryCreatedBy, PinnedMemoryMutation, PinnedMemoryScope, RuntimeError,
    RuntimeResult, StoreErrorKind, StoredPinnedMemory,
    memory::{MAX_PERSONA_BYTES, domain_attributes, protocol_attributes},
};

impl AssistantRuntime {
    pub async fn get_memory_capabilities(
        &self,
        _request: GetMemoryCapabilitiesRequest,
    ) -> RuntimeResult<GetMemoryCapabilitiesResult> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        Ok(GetMemoryCapabilitiesResult {
            capabilities: memory_capabilities(),
        })
    }

    pub async fn get_persona(
        &self,
        _request: GetPersonaRequest,
    ) -> RuntimeResult<GetPersonaResult> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let persona = self
            .store
            .get_persona()
            .await
            .map_err(|source| RuntimeError::from_store("load persona", source))?;
        Ok(GetPersonaResult {
            persona: project_persona(persona),
            capabilities: memory_capabilities(),
        })
    }

    pub async fn set_persona(&self, request: SetPersonaRequest) -> RuntimeResult<SetPersonaResult> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        validate_persona(request.enabled, &request.content)?;
        let mutation = PersonaMutation {
            expected_revision: request.expected_revision,
            enabled: request.enabled,
            content: request.content,
            updated_at_ms: now_ms()?,
        };
        match self.store.set_persona(mutation).await {
            Ok(persona) => Ok(SetPersonaResult {
                applied: true,
                persona: project_persona(persona),
            }),
            Err(source) if source.kind() == StoreErrorKind::Conflict => {
                let persona = self
                    .store
                    .get_persona()
                    .await
                    .map_err(|source| RuntimeError::from_store("reload persona", source))?;
                Ok(SetPersonaResult {
                    applied: false,
                    persona: project_persona(persona),
                })
            }
            Err(source) => Err(RuntimeError::from_store("update persona", source)),
        }
    }

    pub async fn list_pinned_memories(
        &self,
        request: ListPinnedMemoriesRequest,
    ) -> RuntimeResult<ListPinnedMemoriesResult> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let scope = memory_scope(request.assistant_id, request.contact_id)?;
        Ok(ListPinnedMemoriesResult {
            collection: self.load_pinned_collection(&scope).await?,
        })
    }

    pub async fn create_pinned_memory(
        &self,
        request: CreatePinnedMemoryRequest,
    ) -> RuntimeResult<MutationProjection> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let scope = memory_scope(request.assistant_id, request.contact_id)?;
        let limits = scope.limits();
        let current = self.load_pinned_collection(&scope).await?;
        if current.items.len() >= limits.max_entries.get() {
            return Err(RuntimeError::InvalidRequest {
                reason: "pinned memory entry limit reached",
            });
        }
        let entry = PinnedMemoryEntry {
            id: allocate_memory_id()?,
            category: PinnedMemoryCategory::new(request.category).map_err(|_| invalid_memory())?,
            content: request.content,
            attributes: domain_attributes(request.attributes).map_err(|_| invalid_memory())?,
        };
        entry.validate(&limits).map_err(|_| invalid_memory())?;
        self.apply_pinned_mutation(
            scope,
            PinnedMemoryMutation::Create {
                entry,
                created_by: PinnedMemoryCreatedBy::User,
                expected_collection_revision: request.expected_collection_revision,
                changed_at_ms: now_ms()?,
            },
            "create pinned memory",
        )
        .await
    }

    pub async fn update_pinned_memory(
        &self,
        request: UpdatePinnedMemoryRequest,
    ) -> RuntimeResult<MutationProjection> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let entry = PinnedMemoryEntry {
            id: PinnedMemoryId::new(request.id).map_err(|_| invalid_memory())?,
            category: PinnedMemoryCategory::new(request.category).map_err(|_| invalid_memory())?,
            content: request.content,
            attributes: domain_attributes(request.attributes).map_err(|_| invalid_memory())?,
        };
        let scope = memory_scope(request.assistant_id, request.contact_id)?;
        entry
            .validate(&scope.limits())
            .map_err(|_| invalid_memory())?;
        self.apply_pinned_mutation(
            scope,
            PinnedMemoryMutation::Replace {
                entry,
                expected_revision: request.expected_revision,
                changed_at_ms: now_ms()?,
            },
            "update pinned memory",
        )
        .await
    }

    pub async fn delete_pinned_memory(
        &self,
        request: DeletePinnedMemoryRequest,
    ) -> RuntimeResult<MutationProjection> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let id = PinnedMemoryId::new(request.id).map_err(|_| invalid_memory())?;
        self.apply_pinned_mutation(
            memory_scope(request.assistant_id, request.contact_id)?,
            PinnedMemoryMutation::Delete {
                id,
                expected_revision: request.expected_revision,
                changed_at_ms: now_ms()?,
            },
            "delete pinned memory",
        )
        .await
    }

    pub async fn get_system_context(
        &self,
        request: GetSystemContextRequest,
    ) -> RuntimeResult<GetSystemContextResult> {
        self.system_context(request, super::SessionAccess::Product)
            .await
    }

    pub(super) async fn system_context(
        &self,
        request: GetSystemContextRequest,
        access: super::SessionAccess,
    ) -> RuntimeResult<GetSystemContextResult> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let session = self.session_for(&request.session_id, access).await?;
        let summary = session.summary()?;
        let prompt = session.current_system_prompt()?;
        Ok(GetSystemContextResult {
            snapshot: SystemContextSnapshot {
                session_id: request.session_id,
                session_created_at_ms: summary.created_at_ms,
                workspace: self.session_workspace_snapshot(&session)?,
                parts: prompt.parts().to_vec(),
            },
        })
    }

    async fn apply_pinned_mutation(
        &self,
        scope: PinnedMemoryScope,
        mutation: PinnedMemoryMutation,
        operation: &'static str,
    ) -> RuntimeResult<MutationProjection> {
        if !matches!(mutation, PinnedMemoryMutation::Delete { .. }) {
            let current = self
                .store
                .load_pinned_collection(scope.clone())
                .await
                .map_err(|source| memory_store_error(&scope, operation, source))?;
            if !crate::memory::snapshot_fits(&scope.limits(), &current.memories, &mutation) {
                return Err(RuntimeError::InvalidRequest {
                    reason: "pinned memory size limit reached",
                });
            }
        }
        match self
            .store
            .mutate_pinned_memory(scope.clone(), mutation)
            .await
        {
            Ok(result) => {
                let memory = result.memory.map(project_memory);
                Ok(MutationProjection {
                    applied: true,
                    memory,
                    collection: self.load_pinned_collection(&scope).await?,
                })
            }
            Err(source) if source.kind() == StoreErrorKind::Conflict => Ok(MutationProjection {
                applied: false,
                memory: None,
                collection: self.load_pinned_collection(&scope).await?,
            }),
            Err(source) => Err(memory_store_error(&scope, operation, source)),
        }
    }

    pub(super) async fn load_pinned_collection(
        &self,
        scope: &PinnedMemoryScope,
    ) -> RuntimeResult<PinnedMemoryCollectionSnapshot> {
        let collection = self
            .store
            .load_pinned_collection(scope.clone())
            .await
            .map_err(|source| memory_store_error(scope, "load pinned memories", source))?;
        Ok(PinnedMemoryCollectionSnapshot {
            revision: collection.revision,
            items: collection
                .memories
                .into_iter()
                .map(project_memory)
                .collect(),
            capabilities: scope_capabilities(scope),
        })
    }
}

/// Store 以 InvalidInput 拒绝不存在或正在删除的助理（或不属于该助理的联系人），这里转成稳定错误。
pub(super) fn memory_store_error(
    scope: &PinnedMemoryScope,
    operation: &'static str,
    source: crate::StoreError,
) -> RuntimeError {
    if matches!(scope, PinnedMemoryScope::Assistant(_))
        && source.kind() == StoreErrorKind::InvalidInput
    {
        return RuntimeError::AssistantNotFound;
    }
    if matches!(scope, PinnedMemoryScope::Contact { .. })
        && source.kind() == StoreErrorKind::InvalidInput
    {
        return RuntimeError::InvalidRequest {
            reason: "assistant contact does not exist",
        };
    }
    RuntimeError::from_store(operation, source)
}

/// 命令中的范围：联系人须同时给出所属助理。
fn memory_scope(
    assistant_id: Option<assistant_protocol::AssistantId>,
    contact_id: Option<assistant_protocol::AssistantContactId>,
) -> RuntimeResult<PinnedMemoryScope> {
    match (assistant_id, contact_id) {
        (None, None) => Ok(PinnedMemoryScope::Global),
        (Some(assistant_id), None) => Ok(PinnedMemoryScope::Assistant(assistant_id)),
        (Some(assistant_id), Some(contact_id)) => Ok(PinnedMemoryScope::Contact {
            assistant_id,
            contact_id,
        }),
        (None, Some(_)) => Err(RuntimeError::InvalidRequest {
            reason: "contact memory requires its assistant",
        }),
    }
}

fn validate_persona(_enabled: bool, content: &str) -> RuntimeResult<()> {
    validate_prompt_bytes(
        content,
        MAX_PERSONA_BYTES,
        "persona content is invalid or exceeds its capacity",
    )
}

pub(super) fn validate_prompt_bytes(
    content: &str,
    max_bytes: usize,
    reason: &'static str,
) -> RuntimeResult<()> {
    let contains_unsupported_control = content
        .chars()
        .any(|character| character.is_control() && !matches!(character, '\n' | '\r' | '\t'));
    if content.len() > max_bytes || contains_unsupported_control {
        return Err(RuntimeError::InvalidRequest { reason });
    }
    Ok(())
}

pub(super) fn invalid_memory() -> RuntimeError {
    RuntimeError::InvalidRequest {
        reason: "pinned memory input is invalid or exceeds its capacity",
    }
}

pub(super) fn allocate_memory_id() -> RuntimeResult<PinnedMemoryId> {
    let value = crate::id::generate("pm").map_err(|_| RuntimeError::InternalStateUnavailable {
        component: "pinned memory id random source",
    })?;
    PinnedMemoryId::new(value).map_err(|_| RuntimeError::InternalStateUnavailable {
        component: "pinned memory id generator",
    })
}

fn memory_capabilities() -> MemoryCapabilities {
    scope_capabilities(&PinnedMemoryScope::Global)
}

fn scope_capabilities(scope: &PinnedMemoryScope) -> MemoryCapabilities {
    let limits = scope.limits();
    MemoryCapabilities {
        max_persona_bytes: MAX_PERSONA_BYTES as u32,
        max_pinned_entries: limits.max_entries.get() as u32,
        max_pinned_category_bytes: limits.max_category_bytes.get() as u32,
        max_pinned_content_bytes: limits.max_content_bytes.get() as u32,
        max_attributes_per_entry: limits.max_attributes_per_entry.get() as u32,
        max_attribute_key_bytes: limits.max_attribute_key_bytes.get() as u32,
        max_attribute_string_bytes: limits.max_attribute_string_bytes.get() as u32,
    }
}

fn project_persona(persona: crate::PersonaSnapshot) -> PersonaProjection {
    PersonaProjection {
        enabled: persona.enabled,
        content: persona.content,
        revision: persona.revision,
        updated_at_ms: persona.updated_at_ms,
    }
}

pub(super) fn project_memory(memory: StoredPinnedMemory) -> PinnedMemorySnapshot {
    let created_by = match memory.created_by {
        PinnedMemoryCreatedBy::User => CreatedByProjection::User,
        PinnedMemoryCreatedBy::AgentTool { session_id } => {
            CreatedByProjection::AgentTool { session_id }
        }
    };
    PinnedMemorySnapshot {
        id: memory.entry.id.into_inner(),
        category: memory.entry.category.into_inner(),
        content: memory.entry.content,
        attributes: protocol_attributes(&memory.entry.attributes),
        created_by,
        created_at_ms: memory.created_at_ms,
        updated_at_ms: memory.updated_at_ms,
        revision: memory.revision,
    }
}
