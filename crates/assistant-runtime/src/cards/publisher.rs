//! 只在真实 Run／子执行装配发布器；模型无法指定 owner、收据或替换页面代码地址。

use std::sync::Arc;

use agent_tools::{Tool, ToolContext, ToolError, ToolExecuteFuture, ToolResolution};
use assistant_protocol::{
    ConversationOwner, MessageCardSource, PluginPackageState, PluginUiEntryKind, PluginUiResource,
    RunId, RuntimeEvent, UiAppTarget,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    NewMessageCard, RuntimeError, RuntimeResult, RuntimeStore, mcp::McpUiBinding,
    observation::ObservationCoordinator, plugin::PluginManager, session::SessionController,
};

#[derive(Clone)]
pub(crate) struct CardPublisher {
    pub(crate) session: Arc<SessionController>,
    owner: ConversationOwner,
    run_id: Option<RunId>,
    store: Arc<dyn RuntimeStore>,
    plugin: Arc<PluginManager>,
    events: ObservationCoordinator,
    /// 助理会话按插件白名单限制可发布的卡片；普通会话为 `None`，不限制。
    plugin_allowlist: Option<Arc<[String]>>,
}

impl CardPublisher {
    pub(crate) fn new(
        session: Arc<SessionController>,
        run_id: RunId,
        store: Arc<dyn RuntimeStore>,
        plugin: Arc<PluginManager>,
        events: ObservationCoordinator,
    ) -> Self {
        Self {
            owner: ConversationOwner::MainSession {
                session_id: session.id().clone(),
            },
            session,
            run_id: Some(run_id),
            store,
            plugin,
            events,
            plugin_allowlist: None,
        }
    }

    pub(crate) fn restrict_plugins(mut self, allowlist: Option<&[String]>) -> Self {
        self.plugin_allowlist = allowlist.map(Arc::from);
        self
    }

    pub(crate) fn for_child(&self, id: assistant_protocol::ChildTaskId) -> Self {
        let mut publisher = self.clone();
        publisher.owner = ConversationOwner::ChildTask {
            session_id: self.session.id().clone(),
            child_task_id: id,
        };
        publisher.run_id = None;
        publisher
    }

    pub(crate) async fn validate_mcp(&self, binding: &McpUiBinding) -> RuntimeResult<()> {
        if let (assistant_protocol::McpServerSource::Plugin(name), Some(id)) =
            (&binding.target.source, &binding.entry_id)
        {
            let (entry, lease, _) = self.plugin.ui_entry(name, id).await?;
            if Some(&lease.sha256) != binding.plugin_sha256.as_ref()
                || (entry.kind == PluginUiEntryKind::Card) != binding.card
                || !matches!(&entry.resource,PluginUiResource::Mcp{server,uri} if server==binding.target.server_key.as_str() && uri==&binding.uri)
            {
                return Err(invalid());
            }
        }
        Ok(())
    }

    pub(crate) async fn publish_mcp(
        &self,
        binding: McpUiBinding,
        arguments: Value,
        result: Value,
        context: &ToolContext,
    ) -> RuntimeResult<()> {
        self.validate_mcp(&binding).await?;
        self.commit(
            MessageCardSource::Mcp {
                target: binding.target,
                resource_uri: binding.uri,
                entry_id: binding.entry_id,
                published_plugin_sha256: binding.plugin_sha256,
            },
            binding.title,
            arguments,
            result,
            Some(binding.fingerprint),
            context,
        )
        .await
        .map(|_| ())
    }

