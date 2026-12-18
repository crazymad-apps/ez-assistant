//! 助理资料修改按用户域串行。主控的执行配置在下一轮领取时与已保存的选择对齐。
use super::*;
use crate::{AssistantLookup, NewAssistant, StoredAssistant};
use assistant_protocol::{
    AssistantId, AssistantSnapshot, CreateAssistantRequest, ListAssistantsResult,
    UpdateAssistantRequest,
};

pub(super) async fn lookup_assistant(
    store: &dyn RuntimeStore,
    lookup: AssistantLookup,
) -> RuntimeResult<Option<StoredAssistant>> {
    let row = store
        .assistants(lookup)
        .await
        .map_err(|e| RuntimeError::from_store("read assistant", e))?
        .into_iter()
        .next();
    if row.as_ref().is_some_and(|a| a.deleting) {
        return Err(RuntimeError::AssistantDeleting);
    }
    Ok(row)
}

fn valid_name(value: &str) -> RuntimeResult<String> {
    let name = value.trim();
    if name.is_empty() || name.chars().count() > 40 {
        return Err(RuntimeError::InvalidRequest {
            reason: "assistant name must contain 1 to 40 characters",
        });
    }
    Ok(name.to_owned())
}

fn validate_capabilities(
    settings: &assistant_protocol::AssistantCapabilities,
) -> RuntimeResult<()> {
    if !crate::storage::valid_assistant_capabilities(settings) {
        return Err(RuntimeError::InvalidRequest {
            reason: "invalid assistant allowlist",
        });
    }
    Ok(())
}

fn validate_digest_interval(minutes: u32) -> RuntimeResult<()> {
    if assistant_protocol::DIGEST_INTERVAL_CHOICES.contains(&minutes) {
        Ok(())
    } else {
        Err(RuntimeError::InvalidRequest {
            reason: "unsupported digest interval",
        })
    }
}

fn validate_work_instructions(value: &str) -> RuntimeResult<()> {
    super::memory::validate_prompt_bytes(
        value,
        crate::memory::MAX_PERSONA_BYTES,
        "assistant work instructions are invalid or exceed their capacity",
    )
}

impl AssistantRuntime {
    pub async fn list_assistants(&self) -> RuntimeResult<ListAssistantsResult> {
        self.ensure_running()?;
        let rows = self
            .store
            .assistants(AssistantLookup::Active)
            .await
            .map_err(|e| RuntimeError::from_store("list assistants", e))?;
        let assistants = rows
            .into_iter()
            .map(|mut row| {
                if let Some(message) = &mut row.item.last_message {
                    message.preview = message
                        .preview
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                        .chars()
                        .take(80)
                        .collect();
                }
                row.item
            })
            .collect();
        Ok(ListAssistantsResult { assistants })
    }

    async fn validate_specialists(
        &self,
        selections: &[assistant_protocol::CustomAgentSelection],
        previous: &[assistant_protocol::CustomAgentSelection],
    ) -> RuntimeResult<()> {
        if selections
            .iter()
            .enumerate()
            .any(|(i, agent)| selections[..i].contains(agent))
        {
            return Err(RuntimeError::InvalidRequest {
                reason: "repeated specialist agent",
            });
        }
        if selections.iter().all(|agent| previous.contains(agent)) {
            return Ok(());
        }
        let catalog = self.list_custom_agents().await?;
        if selections.iter().any(|selected| {
            !previous.contains(selected)
                && !catalog
                    .agents
                    .iter()
                    .any(|a| a.config.name == selected.name && a.source == selected.source)
        }) {
            return Err(RuntimeError::InvalidRequest {
                reason: "unknown specialist agent",
            });
        }
        Ok(())
    }

