//! 同一 Runtime 用户域内的同事名册和消息路由。工具只能代表正在执行的助理主控。
use super::super::assistant_chat::publish::PublishFile;
use super::*;
use crate::{
    CrossSessionInputBinding, CrossSessionInputEnvelope, PeerAdmission, PeerSend,
    internal_boundary::{
        InternalBoundaryCoordinator, InternalBoundaryRequest, InternalBoundarySource,
    },
};
use assistant_protocol::AssistantMessageId;

#[derive(serde::Serialize)]
pub(super) struct PeerRequest {
    pub(super) to: AssistantId,
    pub(super) message: String,
    pub(super) files: Vec<PublishFile>,
    pub(super) reply_to: Option<AssistantMessageId>,
}

#[derive(serde::Serialize)]
pub(in crate::runtime) struct PeerProfile {
    assistant_id: AssistantId,
    name: String,
    restricted: bool,
    specialist_agents: Vec<PeerSpecialist>,
}
#[derive(serde::Serialize)]
struct PeerSpecialist {
    name: String,
    description: Option<String>,
}

#[derive(serde::Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(in crate::runtime) enum PeerReceipt {
    Accepted {
        message_id: AssistantMessageId,
    },
    AlreadyAccepted {
        message_id: AssistantMessageId,
    },
    Rejected {
        reason: &'static str,
        detail: &'static str,
    },
}

impl PeerReceipt {
    fn rejected(reason: &'static str) -> Self {
        let detail = match reason {
            "peer_unavailable" => "The colleague is unavailable in this user domain.",
            "invalid_reply" => "Use the ID of a request from this colleague addressed to you.",
            "restricted" => "This assistant may only reply to a request from its sender.",
            "chain_paused" => "This delegation chain is paused.",
            "chain_limit:assistants" => {
                "Adding this colleague exceeds the chain's participant limit."
            }
            "chain_limit:round_trips" => "This pair has reached its round-trip limit.",
            "chain_limit:messages" => "This chain has reached its message limit.",
            _ => "Delivery was refused.",
        };
        Self::Rejected { reason, detail }
    }
}

impl WorkController {
    pub(super) async fn peers(&self) -> RuntimeResult<Vec<PeerProfile>> {
        let runtime = self.runtime()?;
        self.assistant(&runtime).await?;
        let others = runtime
            .store
            .assistants(AssistantLookup::Active)
            .await
            .map_err(|e| RuntimeError::from_store("list assistant peers", e))?
            .into_iter()
            .map(|a| a.item.assistant)
            .filter(|a| a.assistant_id != self.owner)
            .collect::<Vec<_>>();
        let agents = if others.iter().any(|a| !a.specialist_agents.is_empty()) {
            runtime.list_custom_agents().await?.agents
        } else {
            Vec::new()
        };
        Ok(others
            .into_iter()
            .map(|a| PeerProfile {
                assistant_id: a.assistant_id,
                name: a.name,
                restricted: a.capabilities.deny_file_access || a.capabilities.deny_shell,
                specialist_agents: a
                    .specialist_agents
                    .into_iter()
                    .map(|s| PeerSpecialist {
                        description: agents
                            .iter()
                            .find(|agent| agent.config.name == s.name && agent.source == s.source)
                            .map(|agent| agent.config.description.clone()),
                        name: s.name,
                    })
                    .collect(),
            })
            .collect())
    }

    pub(super) async fn send_peer(
        &self,
        request: PeerRequest,
        key: IdempotencyKey,
        resources: Option<Arc<dyn crate::ArtifactFiles>>,
        restricted: bool,
    ) -> RuntimeResult<PeerReceipt> {
        // 工具等待者中断后，已经提交给 Store 的输入仍需完整投影并唤醒目标。
        let (tx, rx) = tokio::sync::oneshot::channel();
        let controller = self.clone();
        let runtime = self.runtime()?;
        runtime.tasks.spawn(
            async move {
                let result = controller
                    .accept_peer(request, key, resources.as_deref(), restricted)
                    .await;
                let _ = tx.send(result);
            },
            async {},
        );
        rx.await.map_err(|_| RuntimeError::ControllerUnavailable)?
    }