    async fn commit(
        &self,
        source: MessageCardSource,
        title: String,
        arguments: Value,
        tool_result: Value,
        fingerprint: Option<String>,
        context: &ToolContext,
    ) -> RuntimeResult<String> {
        let call = context.call_id().ok_or_else(invalid)?;
        let card = NewMessageCard {
            card_id: crate::id::generate("card").map_err(|_| invalid())?,
            owner: self.owner.clone(),
            run_id: self.run_id.clone(),
            tool_call_id: assistant_protocol::ToolCallId::new(call.as_str())
                .map_err(|_| invalid())?,
            title,
            source,
            arguments,
            tool_result,
            source_fingerprint: fingerprint,
        };
        // 先持有 Session gate，再由 Store 读取已可靠 started 的收据；提交后才发出无载荷事件。
        // 不改变正文或执行历史；崩溃恢复依赖原工具交换，不重放业务副作用。
        let _mutation = self.session.mutation().await;
        if context.cancellation.is_cancelled() {
            return Err(invalid());
        }
        let saved = self
            .store
            .publish_message_card(card)
            .await
            .map_err(|e| RuntimeError::from_store("publish message card", e))?;
        let _ = self.events.send(RuntimeEvent::MessageCardsChanged {
            owner: self.owner.clone(),
        });
        Ok(saved.summary.card_id)
    }
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PublishCardInput {
    plugin: String,
    entry: String,
    arguments: std::collections::BTreeMap<String, Value>,
    /// 为 true 时发布卡片后挂起当前 Run 等待用户完成交互（如扫码登录、表单确认），完成后返回结果并自动继续当前循环。
    #[serde(default)]
    wait_for_result: bool,
}

pub(crate) struct CardAuthorizationFacts;

pub(crate) struct PublishCardTool(pub(crate) CardPublisher);

impl Tool for PublishCardTool {
    type Input = PublishCardInput;
    type ResolvedInput = PublishCardInput;
    type Output = Value;

    fn name(&self) -> agent_types::ToolName {
        agent_types::ToolName::new("publish_card").expect("static tool name")
    }

    fn description(&self) -> String {
        "Publish one declared card from an installed, enabled plugin. Use its exact plugin name and card entry ID, with arguments matching the entry schema. This saves a card in the current conversation; it does not execute a backend tool. Do not pass HTML or a URL. Set wait_for_result=true whenever the card requires a human-in-the-loop action (such as scanning a QR code to log in, approving/confirming a form, or interactive selection) before you can continue the current task—the Run will stay suspended until the user completes or cancels the interaction, then return the completion payload so you can immediately continue the loop.".into()
    }

    fn resolve(
        &self,
        input: PublishCardInput,
    ) -> Result<ToolResolution<PublishCardInput>, ToolError> {
        if input.plugin.is_empty()
            || input.plugin.len() > 64
            || input.entry.is_empty()
            || input.entry.len() > 64
            || serde_json::to_vec(&input.arguments).map_or(true, |b| b.len() > 256 * 1024)
        {
            return Err(ToolError::invalid_input("card entry or arguments invalid"));
        }
        let semantic = json!({"plugin":input.plugin,"entry":input.entry});
        Ok(ToolResolution::with_facts(
            input,
            CardAuthorizationFacts,
            semantic,
        ))
    }

