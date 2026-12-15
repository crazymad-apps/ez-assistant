//! 助理私有记忆：按范围存取，只进入该助理与主人聊天的系统提示词；全局记忆对助理只读。

use std::collections::BTreeMap;

use agent_memory::{
    PinnedMemoryDraft, PinnedMemoryPatch, PinnedMemoryStore, PinnedMemoryStoreError,
};
use assistant_protocol::{
    AssistantId, CreatePinnedMemoryRequest, DeleteAssistantRequest, ListPinnedMemoriesRequest,
    PrepareDeleteAssistantRequest, UpdatePinnedMemoryRequest,
};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::{PinnedMemoryScope, RuntimePinnedMemoryStore, SessionRole};

/// 按标签渲染两类记忆，便于断言各会话看到了什么。
struct MemoryPromptFactory;

impl SessionEnvironmentFactory for MemoryPromptFactory {
    fn create_environment(
        &self,
        request: crate::SessionEnvironmentFactoryRequest<'_>,
    ) -> Result<PreparedSessionEnvironment, SessionEnvironmentFactoryError> {
        let render = |tag: &str, memories: &[crate::StoredPinnedMemory]| {
            let body: Vec<_> = memories.iter().map(|m| m.entry.content.clone()).collect();
            format!("<{tag}>\n{}\n</{tag}>", body.join("\n"))
        };
        let context = request.memory_context;
        let mut parts = vec!["Base".to_owned()];
        if !context.pinned_memories.is_empty() {
            parts.push(render("pinned_memories", &context.pinned_memories));
        }
        if !context.assistant_memories.is_empty() {
            parts.push(render("assistant_memories", &context.assistant_memories));
        }
        parts.push("Directories".to_owned());
        Ok(test_environment(request, SystemPromptSnapshot::new(parts)))
    }

    fn create_fork_environment(
        &self,
        request: ForkSessionEnvironmentFactoryRequest<'_>,
    ) -> Result<PreparedSessionEnvironment, SessionEnvironmentFactoryError> {
        Ok(test_fork_environment(request))
    }
}

fn memory_runtime() -> AssistantRuntime {
    runtime_with_factories(
        Arc::new(StaticModelFactory::new(empty_model())),
        Arc::new(MemoryPromptFactory),
        ToolSetSnapshot::default(),
        32,
    )
}

async fn create_assistant(runtime: &AssistantRuntime, name: &str) -> AssistantId {
    runtime
        .create_assistant(
            serde_json::from_value(serde_json::json!({
                "name": name, "idempotency_key": format!("create-{name}"),
            }))
            .unwrap(),
        )
        .await
        .unwrap()
        .assistant_id
}

async fn remember(
    runtime: &AssistantRuntime,
    assistant_id: Option<&AssistantId>,
    content: &str,
) -> assistant_protocol::PinnedMemoryMutationResult {
    let expected_collection_revision = runtime
        .list_pinned_memories(ListPinnedMemoriesRequest {
            assistant_id: assistant_id.cloned(),
        })
        .await
        .unwrap()
        .collection
        .revision;
    runtime
        .create_pinned_memory(CreatePinnedMemoryRequest {
            assistant_id: assistant_id.cloned(),
            expected_collection_revision,
            category: "fact".to_owned(),
            content: content.to_owned(),
            attributes: BTreeMap::new(),
        })
        .await
        .unwrap()
}

async fn prompt(
    runtime: &AssistantRuntime,
    assistant_id: Option<&AssistantId>,
    role: SessionRole,
) -> String {
    let session = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .unwrap()
        .session
        .session_id;
    let catalog = runtime.prepare_session_skill_catalog(None).await.unwrap();
    runtime
        .prompt_sources()
        .generate(
            &session,
            None,
            crate::runtime::system_prompt::PromptOwner {
                new_assistant: None,
                assistant_id,
                contact_id: None,
                role,
                scheduled: false,
                custom_agent: None,
                reception_mode: None,
            },
            &catalog,
        )
        .await
        .unwrap()
        .system_prompt
        .parts()
        .join("\n")
}

