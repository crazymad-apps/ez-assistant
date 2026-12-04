//! 接待会话与主人主控之间的异步通信工具：
//! `delegate_to_owner_assistant`、`deliver_to_contact`、`list_assistant_contacts`。

use std::sync::{Arc, Weak};

use agent_tools::{
    FileBatchAuthorizationFacts, FileOperation, Tool, ToolContext, ToolError, ToolExecuteFuture,
    ToolRegistry, ToolResolution, ToolSetSnapshot,
};
use agent_types::ToolName;
use assistant_protocol::{
    AssistantChannelPlatform, AssistantConfirmationId, AssistantConfirmationKind,
    AssistantContactId, AssistantId, IdempotencyKey, RunId, RuntimeEvent, ToolCallId,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::confirmation::{PendingConfirmation, confirmation_expiry, new_confirmation_id};
use crate::{
    ArtifactFiles, AssistantLookup, ChatFileSource, RuntimeError, RuntimeResult,
    runtime::{
        AssistantRuntime,
        assistant::lookup_assistant,
        assistant_chat::publish::{PublishFile, resolve_files},
        assistant_work::import_files,
        controller::{ControllerAuthorizationFacts, delivery_idempotency_key},
    },
    session::SessionController,
};

#[derive(Clone)]
struct ReceptionToolContext {
    runtime: Weak<AssistantRuntime>,
    assistant_id: AssistantId,
    session: Arc<SessionController>,
    run_id: RunId,
}

impl ReceptionToolContext {
    fn runtime(&self) -> RuntimeResult<Arc<AssistantRuntime>> {
        self.runtime
            .upgrade()
            .ok_or(RuntimeError::ControllerUnavailable)
    }

    fn receipt(&self, context: &ToolContext, tool: &str) -> Result<IdempotencyKey, ToolError> {
        let call = context
            .call_id()
            .ok_or_else(|| ToolError::execution("missing tool call identity"))?;
        let state = self.session.lock_state().map_err(tool_error)?;
        let (exchange, index) = state
            .journal
            .as_ref()
            .and_then(|journal| journal.pending_tool_position(&self.run_id, call, tool))
            .ok_or_else(|| ToolError::execution("missing pending tool exchange"))?;
        let identity = ToolCallId::new(crate::ChatReceipt::publish_key(exchange, index))
            .map_err(|_| ToolError::execution("invalid tool exchange identity"))?;
        delivery_idempotency_key(self.session.id(), &self.run_id, &identity).map_err(tool_error)
    }

    fn ensure_active_run(&self) -> RuntimeResult<()> {
        if self
            .session
            .lock_state()?
            .active_run
            .as_ref()
            .is_none_or(|active| active.run_id != self.run_id || active.cancellation.is_cancelled())
        {
            return Err(RuntimeError::ControllerUnavailable);
        }
        Ok(())
    }
}

fn tool_error(error: RuntimeError) -> ToolError {
    ToolError::execution(error.to_protocol_info().message)
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum ContactTransferReceipt {
    /// 关卡关闭，已直接送达对方，不产生回执。
    Sent,
    /// 关卡开启，已进入主人待确认区；主人处理后将收到回执。
    PendingOwnerConfirmation {
        confirmation_id: AssistantConfirmationId,
    },
    /// 拒绝（如未登记的联系人）。
    Rejected {
        reason: &'static str,
        detail: &'static str,
    },
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DelegateInput {
    /// Concise description of what the contact needs from the owner's main assistant.
    message: String,
    /// Optional paths of files sent by the contact to forward with this delegation.
    #[serde(default)]
    files: Vec<String>,
}

#[derive(Serialize)]
struct DelegateResolved {
    message: String,
    files: Vec<PublishFile>,
}

struct DelegateToOwnerTool {
    context: ReceptionToolContext,
    contact_id: AssistantContactId,
    resources: Option<Arc<dyn ArtifactFiles>>,
}

impl Tool for DelegateToOwnerTool {
    type Input = DelegateInput;
    type ResolvedInput = DelegateResolved;
    type Output = ContactTransferReceipt;

    fn name(&self) -> ToolName {
        ToolName::new("delegate_to_owner_assistant").expect("static tool name")
    }

    fn description(&self) -> String {
        "Delegate a request from this contact to the owner's main assistant, optionally attaching files by path. Returns sent (delivered directly) or pending_owner_confirmation (waiting for the owner's review). Neither result means the task is finished; inform the contact that their request has been forwarded.".into()
    }

    fn resolve(&self, input: DelegateInput) -> Result<ToolResolution<DelegateResolved>, ToolError> {
        if input.message.trim().is_empty() && input.files.is_empty() {
            return Err(ToolError::invalid_input("supply message text or files"));
        }
        let semantic = serde_json::to_value(&input)
            .map_err(|_| ToolError::invalid_input("invalid delegation input"))?;
        let runtime = self.context.runtime().map_err(tool_error)?;
        let (files, paths) = resolve_files(
            &self.context.session,
            &runtime.attachments,
            self.resources.as_deref(),
            true,
            input.files,
        )?;
        let resolved = DelegateResolved {
            message: input.message,
            files,
        };
        Ok(if paths.is_empty() {
            ToolResolution::with_facts(resolved, ControllerAuthorizationFacts, semantic)
        } else {
            ToolResolution::with_facts(
                resolved,
                FileBatchAuthorizationFacts {
                    operation: FileOperation::Read,
                    paths,
                },
                semantic,
            )
        })
    }

    fn execute<'a>(
        &'a self,
        input: DelegateResolved,
        context: ToolContext,
    ) -> ToolExecuteFuture<'a, ContactTransferReceipt> {
        Box::pin(async move {
            let key = self
                .context
                .receipt(&context, "delegate_to_owner_assistant")?;
            let runtime = self.context.runtime().map_err(tool_error)?;
            let tool_context = self.context.clone();
            let contact_id = self.contact_id.clone();
            let resources = self.resources.clone();
            // 与 send_to_assistant 一致：已提交给 Store 的委托不因工具调用方取消而漏唤醒。
            let (tx, rx) = tokio::sync::oneshot::channel();
            runtime.tasks.spawn(
                async move {
                    let result =
                        submit_delegation(tool_context, contact_id, input, key, resources).await;
                    let _ = tx.send(result);
                },
                async {},
            );
            rx.await
                .map_err(|_| ToolError::execution("controller session is unavailable"))?
                .map_err(tool_error)
        })
    }
}

async fn submit_delegation(
    context: ReceptionToolContext,
    contact_id: AssistantContactId,
    input: DelegateResolved,
    key: IdempotencyKey,
    resources: Option<Arc<dyn ArtifactFiles>>,
) -> RuntimeResult<ContactTransferReceipt> {
    let runtime = context.runtime()?;
    let _operation = runtime.operation_gate.read().await;
    runtime.ensure_running()?;
    let _assistants = runtime.assistant_mutation_gate.lock().await;
    let _binding = runtime.model_binding_gate.read().await;
    context.ensure_active_run()?;

    let assistant = lookup_assistant(
        runtime.store.as_ref(),
        AssistantLookup::Id(context.assistant_id.clone()),
    )
    .await?
    .ok_or(RuntimeError::ControllerUnavailable)?;
    let contact = runtime
        .store
        .assistant_contacts(context.assistant_id.clone())
        .await
        .map_err(|e| RuntimeError::from_store("read contact for delegation", e))?
        .into_iter()
        .find(|c| c.contact_id == contact_id)
        .ok_or(RuntimeError::ControllerUnavailable)?;
    let channel = runtime
        .assistant_channels(Some(&context.assistant_id))
        .await?
        .into_iter()
        .find(|c| c.channel_id == contact.channel_id)
        .ok_or(RuntimeError::ControllerUnavailable)?;

    let target_session_id = assistant.controller_session_id.clone();
    if channel.reception.confirm_delegation {
        if let Some(existing) = runtime.contact_confirmations.existing_by_receipt(
            AssistantConfirmationKind::Delegation,
            context.session.id(),
            &key,
        )? {
            return Ok(ContactTransferReceipt::PendingOwnerConfirmation {
                confirmation_id: existing,
            });
        }
        let mut pending_files = Vec::with_capacity(input.files.len());
        for file in input.files {
            pending_files.push(
                runtime
                    .snapshot_pending_file(context.session.id(), file, resources.clone())
                    .await?,
            );
        }
        let (created_at_ms, expires_at_ms, deadline) = confirmation_expiry(&runtime)?;
        let entry = PendingConfirmation {
            confirmation_id: new_confirmation_id()?,
            assistant_id: context.assistant_id.clone(),
            kind: AssistantConfirmationKind::Delegation,
            contact_id,
            contact_name: contact.display_name,
            platform: channel.platform,
            source_session_id: context.session.id().clone(),
            target_session_id,
            tool_receipt: key,
            message: input.message,
            files: pending_files,
            created_at_ms,
            expires_at_ms,
            deadline,
        };
        let (confirmation_id, inserted) =
            runtime.contact_confirmations.insert_or_existing(entry)?;
        if inserted {
            runtime.ensure_confirmation_expiry_worker();
            runtime.publish(RuntimeEvent::AssistantConfirmationsChanged {
                assistant_id: context.assistant_id,
            });
        }
        return Ok(ContactTransferReceipt::PendingOwnerConfirmation { confirmation_id });
    }

    // 关卡一关闭：直接送达主人的主控，无回执。
    let target = runtime
        .session_loader
        .prepare_scoped(&target_session_id, true)
        .await?;
    let _gate = target.mutation().await;
    target.ensure_healthy()?;
    if runtime
        .find_message_acceptance(&target, &key)
        .await?
        .is_some()
    {
        return Ok(ContactTransferReceipt::Sent);
    }
    let mut opened = Vec::with_capacity(input.files.len());
    for file in input.files {
        opened.push(
            PublishFile::open(file, resources.as_deref())
                .await
                .unwrap_or(ChatFileSource::ImportReceiptOnly),
        );
    }
    let imported = import_files(&runtime, context.session.id(), target.id(), &key, opened).await?;
    let stored_input = runtime
        .build_delegation_input(
            &target,
            &contact_id,
            &contact.display_name,
            channel.platform,
            context.session.id(),
            None,
            key,
            &input.message,
            None,
            &imported,
        )
        .await?;
    let accepted = runtime
        .store
        .accept_input(stored_input)
        .await
        .map_err(|e| RuntimeError::from_store("accept direct contact delegation", e))?;
    if !accepted.is_duplicate() {
        let mut state = target.lock_state()?;
        crate::runtime::input::projection::project_accepted_input(&mut state, accepted, None)?;
        state.resume_required = false;
    }
    drop(_gate);
    runtime.wake_queue(target)?;
    Ok(ContactTransferReceipt::Sent)
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListContactsInput {}

#[derive(Serialize)]
struct ContactProfile {
    contact_id: AssistantContactId,
    display_name: String,
    platform: AssistantChannelPlatform,
    last_message_at_ms: Option<i64>,
}

struct ListAssistantContactsTool(ReceptionToolContext);

impl Tool for ListAssistantContactsTool {
    type Input = ListContactsInput;
    type ResolvedInput = ListContactsInput;
    type Output = Vec<ContactProfile>;

    fn name(&self) -> ToolName {
        ToolName::new("list_assistant_contacts").expect("static tool name")
    }

    fn description(&self) -> String {
        "List this assistant's registered external contacts so you can look up a contact_id before calling deliver_to_contact.".into()
    }

    fn resolve(
        &self,
        input: ListContactsInput,
    ) -> Result<ToolResolution<ListContactsInput>, ToolError> {
        let semantic = serde_json::to_value(&input)
            .map_err(|_| ToolError::invalid_input("invalid list contacts input"))?;
        Ok(ToolResolution::with_facts(
            input,
            ControllerAuthorizationFacts,
            semantic,
        ))
    }

    fn execute<'a>(
        &'a self,
        _: ListContactsInput,
        _: ToolContext,
    ) -> ToolExecuteFuture<'a, Vec<ContactProfile>> {
        Box::pin(async move {
            let runtime = self.0.runtime().map_err(tool_error)?;
            self.0.ensure_active_run().map_err(tool_error)?;
            let listed = runtime
                .list_assistant_contacts(assistant_protocol::ListAssistantContactsRequest {
                    assistant_id: self.0.assistant_id.clone(),
                })
                .await
                .map_err(tool_error)?;
            Ok(listed
                .contacts
                .into_iter()
                .map(|c| ContactProfile {
                    contact_id: c.contact_id,
                    display_name: c.display_name,
                    platform: c.platform,
                    last_message_at_ms: c.last_message_at_ms,
                })
                .collect())
        })
    }
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DeliverInput {
    /// Target contact_id from a delegation or from list_assistant_contacts.
    contact_id: String,
    /// Result, reply, or proactive notice to deliver to that contact's reception desk.
    message: String,
    /// Optional paths of files to attach with this delivery.
    #[serde(default)]
    files: Vec<String>,
}

#[derive(Serialize)]
struct DeliverResolved {
    contact_id: AssistantContactId,
    message: String,
    files: Vec<PublishFile>,
}

struct DeliverToContactTool {
    context: ReceptionToolContext,
    resources: Option<Arc<dyn ArtifactFiles>>,
    restricted_files: bool,
}

impl Tool for DeliverToContactTool {
    type Input = DeliverInput;
    type ResolvedInput = DeliverResolved;
    type Output = ContactTransferReceipt;

    fn name(&self) -> ToolName {
        ToolName::new("deliver_to_contact").expect("static tool name")
    }

    fn description(&self) -> String {
        "Deliver a result, reply, or proactive notice to a registered contact's reception desk by contact_id, optionally attaching files by path. Only registered contacts returned by list_assistant_contacts can be reached. Returns sent (delivered directly) or pending_owner_confirmation (waiting for the owner's review). Neither result means the contact has received the message yet.".into()
    }

    fn resolve(&self, input: DeliverInput) -> Result<ToolResolution<DeliverResolved>, ToolError> {
        if input.message.trim().is_empty() && input.files.is_empty() {
            return Err(ToolError::invalid_input("supply message text or files"));
        }
        let contact_id = AssistantContactId::new(input.contact_id.clone())
            .map_err(|_| ToolError::invalid_input("invalid contact id"))?;
        let semantic = serde_json::to_value(&input)
            .map_err(|_| ToolError::invalid_input("invalid delivery input"))?;
        let runtime = self.context.runtime().map_err(tool_error)?;
        let (files, paths) = resolve_files(
            &self.context.session,
            &runtime.attachments,
            self.resources.as_deref(),
            self.restricted_files,
            input.files,
        )?;
        let resolved = DeliverResolved {
            contact_id,
            message: input.message,
            files,
        };
        Ok(if paths.is_empty() {
            ToolResolution::with_facts(resolved, ControllerAuthorizationFacts, semantic)
        } else {
            ToolResolution::with_facts(
                resolved,
                FileBatchAuthorizationFacts {
                    operation: FileOperation::Read,
                    paths,
                },
                semantic,
            )
        })
    }

    fn execute<'a>(
        &'a self,
        input: DeliverResolved,
        context: ToolContext,
    ) -> ToolExecuteFuture<'a, ContactTransferReceipt> {
        Box::pin(async move {
            let key = self.context.receipt(&context, "deliver_to_contact")?;
            let runtime = self.context.runtime().map_err(tool_error)?;
            let tool_context = self.context.clone();
            let resources = self.resources.clone();
            let (tx, rx) = tokio::sync::oneshot::channel();
            runtime.tasks.spawn(
                async move {
                    let result = submit_delivery(tool_context, input, key, resources).await;
                    let _ = tx.send(result);
                },
                async {},
            );
            rx.await
                .map_err(|_| ToolError::execution("controller session is unavailable"))?
                .map_err(tool_error)
        })
    }
}

