//! 助理私有记忆：按范围存取，只进入该助理与主人聊天的系统提示词；全局记忆对助理只读。

use std::collections::BTreeMap;

use agent_memory::{
    PinnedMemoryDraft, PinnedMemoryPatch, PinnedMemoryStore, PinnedMemoryStoreError,
};
use assistant_protocol::{
    AssistantChannelPlatform, AssistantContactId, AssistantId, AssistantMemoryRequestDecision,
    AssistantReceptionMode, ClearContactMemoriesRequest, CreatePinnedMemoryRequest,
    DeleteAssistantRequest, ListAssistantMemoryRequestsRequest, ListPinnedMemoriesRequest,
    PrepareDeleteAssistantRequest, ResolveAssistantMemoryRequestRequest, SecretValue,
    UpdatePinnedMemoryRequest,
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
        if !context.contact_memories.is_empty() {
            parts.push(render("contact_memories", &context.contact_memories));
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
            contact_id: None,
        })
        .await
        .unwrap()
        .collection
        .revision;
    runtime
        .create_pinned_memory(CreatePinnedMemoryRequest {
            assistant_id: assistant_id.cloned(),
            contact_id: None,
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
    reception_prompt(runtime, assistant_id, None, role, None).await
}

async fn reception_prompt(
    runtime: &AssistantRuntime,
    assistant_id: Option<&AssistantId>,
    contact_id: Option<&AssistantContactId>,
    role: SessionRole,
    reception_mode: Option<AssistantReceptionMode>,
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
                contact_id,
                role,
                scheduled: false,
                custom_agent: None,
                reception_mode,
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
                .list_pinned_memories(ListPinnedMemoriesRequest {
                    assistant_id,
                    contact_id: None,
                })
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
            contact_id: None,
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
                contact_id: None,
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
            contact_id: None,
        })
        .await
        .unwrap()
        .collection;
    assert_eq!(private.items.len(), limit);
}

/// 为助理登记一个连接和一位联系人。
async fn add_contact(runtime: &AssistantRuntime, assistant_id: &AssistantId) -> AssistantContactId {
    let channel = runtime
        .add_assistant_channel(
            assistant_id.clone(),
            AssistantChannelPlatform::DingTalk,
            format!("app-{assistant_id}"),
            SecretValue::new("secret".into()),
        )
        .await
        .unwrap();
    runtime
        .store
        .upsert_assistant_contact(crate::NewAssistantContact {
            contact_id: AssistantContactId::new(format!("c-{assistant_id}")).unwrap(),
            channel_id: channel.channel_id,
            account: "zhang".into(),
            display_name: "张三".into(),
            at_ms: 1,
            group_reception: None,
        })
        .await
        .unwrap()
        .contact_id
}