#[tokio::test]
async fn private_memory_is_scoped_and_only_reaches_the_owner_chat() {
    let runtime = Arc::new(memory_runtime());
    let first = create_assistant(&runtime, "采购").await;
    let second = create_assistant(&runtime, "写作").await;
    remember(&runtime, None, "global fact").await;
    let private = remember(&runtime, Some(&first), "first secret").await;
    assert_eq!(
        private.collection.revision, 1,
        "private revision is its own"
    );
    assert_eq!(private.collection.items.len(), 1);

    let list = |assistant_id: Option<AssistantId>| {
        let runtime = &runtime;
        async move {
            runtime
                .list_pinned_memories(ListPinnedMemoriesRequest { assistant_id })
                .await
                .unwrap()
                .collection
                .items
                .into_iter()
                .map(|memory| memory.content)
                .collect::<Vec<_>>()
        }
    };
    assert_eq!(list(None).await, ["global fact"]);
    assert_eq!(list(Some(first.clone())).await, ["first secret"]);
    assert!(list(Some(second.clone())).await.is_empty());

    // 用全局范围修改私有条目不会生效。
    let memory = private.memory.unwrap();
    let crossed = runtime
        .update_pinned_memory(UpdatePinnedMemoryRequest {
            assistant_id: None,
            id: memory.id.clone(),
            expected_revision: memory.revision,
            category: memory.category.clone(),
            content: "overwritten".to_owned(),
            attributes: BTreeMap::new(),
        })
        .await
        .unwrap();
    assert!(!crossed.applied);
    assert_eq!(list(Some(first.clone())).await, ["first secret"]);

    let owner_chat = prompt(&runtime, Some(&first), SessionRole::Controller).await;
    assert!(owner_chat.contains("global fact") && owner_chat.contains("first secret"));
    assert!(owner_chat.contains("read-only for you"), "{owner_chat}");
    let other_chat = prompt(&runtime, Some(&second), SessionRole::Controller).await;
    assert!(other_chat.contains("global fact") && !other_chat.contains("first secret"));
    let work = prompt(&runtime, Some(&first), SessionRole::Standard).await;
    assert!(work.contains("global fact") && !work.contains("first secret"));
    assert!(work.contains("read-only here"), "{work}");
    let collaboration = prompt(&runtime, None, SessionRole::Standard).await;
    assert!(collaboration.contains("global fact") && !collaboration.contains("first secret"));

    // 删除助理一并删除它的私有记忆，全局记忆不受影响。
    let prepared = runtime
        .prepare_delete_assistant(PrepareDeleteAssistantRequest {
            assistant_id: first.clone(),
        })
        .await
        .unwrap();
    runtime
        .delete_assistant(DeleteAssistantRequest {
            assistant_id: first.clone(),
            confirmation_token: prepared.confirmation_token,
        })
        .await
        .unwrap();
    assert!(matches!(
        runtime
            .list_pinned_memories(ListPinnedMemoriesRequest {
                assistant_id: Some(first),
            })
            .await,
        Err(RuntimeError::AssistantNotFound)
    ));
    assert_eq!(list(None).await, ["global fact"]);
}

#[tokio::test]
async fn memory_tools_only_touch_their_own_scope() {
    let runtime = memory_runtime();
    let assistant = create_assistant(&runtime, "采购").await;
    let global = remember(&runtime, None, "global fact")
        .await
        .memory
        .unwrap();
    let session = SessionId::new("assistant-chat").unwrap();
    let tools = RuntimePinnedMemoryStore::new(
        runtime.store.clone(),
        session,
        PinnedMemoryScope::Assistant(assistant.clone()),
    );
    let token = CancellationToken::new();
    let pinned = tools
        .pin(
            PinnedMemoryDraft {
                category: agent_memory::PinnedMemoryCategory::new("fact").unwrap(),
                content: "private fact".to_owned(),
                attributes: BTreeMap::new(),
            },
            token.clone(),
        )
        .await
        .unwrap();
    let listed = tools.list(token.clone()).await.unwrap();
    assert_eq!(listed, [pinned]);

    // 全局条目对工具不可见，修改和删除都找不到。
    let global_id = agent_memory::PinnedMemoryId::new(global.id).unwrap();
    assert!(matches!(
        tools
            .update(
                global_id.clone(),
                PinnedMemoryPatch {
                    category: None,
                    content: Some("changed".to_owned()),
                    attributes: None,
                },
                token.clone(),
            )
            .await,
        Err(PinnedMemoryStoreError::NotFound { .. })
    ));
    assert!(matches!(
        tools.unpin(global_id, token).await,
        Err(PinnedMemoryStoreError::NotFound { .. })
    ));
    let global_items = runtime
        .list_pinned_memories(ListPinnedMemoriesRequest::default())
        .await
        .unwrap()
        .collection
        .items;
    assert_eq!(global_items.len(), 1);
    assert_eq!(global_items[0].content, "global fact");

    // 工作会话只保留列出记忆。
    let mut registry = ToolRegistry::new();
    for name in [
        "list_pinned_memories",
        "pin_memory",
        "update_pinned_memory",
        "unpin_memory",
    ] {
        registry
            .register(ScriptedTool::succeed(
                name,
                json!({"ok": true}),
                OrderLog::new(),
            ))
            .unwrap();
    }
    let kept = crate::runtime::assistant_capability::strip_memory_writes(registry.snapshot());
    let names: Vec<_> = kept
        .definitions()
        .iter()
        .map(|definition| definition.name.as_str().to_owned())
        .collect();
    assert_eq!(names, ["list_pinned_memories"]);
}

#[tokio::test]
async fn full_private_memory_rejects_new_entries_without_touching_global() {
    let runtime = memory_runtime();
    let assistant = create_assistant(&runtime, "采购").await;
    let limit = crate::pinned_memory_limits().max_entries.get();
    for index in 0..limit {
        remember(&runtime, Some(&assistant), &format!("fact {index}")).await;
    }

    let tools = RuntimePinnedMemoryStore::new(
        runtime.store.clone(),
        SessionId::new("assistant-chat").unwrap(),
        PinnedMemoryScope::Assistant(assistant.clone()),
    );
    let rejected = tools
        .pin(
            PinnedMemoryDraft {
                category: agent_memory::PinnedMemoryCategory::new("fact").unwrap(),
                content: "one more".to_owned(),
                attributes: BTreeMap::new(),
            },
            CancellationToken::new(),
        )
        .await;
    assert!(matches!(
        rejected,
        Err(PinnedMemoryStoreError::CapacityExceeded { .. })
    ));
    let global = runtime
        .list_pinned_memories(ListPinnedMemoriesRequest::default())
        .await
        .unwrap()
        .collection;
    assert!(global.items.is_empty(), "nothing spills into global memory");
    let private = runtime
        .list_pinned_memories(ListPinnedMemoriesRequest {
            assistant_id: Some(assistant),
        })
        .await
        .unwrap()
        .collection;
    assert_eq!(private.items.len(), limit);
}