async fn submit_delivery(
    context: ReceptionToolContext,
    input: DeliverResolved,
    key: IdempotencyKey,
    resources: Option<Arc<dyn ArtifactFiles>>,
) -> RuntimeResult<ContactTransferReceipt> {
    let runtime = context.runtime()?;
    let _operation = runtime.operation_gate.read().await;
    runtime.ensure_running()?;
    let _assistants = runtime.assistant_mutation_gate.lock().await;
    let _binding = runtime.model_binding_gate.read().await;
    context.ensure_active_run()?;

    let assistant = lookup_assistant(
        runtime.store.as_ref(),
        AssistantLookup::Id(context.assistant_id.clone()),
    )
    .await?
    .filter(|a| a.controller_session_id == *context.session.id())
    .ok_or(RuntimeError::ControllerUnavailable)?;
    let Some(contact) = runtime
        .store
        .assistant_contacts(context.assistant_id.clone())
        .await
        .map_err(|e| RuntimeError::from_store("read contact for delivery", e))?
        .into_iter()
        .find(|c| c.contact_id == input.contact_id)
    else {
        return Ok(ContactTransferReceipt::Rejected {
            reason: "contact_not_found",
            detail: "This contact is not registered for this assistant. Call list_assistant_contacts to see registered contacts.",
        });
    };
    let channel = runtime
        .assistant_channels(Some(&context.assistant_id))
        .await?
        .into_iter()
        .find(|c| c.channel_id == contact.channel_id)
        .ok_or(RuntimeError::ControllerUnavailable)?;

    let target_session_id = runtime
        .ensure_reception_session(&assistant, &contact)
        .await?;
    if channel.reception.confirm_delivery {
        if let Some(existing) = runtime.contact_confirmations.existing_by_receipt(
            AssistantConfirmationKind::Delivery,
            context.session.id(),
            &key,
        )? {
            return Ok(ContactTransferReceipt::PendingOwnerConfirmation {
                confirmation_id: existing,
            });
        }
        let mut pending_files = Vec::with_capacity(input.files.len());
        for file in input.files {
            pending_files.push(
                runtime
                    .snapshot_pending_file(context.session.id(), file, resources.clone())
                    .await?,
            );
        }
        let (created_at_ms, expires_at_ms, deadline) = confirmation_expiry(&runtime)?;
        let entry = PendingConfirmation {
            confirmation_id: new_confirmation_id()?,
            assistant_id: context.assistant_id.clone(),
            kind: AssistantConfirmationKind::Delivery,
            contact_id: contact.contact_id,
            contact_name: contact.display_name,
            platform: channel.platform,
            source_session_id: context.session.id().clone(),
            target_session_id,
            tool_receipt: key,
            message: input.message,
            files: pending_files,
            created_at_ms,
            expires_at_ms,
            deadline,
        };
        let (confirmation_id, inserted) =
            runtime.contact_confirmations.insert_or_existing(entry)?;
        if inserted {
            runtime.ensure_confirmation_expiry_worker();
            runtime.publish(RuntimeEvent::AssistantConfirmationsChanged {
                assistant_id: context.assistant_id,
            });
        }
        return Ok(ContactTransferReceipt::PendingOwnerConfirmation { confirmation_id });
    }

    // 关卡二关闭：直接送达联系人接待会话，无回执。
    let target = runtime
        .session_loader
        .prepare_scoped(&target_session_id, true)
        .await?;
    let _gate = target.mutation().await;
    target.ensure_healthy()?;
    if runtime
        .find_message_acceptance(&target, &key)
        .await?
        .is_some()
    {
        return Ok(ContactTransferReceipt::Sent);
    }
    let mut opened = Vec::with_capacity(input.files.len());
    for file in input.files {
        opened.push(
            PublishFile::open(file, resources.as_deref())
                .await
                .unwrap_or(ChatFileSource::ImportReceiptOnly),
        );
    }
    let imported = import_files(&runtime, context.session.id(), target.id(), &key, opened).await?;
    let stored_input = runtime
        .build_delivery_input(
            &target,
            &contact.contact_id,
            &contact.display_name,
            context.session.id(),
            None,
            key,
            &input.message,
            &imported,
        )
        .await?;
    let accepted = runtime
        .store
        .accept_input(stored_input)
        .await
        .map_err(|e| RuntimeError::from_store("accept direct contact delivery", e))?;
    if !accepted.is_duplicate() {
        let mut state = target.lock_state()?;
        crate::runtime::input::projection::project_accepted_input(&mut state, accepted, None)?;
        state.resume_required = false;
    }
    drop(_gate);
    runtime.wake_queue(target)?;
    Ok(ContactTransferReceipt::Sent)
}