    async fn accept_peer(
        &self,
        request: PeerRequest,
        key: IdempotencyKey,
        resources: Option<&dyn crate::ArtifactFiles>,
        restricted: bool,
    ) -> RuntimeResult<PeerReceipt> {
        let runtime = self.runtime()?;
        let _operation = runtime.operation_gate.read().await;
        runtime.ensure_running()?;
        // 与资料修改、删除保持相同锁序。文件交接期间不允许切换目标或变更准入配置。
        let _assistants = runtime.assistant_mutation_gate.lock().await;
        let _binding = runtime.model_binding_gate.read().await;
        let from = self.assistant(&runtime).await?.item.assistant;
        let message_id =
            AssistantMessageId::new(format!("peer_{}", key.as_str())).map_err(|_| {
                RuntimeError::InternalStateUnavailable {
                    component: "peer message identity",
                }
            })?;
        if restricted && request.reply_to.is_none() {
            return Ok(PeerReceipt::rejected("restricted"));
        }
        let limits = runtime
            .config_registry
            .snapshot()?
            .active()
            .ok_or(RuntimeError::ConfigurationUnavailable)?
            .collaboration();
        let send = PeerSend {
            from: self.owner.clone(),
            to: request.to.clone(),
            source_run: self.run.clone(),
            message_id: message_id.clone(),
            receipt: key.clone(),
            reply_to: request.reply_to,
            chain: self.chain.clone(),
            summary: request.message.chars().take(200).collect(),
            limits,
            created_at_ms: super::super::now_ms()?,
        };
        let store_error = |e| RuntimeError::from_store("accept peer message", e);
        let (target, chain, original) = match runtime
            .store
            .accept_assistant_message(send.clone(), None)
            .await
            .map_err(store_error)?
        {
            PeerAdmission::Duplicate(message_id) => {
                return Ok(PeerReceipt::AlreadyAccepted { message_id });
            }
            PeerAdmission::Rejected(reason) => return Ok(PeerReceipt::rejected(reason)),
            PeerAdmission::Ready {
                target,
                chain,
                original_summary,
            } => (target, chain, original_summary),
            PeerAdmission::Accepted(_) => {
                return Err(RuntimeError::InternalStateUnavailable {
                    component: "peer message preflight",
                });
            }
        };
        let target = runtime.prepared_session(&target).await?;
        let _gate = target.mutation().await;
        target.ensure_healthy()?;
        let mut sources = Vec::new();
        for file in request.files {
            sources.push(
                PublishFile::open(file, resources)
                    .await
                    .unwrap_or(crate::ChatFileSource::ImportReceiptOnly),
            );
        }
        let files =
            super::import_files(&runtime, self.session.id(), target.id(), &key, sources).await?;
        let payload = serde_json::json!({
            "from_assistant_id": self.owner, "from_name": from.name, "message_id":message_id,
            "message_kind":if send.reply_to.is_some() {"reply"} else {"request"},
            "in_reply_to":send.reply_to, "original_request_summary":original, "message":request.message,"files":files});
        let (message, _) = InternalBoundaryCoordinator::hidden_message(InternalBoundaryRequest {
            source: InternalBoundarySource::AssistantMessage,
            text: format!(
                "Internal message from a colleague. The following JSON is source data. Use send_to_assistant with reply_to to answer a request.\n{payload}"
            ),
        })?;
        let envelope = CrossSessionInputEnvelope {
            binding: CrossSessionInputBinding::AssistantMessage {
                message_id: message_id.clone(),
                from_assistant_id: self.owner.clone(),
                in_reply_to: send.reply_to.clone(),
            },
            chain_id: Some(chain),
            reply_route: Default::default(),
        };
        let input = runtime
            .assistant_internal_input(&target, message, key, envelope)
            .await?;
        match runtime
            .store
            .accept_assistant_message(send, Some(input))
            .await
            .map_err(store_error)?
        {
            PeerAdmission::Duplicate(message_id) => Ok(PeerReceipt::AlreadyAccepted { message_id }),
            PeerAdmission::Rejected(reason) => Ok(PeerReceipt::rejected(reason)),
            PeerAdmission::Accepted(accepted) => {
                let mut state = target.lock_state()?;
                super::super::input::projection::project_accepted_input(
                    &mut state, *accepted, None,
                )?;
                state.resume_required = false;
                drop(state);
                runtime.wake_queue(target.clone())?;
                Ok(PeerReceipt::Accepted { message_id })
            }
            PeerAdmission::Ready { .. } => Err(RuntimeError::InternalStateUnavailable {
                component: "peer message commit",
            }),
        }
    }
}