    pub async fn create_assistant(
        &self,
        request: CreateAssistantRequest,
    ) -> RuntimeResult<AssistantSnapshot> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let _mutation = self.assistant_mutation_gate.lock().await;
        if let Some(existing) = lookup_assistant(
            self.store.as_ref(),
            AssistantLookup::CreateKey(request.idempotency_key.clone()),
        )
        .await?
        {
            return Ok(existing.item.assistant);
        }
        validate_capabilities(&request.capabilities)?;
        validate_work_instructions(&request.work_instructions)?;
        let digest_interval_minutes = request
            .digest_interval_minutes
            .unwrap_or(assistant_protocol::DEFAULT_DIGEST_INTERVAL_MINUTES);
        validate_digest_interval(digest_interval_minutes)?;
        let name = valid_name(&request.name)?;
        self.validate_specialists(&request.specialist_agents, &[])
            .await?;
        let id = crate::id::generate("assistant")
            .ok()
            .and_then(|id| AssistantId::new(id).ok())
            .ok_or(RuntimeError::InternalStateUnavailable {
                component: "assistant id generator",
            })?;
        let now = now_ms()?;
        let snapshot = AssistantSnapshot {
            assistant_id: id.clone(),
            name: name.clone(),
            avatar_hash: None,
            model_selection: request.model_selection.clone(),
            reasoning_effort: request.reasoning_effort,
            work_model_selection: request.work_model_selection,
            work_reasoning_effort: request.work_reasoning_effort,
            work_instructions: request.work_instructions,
            digest_interval_minutes,
            default_channel: Default::default(),
            specialist_agents: request.specialist_agents,
            capabilities: request.capabilities,
            notifications_muted: false,
            created_at_ms: now,
            updated_at_ms: now,
        };
        self.create_owned_session(
            CreateSessionRequest {
                title: Some(name),
                model_selection: request.model_selection,
                workspace_id: None,
            },
            crate::SessionRole::Controller,
            "助理主控",
            Some(NewAssistant {
                snapshot: snapshot.clone(),
                idempotency_key: request.idempotency_key,
            }),
            None,
        )
        .await?;
        self.publish(RuntimeEvent::AssistantChanged { assistant_id: id });
        Ok(snapshot)
    }

    /// 托管渠道只能选该助理已连接的平台或它自己的终端；之后断开或移出时由去向解析退回内置私聊。
    async fn validate_default_channel(
        &self,
        assistant: &assistant_protocol::AssistantId,
        channel: &assistant_protocol::AssistantDefaultChannel,
    ) -> RuntimeResult<()> {
        use assistant_protocol::{AssistantChannelPlatform, AssistantDefaultChannel};
        let valid = match channel {
            AssistantDefaultChannel::Builtin => true,
            AssistantDefaultChannel::Platform {
                platform: AssistantChannelPlatform::Device,
            } => false,
            AssistantDefaultChannel::Platform { platform } => self
                .assistant_channels(Some(assistant))
                .await?
                .iter()
                .any(|c| c.platform == *platform),
            AssistantDefaultChannel::Device { device_id } => {
                self.assistant_devices(assistant).contains(device_id)
            }
        };
        if valid {
            Ok(())
        } else {
            Err(RuntimeError::InvalidRequest {
                reason: "default channel must be the builtin chat, a connected platform or one of this assistant's terminals",
            })
        }
    }

    pub async fn update_assistant(
        &self,
        request: UpdateAssistantRequest,
    ) -> RuntimeResult<AssistantSnapshot> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let _gate = self.assistant_mutation_gate.lock().await;
        let row = lookup_assistant(
            self.store.as_ref(),
            AssistantLookup::Id(request.assistant_id.clone()),
        )
        .await?
        .ok_or(RuntimeError::AssistantNotFound)?;
        let mut assistant = row.item.assistant;
        if let Some(name) = request.name {
            assistant.name = valid_name(&name)?;
        }
        if let Some(agents) = request.specialist_agents {
            self.validate_specialists(&agents, &assistant.specialist_agents)
                .await?;
            assistant.specialist_agents = agents;
        }
        if let Some(capabilities) = request.capabilities {
            validate_capabilities(&capabilities)?;
            assistant.capabilities = capabilities;
        }
        if let Some(instructions) = request.work_instructions {
            validate_work_instructions(&instructions)?;
            assistant.work_instructions = instructions;
        }
        if let Some(minutes) = request.digest_interval_minutes {
            validate_digest_interval(minutes)?;
            assistant.digest_interval_minutes = minutes;
        }
        if request.clear_avatar {
            assistant.avatar_hash = None;
        }
        if let Some(muted) = request.notifications_muted {
            assistant.notifications_muted = muted;
        }
        if let Some(channel) = request.default_channel {
            self.validate_default_channel(&assistant.assistant_id, &channel)
                .await?;
            assistant.default_channel = channel;
        }
        if let Some(effort) = request.reasoning_effort {
            assistant.reasoning_effort = effort;
        }
        if let Some(effort) = request.work_reasoning_effort {
            assistant.work_reasoning_effort = effort;
        }
        let mut prepared = Vec::new();
        for (requested, current) in [
            (request.model_selection, &mut assistant.model_selection),
            (
                request.work_model_selection,
                &mut assistant.work_model_selection,
            ),
        ] {
            let Some(selection) = requested.filter(|selection| selection != current) else {
                continue;
            };
            self.model_factory.ensure_available()?;
            if let Some(model) = &selection {
                prepared.push(
                    self.config_registry
                        .prepare_model(
                            self.config_registry.snapshot()?.as_ref(),
                            Some(model),
                            self.store.as_ref(),
                        )
                        .await?,
                );
            }
            *current = selection;
        }
        let session = self.session(&row.controller_session_id).await?;
        // 与队首最终领取共用门禁；保存后尚未领取的旧装配必须重新核对选择。
        let _binding = self.model_binding_gate.write().await;
        for prepared in prepared {
            prepared.ensure_current(&self.config_registry)?;
        }
        let _mutation = session.mutation().await;
        assistant.updated_at_ms = now_ms()?;
        self.store
            .update_assistant(assistant.clone())
            .await
            .map_err(|e| RuntimeError::from_store("update assistant", e))?;
        self.publish(RuntimeEvent::AssistantChanged {
            assistant_id: assistant.assistant_id.clone(),
        });
        Ok(assistant)
    }
}