/// 仅装配给转交主控方式下的接待会话：`delegate_to_owner_assistant`。
pub(in crate::runtime) fn delegate_tool(
    runtime: Weak<AssistantRuntime>,
    assistant_id: AssistantId,
    contact_id: AssistantContactId,
    session: Arc<SessionController>,
    run_id: RunId,
    resources: Option<Arc<dyn ArtifactFiles>>,
) -> Result<ToolSetSnapshot, agent_tools::RegisterToolError> {
    let mut registry = ToolRegistry::new();
    registry.register(DelegateToOwnerTool {
        context: ReceptionToolContext {
            runtime,
            assistant_id,
            session,
            run_id,
        },
        contact_id,
        resources,
    })?;
    Ok(registry.snapshot())
}

/// 装配给主人的主控：`list_assistant_contacts` 与 `deliver_to_contact`。
pub(in crate::runtime) fn owner_contact_tools(
    runtime: Weak<AssistantRuntime>,
    assistant_id: AssistantId,
    session: Arc<SessionController>,
    run_id: RunId,
    resources: Option<Arc<dyn ArtifactFiles>>,
    restricted_files: bool,
) -> Result<ToolSetSnapshot, agent_tools::RegisterToolError> {
    let context = ReceptionToolContext {
        runtime,
        assistant_id,
        session,
        run_id,
    };
    let mut registry = ToolRegistry::new();
    registry.register(ListAssistantContactsTool(context.clone()))?;
    registry.register(DeliverToContactTool {
        context,
        resources,
        restricted_files,
    })?;
    Ok(registry.snapshot())
}