    fn execute<'a>(
        &'a self,
        input: PublishCardInput,
        context: ToolContext,
    ) -> ToolExecuteFuture<'a, Value> {
        Box::pin(async move {
            let publisher = &self.0;
            if publisher
                .plugin_allowlist
                .as_deref()
                .is_some_and(|allowed| !allowed.iter().any(|name| name == &input.plugin))
            {
                return Err(ToolError::execution(
                    "plugin not enabled for this assistant",
                ));
            }
            let (entry, lease, _) = publisher
                .plugin
                .ui_entry(&input.plugin, &input.entry)
                .await
                .map_err(|_| ToolError::execution("card entry unavailable"))?;
            if entry.kind != PluginUiEntryKind::Card {
                return Err(ToolError::invalid_input("entry is not a card"));
            }
            let arguments = Value::Object(input.arguments.into_iter().collect());
            let schema = entry.input_schema.clone();
            let checked = arguments.clone();
            let valid = tokio::task::spawn_blocking(move || {
                crate::mcp::compile_schema(&schema).is_ok_and(|s| s.is_valid(&checked))
            })
            .await
            .unwrap_or(false);
            if !valid {
                return Err(ToolError::invalid_input(
                    "card arguments do not match entry schema",
                ));
            }
            let source = MessageCardSource::Plugin {
                name: input.plugin,
                entry_id: input.entry,
                published_sha256: lease.sha256.clone(),
            };
            let id = publisher
                .commit(
                    source,
                    entry.title,
                    arguments,
                    json!({"content":[]}),
                    None,
                    &context,
                )
                .await
                .map_err(|_| ToolError::execution("card could not be saved"))?;
            if !input.wait_for_result {
                return Ok(json!({"card_id": id, "status": "published"}));
            }
            {
                let mut state = publisher
                    .session
                    .lock_state()
                    .map_err(|_| ToolError::execution("card interaction state unavailable"))?;
                state.pending_card_interactions.insert(
                    id.clone(),
                    crate::session::PendingCardInteraction {
                        run_id: publisher.run_id.clone(),
                        status: crate::session::CardInteractionStatus::Pending,
                    },
                );
            }
            let _ = publisher.events.send(RuntimeEvent::MessageCardsChanged {
                owner: publisher.owner.clone(),
            });
            loop {
                let changed = publisher.session.card_interaction_changed.notified();
                tokio::pin!(changed);
                changed.as_mut().enable();
                let current = publisher
                    .session
                    .lock_state()
                    .map_err(|_| ToolError::execution("card interaction state unavailable"))?
                    .pending_card_interactions
                    .get(&id)
                    .map(|entry| entry.status.clone());
                match current {
                    Some(crate::session::CardInteractionStatus::Resolved(result)) => {
                        if let Ok(mut state) = publisher.session.lock_state() {
                            state.pending_card_interactions.remove(&id);
                        }
                        let _ = publisher.events.send(RuntimeEvent::MessageCardsChanged {
                            owner: publisher.owner.clone(),
                        });
                        return Ok(json!({
                            "card_id": id,
                            "status": "completed",
                            "result": result,
                        }));
                    }
                    Some(crate::session::CardInteractionStatus::Cancelled) | None => {
                        if let Ok(mut state) = publisher.session.lock_state() {
                            state.pending_card_interactions.remove(&id);
                        }
                        let _ = publisher.events.send(RuntimeEvent::MessageCardsChanged {
                            owner: publisher.owner.clone(),
                        });
                        if context.cancellation.is_cancelled() {
                            return Err(ToolError::execution("card interaction cancelled"));
                        }
                        return Ok(json!({
                            "card_id": id,
                            "status": "cancelled",
                        }));
                    }
                    Some(crate::session::CardInteractionStatus::Pending) => {}
                }
                if context.cancellation.is_cancelled() {
                    if let Ok(mut state) = publisher.session.lock_state() {
                        state.pending_card_interactions.remove(&id);
                    }
                    let _ = publisher.events.send(RuntimeEvent::MessageCardsChanged {
                        owner: publisher.owner.clone(),
                    });
                    return Err(ToolError::execution("card interaction cancelled"));
                }
                tokio::select! {
                    _ = &mut changed => {},
                    _ = context.cancellation.cancelled() => {
                        if let Ok(mut state) = publisher.session.lock_state() {
                            state.pending_card_interactions.remove(&id);
                        }
                        let _ = publisher.events.send(RuntimeEvent::MessageCardsChanged {
                            owner: publisher.owner.clone(),
                        });
                        return Err(ToolError::execution("card interaction cancelled"));
                    }
                }
            }
        })
    }
}

pub(crate) struct UiAppAuthorizationFacts;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct OpenUiAppInput {
    /// Installed, enabled plugin name that declares the target workbench / UI app.
    plugin: String,
    /// Optional UI app entry ID (declared with kind="app"). When omitted and the plugin declares
    /// exactly one app entry, that workbench opens automatically.
    #[serde(default)]
    entry: Option<String>,
    /// Optional initial or locate arguments matching the app entry's input_schema.
    #[serde(default)]
    arguments: std::collections::BTreeMap<String, Value>,
    /// Optional tab instance key to reuse or focus a specific open instance of the app.
    #[serde(default)]
    instance_key: Option<String>,
}

pub(crate) struct OpenUiAppTool(pub(crate) CardPublisher);

impl Tool for OpenUiAppTool {
    type Input = OpenUiAppInput;
    type ResolvedInput = OpenUiAppInput;
    type Output = Value;

    fn name(&self) -> agent_types::ToolName {
        agent_types::ToolName::new("open_ui_app").expect("static tool name")
    }

    fn description(&self) -> String {
        "Open or focus a declared UI app / workbench (kind=\"app\") from an installed, enabled plugin directly in the user's right-side resource workspace. Use this whenever a plugin provides a visual workbench, configuration panel, or interactive dashboard so the user does not have to open it manually. Pass the plugin name, optional entry ID (auto-selected when the plugin declares a single app), and optional arguments matching the app entry schema. Do not pass HTML or a URL.".into()
    }