async fn remember_for_contact(
    runtime: &AssistantRuntime,
    assistant_id: &AssistantId,
    contact_id: &AssistantContactId,
    content: &str,
) -> assistant_protocol::PinnedMemoryMutationResult {
    let revision = runtime
        .list_pinned_memories(ListPinnedMemoriesRequest {
            assistant_id: Some(assistant_id.clone()),
            contact_id: Some(contact_id.clone()),
        })
        .await
        .unwrap()
        .collection
        .revision;
    runtime
        .create_pinned_memory(CreatePinnedMemoryRequest {
            assistant_id: Some(assistant_id.clone()),
            contact_id: Some(contact_id.clone()),
            expected_collection_revision: revision,
            category: "fact".to_owned(),
            content: content.to_owned(),
            attributes: BTreeMap::new(),
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn reception_prompt_reads_assistant_and_contact_memory_but_not_global() {
    let runtime = Arc::new(memory_runtime());
    let assistant = create_assistant(&runtime, "客服").await;
    let contact = add_contact(&runtime, &assistant).await;
    remember(&runtime, None, "global fact").await;
    remember(&runtime, Some(&assistant), "assistant fact").await;
    let created = remember_for_contact(&runtime, &assistant, &contact, "contact fact").await;
    assert_eq!(created.collection.revision, 1);
    assert_eq!(created.collection.capabilities.max_pinned_entries, 64);

    // 助理范围不含分身记忆。
    let owned = runtime
        .list_pinned_memories(ListPinnedMemoriesRequest {
            assistant_id: Some(assistant.clone()),
            contact_id: None,
        })
        .await
        .unwrap()
        .collection;
    assert_eq!(owned.items.len(), 1);
    assert_eq!(owned.items[0].content, "assistant fact");

    for mode in [
        AssistantReceptionMode::Delegate,
        AssistantReceptionMode::SelfService,
    ] {
        let text = reception_prompt(
            &runtime,
            Some(&assistant),
            Some(&contact),
            SessionRole::Controller,
            Some(mode),
        )
        .await;
        assert!(
            text.contains("<assistant_memories>\nassistant fact"),
            "{text}"
        );
        assert!(text.contains("<contact_memories>\ncontact fact"), "{text}");
        assert!(!text.contains("global fact"), "{text}");
    }
    let reply_only = reception_prompt(
        &runtime,
        Some(&assistant),
        Some(&contact),
        SessionRole::Controller,
        Some(AssistantReceptionMode::ReplyOnly),
    )
    .await;
    assert!(
        !reply_only.contains("assistant fact") && !reply_only.contains("contact fact"),
        "{reply_only}"
    );
    // 为联系人办事的工作会话不带任何记忆。
    let work = reception_prompt(
        &runtime,
        Some(&assistant),
        Some(&contact),
        SessionRole::Standard,
        Some(AssistantReceptionMode::Delegate),
    )
    .await;
    assert!(
        !work.contains("assistant fact") && !work.contains("contact fact"),
        "{work}"
    );
    let owner = prompt(&runtime, Some(&assistant), SessionRole::Controller).await;
    assert!(owner.contains("assistant fact"));
    assert!(!owner.contains("contact fact"));

    // 联系人须同时给出所属助理，且属于该助理。
    let other = create_assistant(&runtime, "其他").await;
    assert!(
        runtime
            .list_pinned_memories(ListPinnedMemoriesRequest {
                assistant_id: Some(other),
                contact_id: Some(contact.clone()),
            })
            .await
            .is_err()
    );
    assert!(
        runtime
            .list_pinned_memories(ListPinnedMemoriesRequest {
                assistant_id: None,
                contact_id: Some(contact.clone()),
            })
            .await
            .is_err()
    );

    let cleared = runtime
        .clear_contact_memories(ClearContactMemoriesRequest {
            assistant_id: assistant.clone(),
            contact_id: contact,
        })
        .await
        .unwrap();
    assert!(cleared.collection.items.is_empty());
    assert_eq!(cleared.collection.revision, 2);
}

#[tokio::test]
async fn owner_resolves_memory_requests_and_stale_targets_are_kept() {
    let runtime = Arc::new(memory_runtime());
    let assistant = create_assistant(&runtime, "客服").await;
    let contact = add_contact(&runtime, &assistant).await;
    let memory = remember(&runtime, Some(&assistant), "office in Room 3")
        .await
        .memory
        .unwrap();
    let submit = |id: &str, action, proposal: Option<&str>| {
        let runtime = runtime.clone();
        let request = crate::StoredMemoryRequest {
            request_id: id.to_owned(),
            assistant_id: assistant.clone(),
            contact_id: contact.clone(),
            source_session_id: SessionId::new("s-reception").unwrap(),
            action,
            target: (action != crate::MemoryRequestAction::Create).then(|| {
                crate::MemoryRequestTarget {
                    memory_id: agent_memory::PinnedMemoryId::new(memory.id.clone()).unwrap(),
                    original_category: "fact".to_owned(),
                    original_content: "office in Room 3".to_owned(),
                    original_revision: 1,
                }
            }),
            proposal: proposal.map(|content| crate::MemoryProposal {
                category: "fact".to_owned(),
                content: content.to_owned(),
            }),
            reason: "colleagues ask".to_owned(),
            created_at_ms: 1,
        };
        async move { runtime.store.submit_memory_request(request).await.unwrap() }
    };
    let resolve = |id: &str, decision| {
        let runtime = runtime.clone();
        let request = ResolveAssistantMemoryRequestRequest {
            assistant_id: assistant.clone(),
            request_id: id.to_owned(),
            decision,
        };
        async move { runtime.resolve_assistant_memory_request(request).await }
    };

    submit(
        "r-new",
        crate::MemoryRequestAction::Create,
        Some("lunch at noon"),
    )
    .await;
    submit(
        "r-move",
        crate::MemoryRequestAction::Update,
        Some("office in Room 5"),
    )
    .await;
    submit("r-drop", crate::MemoryRequestAction::Delete, None).await;
    let listed = runtime
        .list_assistant_memory_requests(ListAssistantMemoryRequestsRequest {
            assistant_id: assistant.clone(),
        })
        .await
        .unwrap()
        .requests;
    assert_eq!(listed.len(), 3);
    let moving = listed.iter().find(|r| r.request_id == "r-move").unwrap();
    assert_eq!(moving.contact_name, "张三");
    assert_eq!(moving.current.as_ref().unwrap().revision, 1);

    let created = resolve("r-new", AssistantMemoryRequestDecision::Approve)
        .await
        .unwrap();
    assert!(created.applied);
    assert_eq!(created.requests.len(), 2);
    assert!(
        created
            .collection
            .items
            .iter()
            .any(|item| item.content == "lunch at noon")
    );

    // 主人先改了原条目：原样批准不生效，申请保留；修改后批准按当前内容执行。
    runtime
        .update_pinned_memory(UpdatePinnedMemoryRequest {
            assistant_id: Some(assistant.clone()),
            contact_id: None,
            id: memory.id.clone(),
            expected_revision: 1,
            category: "fact".to_owned(),
            content: "office in Room 4".to_owned(),
            attributes: BTreeMap::new(),
        })
        .await
        .unwrap();
    let stale = resolve("r-move", AssistantMemoryRequestDecision::Approve)
        .await
        .unwrap();
    assert!(!stale.applied);
    assert!(stale.requests.iter().any(|r| r.request_id == "r-move"));
    let edited = resolve(
        "r-move",
        AssistantMemoryRequestDecision::ApproveEdited {
            category: "fact".to_owned(),
            content: "office in Room 6".to_owned(),
        },
    )
    .await
    .unwrap();
    assert!(edited.applied);
    assert!(
        edited
            .collection
            .items
            .iter()
            .any(|item| item.content == "office in Room 6")
    );

    assert!(
        resolve(
            "r-drop",
            AssistantMemoryRequestDecision::ApproveEdited {
                category: "fact".to_owned(),
                content: "x".to_owned(),
            },
        )
        .await
        .is_err()
    );
    let rejected = resolve("r-drop", AssistantMemoryRequestDecision::Reject)
        .await
        .unwrap();
    assert!(rejected.applied);
    assert!(rejected.requests.is_empty());
    assert!(
        rejected
            .collection
            .items
            .iter()
            .any(|item| item.content == "office in Room 6"),
        "rejecting a delete keeps the entry"
    );
    assert!(
        resolve("r-drop", AssistantMemoryRequestDecision::Reject)
            .await
            .is_err()
    );
}

/// 写入一条分身记忆并返回结果，失败时不 panic，便于断言上限。
async fn try_remember_for_contact(
    runtime: &AssistantRuntime,
    assistant_id: &AssistantId,
    contact_id: &AssistantContactId,
    content: String,
) -> crate::RuntimeResult<assistant_protocol::PinnedMemoryMutationResult> {
    let revision = runtime
        .list_pinned_memories(ListPinnedMemoriesRequest {
            assistant_id: Some(assistant_id.clone()),
            contact_id: Some(contact_id.clone()),
        })
        .await
        .unwrap()
        .collection
        .revision;
    runtime
        .create_pinned_memory(CreatePinnedMemoryRequest {
            assistant_id: Some(assistant_id.clone()),
            contact_id: Some(contact_id.clone()),
            expected_collection_revision: revision,
            category: "fact".to_owned(),
            content,
            attributes: BTreeMap::new(),
        })
        .await
}

async fn count(
    runtime: &AssistantRuntime,
    assistant_id: Option<&AssistantId>,
    contact_id: Option<&AssistantContactId>,
) -> usize {
    runtime
        .list_pinned_memories(ListPinnedMemoriesRequest {
            assistant_id: assistant_id.cloned(),
            contact_id: contact_id.cloned(),
        })
        .await
        .unwrap()
        .collection
        .items
        .len()
}

/// C9：分身记忆超出 64 条或 32 KB 时写入失败，不落到其他范围。
#[tokio::test]
async fn contact_memory_rejects_writes_beyond_entry_and_size_limits() {
    let runtime = Arc::new(memory_runtime());
    let assistant = create_assistant(&runtime, "客服").await;
    let contact = add_contact(&runtime, &assistant).await;
    for index in 0..64 {
        try_remember_for_contact(&runtime, &assistant, &contact, format!("fact {index}"))
            .await
            .unwrap();
    }
    assert!(
        try_remember_for_contact(&runtime, &assistant, &contact, "fact 64".to_owned())
            .await
            .is_err()
    );
    assert_eq!(count(&runtime, Some(&assistant), Some(&contact)).await, 64);

    let sized = create_assistant(&runtime, "采购").await;
    let sized_contact = add_contact(&runtime, &sized).await;
    let mut rejected = false;
    for index in 0..40 {
        let content = format!("{index:02}{}", "x".repeat(1024));
        if try_remember_for_contact(&runtime, &sized, &sized_contact, content)
            .await
            .is_err()
        {
            rejected = true;
            break;
        }
    }
    assert!(rejected, "32 KB snapshot limit was not enforced");
    assert!(count(&runtime, Some(&sized), Some(&sized_contact)).await < 32);

    // 失败的写入没有落到助理记忆或全局记忆。
    assert_eq!(count(&runtime, Some(&assistant), None).await, 0);
    assert_eq!(count(&runtime, Some(&sized), None).await, 0);
    assert_eq!(count(&runtime, None, None).await, 0);
}

/// C6：助理记忆已满时批准新增申请不生效，申请保留。
#[tokio::test]
async fn approving_a_create_request_into_full_assistant_memory_keeps_it() {
    let runtime = Arc::new(memory_runtime());
    let assistant = create_assistant(&runtime, "客服").await;
    let contact = add_contact(&runtime, &assistant).await;
    for index in 0..256 {
        remember(&runtime, Some(&assistant), &format!("fact {index}")).await;
    }
    runtime
        .store
        .submit_memory_request(crate::StoredMemoryRequest {
            request_id: "r-full".to_owned(),
            assistant_id: assistant.clone(),
            contact_id: contact,
            source_session_id: SessionId::new("s-reception").unwrap(),
            action: crate::MemoryRequestAction::Create,
            target: None,
            proposal: Some(crate::MemoryProposal {
                category: "fact".to_owned(),
                content: "one more".to_owned(),
            }),
            reason: "useful".to_owned(),
            created_at_ms: 1,
        })
        .await
        .unwrap();
    let result = runtime
        .resolve_assistant_memory_request(ResolveAssistantMemoryRequestRequest {
            assistant_id: assistant.clone(),
            request_id: "r-full".to_owned(),
            decision: AssistantMemoryRequestDecision::Approve,
        })
        .await
        .unwrap();
    assert!(!result.applied);
    assert!(result.requests.iter().any(|r| r.request_id == "r-full"));
    assert_eq!(result.collection.items.len(), 256);
}