impl AssistantRuntime {
    pub async fn set_assistant_avatar(
        &self,
        id: AssistantId,
        upload: crate::StagedBlobUpload,
    ) -> RuntimeResult<AssistantSnapshot> {
        if upload.size_bytes == 0
            || upload.size_bytes > crate::MAX_ASSISTANT_AVATAR_BYTES
            || !matches!(
                upload.media_type.as_deref(),
                Some("image/png" | "image/jpeg" | "image/webp")
            )
        {
            return Err(RuntimeError::AssistantAvatarInvalid);
        }
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let _gate = self.assistant_mutation_gate.lock().await;
        let mut snapshot = lookup_assistant(self.store.as_ref(), AssistantLookup::Id(id.clone()))
            .await?
            .ok_or(RuntimeError::AssistantNotFound)?
            .item
            .assistant;
        snapshot.avatar_hash = Some(upload.blob_hash.clone());
        snapshot.updated_at_ms = now_ms()?;
        self.store
            .set_assistant_avatar(id.clone(), upload, snapshot.updated_at_ms)
            .await
            .map_err(|e| RuntimeError::from_store("set assistant avatar", e))?;
        self.publish(RuntimeEvent::AssistantChanged { assistant_id: id });
        Ok(snapshot)
    }

    pub async fn assistant_avatar(
        &self,
        id: AssistantId,
    ) -> RuntimeResult<crate::StoredAssistantAvatar> {
        self.ensure_running()?;
        self.store
            .assistant_avatar(id)
            .await
            .map_err(|e| RuntimeError::from_store("get assistant avatar", e))?
            .ok_or(RuntimeError::AssistantNotFound)
    }
}