    fn resolve(&self, input: OpenUiAppInput) -> Result<ToolResolution<OpenUiAppInput>, ToolError> {
        let valid_entry = input
            .entry
            .as_deref()
            .is_none_or(|value| !value.is_empty() && value.len() <= 64);
        let valid_instance_key = input
            .instance_key
            .as_deref()
            .is_none_or(|value| !value.is_empty() && value.len() <= 64);
        if input.plugin.is_empty()
            || input.plugin.len() > 64
            || !valid_entry
            || !valid_instance_key
            || serde_json::to_vec(&input.arguments).map_or(true, |b| b.len() > 256 * 1024)
        {
            return Err(ToolError::invalid_input(
                "ui app target, instance_key, or arguments invalid",
            ));
        }
        let semantic = json!({
            "plugin": input.plugin,
            "entry": input.entry,
        });
        Ok(ToolResolution::with_facts(
            input,
            UiAppAuthorizationFacts,
            semantic,
        ))
    }

    fn execute<'a>(
        &'a self,
        input: OpenUiAppInput,
        context: ToolContext,
    ) -> ToolExecuteFuture<'a, Value> {
        Box::pin(async move {
            let publisher = &self.0;
            if publisher
                .plugin_allowlist
                .as_deref()
                .is_some_and(|allowed| !allowed.iter().any(|name| name == &input.plugin))
            {
                return Err(ToolError::execution(
                    "plugin not enabled for this assistant",
                ));
            }
            let entry_id = match input.entry {
                Some(entry_id) => entry_id,
                None => {
                    let catalog = publisher
                        .plugin
                        .list()
                        .await
                        .map_err(|_| ToolError::execution("plugin catalog unavailable"))?;
                    let plugin = catalog
                        .plugins
                        .into_iter()
                        .find(|item| item.name == input.plugin)
                        .ok_or_else(|| ToolError::execution("plugin not found"))?;
                    if !plugin.enabled || plugin.package_state != PluginPackageState::Available {
                        return Err(ToolError::execution("plugin is disabled or unavailable"));
                    }
                    let apps: Vec<_> = plugin
                        .ui
                        .into_iter()
                        .flat_map(|ui| ui.entries)
                        .filter(|entry| entry.kind == PluginUiEntryKind::App)
                        .collect();
                    match apps.as_slice() {
                        [] => {
                            return Err(ToolError::invalid_input(
                                "plugin does not declare any UI app entry",
                            ));
                        }
                        [single] => single.id.clone(),
                        many => {
                            let choices = many
                                .iter()
                                .map(|entry| format!("{} ({})", entry.id, entry.title))
                                .collect::<Vec<_>>()
                                .join(", ");
                            return Err(ToolError::invalid_input(format!(
                                "plugin declares multiple UI apps; specify entry: {choices}"
                            )));
                        }
                    }
                }
            };
            let (entry, _lease, _) = publisher
                .plugin
                .ui_entry(&input.plugin, &entry_id)
                .await
                .map_err(|_| ToolError::execution("ui app entry unavailable"))?;
            if entry.kind != PluginUiEntryKind::App {
                return Err(ToolError::invalid_input(
                    "entry is not a UI app; use publish_card for card entries",
                ));
            }
            let checked = Value::Object(
                input
                    .arguments
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
            );
            let schema = entry.input_schema.clone();
            let valid = tokio::task::spawn_blocking(move || {
                crate::mcp::compile_schema(&schema).is_ok_and(|s| s.is_valid(&checked))
            })
            .await
            .unwrap_or(false);
            if !valid {
                return Err(ToolError::invalid_input(
                    "ui app arguments do not match entry schema",
                ));
            }
            if context.cancellation.is_cancelled() {
                return Err(ToolError::execution("ui app open cancelled"));
            }
            let _ = publisher.events.send(RuntimeEvent::UiAppOpenRequested {
                session_id: publisher.session.id().clone(),
                target: UiAppTarget::Plugin {
                    name: input.plugin.clone(),
                    entry_id: entry.id.clone(),
                },
                arguments: input.arguments,
                instance_key: input.instance_key,
            });
            Ok(json!({
                "status": "opened",
                "plugin": input.plugin,
                "entry_id": entry.id,
                "title": entry.title,
            }))
        })
    }
}

fn invalid() -> RuntimeError {
    RuntimeError::InvalidRequest {
        reason: "卡片入口或执行身份已失效",
    }
}
