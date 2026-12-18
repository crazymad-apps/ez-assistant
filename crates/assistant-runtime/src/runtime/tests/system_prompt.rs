//! 系统提示词只在创建和压缩时生成；其余变化随输入告知，没有变化就不重复。

use super::*;
use assistant_protocol::{GetPersonaRequest, GetSystemContextRequest, SetPersonaRequest};

struct PersonaPromptFactory;

impl SessionEnvironmentFactory for PersonaPromptFactory {
    fn create_environment(
        &self,
        request: crate::SessionEnvironmentFactoryRequest<'_>,
    ) -> Result<PreparedSessionEnvironment, SessionEnvironmentFactoryError> {
        let persona = &request.memory_context.persona;
        let mut parts = vec!["Base".to_owned()];
        if persona.enabled {
            parts.push(format!("<persona>\n{}\n</persona>", persona.content));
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

async fn set_persona(runtime: &AssistantRuntime, content: Option<&str>) {
    let expected_revision = runtime
        .get_persona(GetPersonaRequest {})
        .await
        .unwrap()
        .persona
        .revision;
    runtime
        .set_persona(SetPersonaRequest {
            expected_revision,
            enabled: content.is_some(),
            content: content.unwrap_or_default().to_owned(),
        })
        .await
        .unwrap();
}

async fn run(runtime: &AssistantRuntime, session: &assistant_protocol::SessionId, text: &str) {
    let accepted = runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            session_id: session.clone(),
            message: text.into(),
            variant: assistant_protocol::AgentVariant::Build,
            mode: assistant_protocol::SubmitInputMode::Normal,
            attachment_ids: Vec::new(),
            quotes: Vec::new(),
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .unwrap();
    assert_eq!(
        wait_for_terminal(runtime, session, &accepted.run.run_id)
            .await
            .status,
        assistant_protocol::RunStatus::Completed
    );
}

async fn start(
    replies: Vec<ModelScript>,
) -> (
    AssistantRuntime,
    Arc<ScriptedModelService>,
    assistant_protocol::SessionId,
) {
    let model = Arc::new(ScriptedModelService::new(
        model_capabilities(true),
        8_192,
        replies,
    ));
    let runtime = runtime_with_factories(
        Arc::new(StaticModelFactory::new(model.clone())),
        Arc::new(PersonaPromptFactory),
        ToolSetSnapshot::default(),
        64,
    );
    let session = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .unwrap()
        .session
        .session_id;
    (runtime, model, session)
}

fn reply(id: &str) -> ModelScript {
    ModelScript::Events(message_events(&assistant_text(id, "done")))
}

/// 最后一条用户消息中的变化告知。
fn notice(request: &agent_model::ModelRequest) -> Option<String> {
    let Some(ConversationMessage::User(user)) = request.conversation.messages.last() else {
        panic!("request must end with the user input");
    };
    user.parts.iter().find_map(|part| match part {
        UserPart::InternalContext(part) if part.kind == "system_prompt_update" => {
            Some(part.text.clone())
        }
        _ => None,
    })
}

#[tokio::test]
async fn changes_are_announced_once_and_compaction_rebuilds_the_prompt() {
    let (runtime, model, session) = start(
        (0..8)
            .map(|index| reply(&format!("reply-{index}")))
            .collect(),
    )
    .await;
    run(&runtime, &session, "unchanged").await;
    set_persona(&runtime, Some("first")).await;
    run(&runtime, &session, "changed").await;
    run(&runtime, &session, "still first").await;
    set_persona(&runtime, None).await;
    run(&runtime, &session, "cleared").await;
    run(&runtime, &session, "still cleared").await;
    set_persona(&runtime, Some("second")).await;
    run(&runtime, &session, "changed again").await;

    let requests = model.take_requests();
    assert!(
        requests
            .iter()
            .all(|request| request.system == requests[0].system),
        "the system prompt must not change between compactions"
    );
    let notices: Vec<_> = requests.iter().map(notice).collect();
    assert!(notices[0].is_none() && notices[2].is_none() && notices[4].is_none());
    assert!(notices[1].as_ref().unwrap().contains("first"));
    assert!(
        notices[3]
            .as_ref()
            .unwrap()
            .contains("You are EZ Assistant.")
    );
    assert!(notices[5].as_ref().unwrap().contains("second"));

    // 最近一条消息带着“second”被保留；压缩前又改了一次，必须以最新内容覆盖它。
    set_persona(&runtime, Some("third")).await;
    let generation = runtime
        .get_session_view(GetSessionViewRequest {
            session_id: session.clone(),
        })
        .await
        .unwrap()
        .snapshot
        .value
        .conversation_generation;
    runtime
        .compact_session(assistant_protocol::CompactSessionRequest {
            session_id: session.clone(),
            operation_id: assistant_protocol::IdempotencyKey::new("rebuild-prompt").unwrap(),
            expected_generation: generation,
        })
        .await
        .unwrap();
    run(&runtime, &session, "after compaction").await;
    let last = model.take_requests().pop().unwrap();
    assert!(last.system.parts().join("\n").contains("third"));
    assert_eq!(last.system.parts().last().unwrap(), "Directories");
    assert!(notice(&last).is_none());
    let conversation = serde_json::to_string(&last.conversation).unwrap();
    assert!(!conversation.contains("first"));
    assert!(conversation.rfind("third") > conversation.rfind("second"));

    // 保存的提示词与实际使用的一致。
    let stored = runtime.store.load_session_state(&session).await.unwrap();
    assert_eq!(stored.state.sessions[0].system_prompt, last.system);
    let shown = runtime
        .get_system_context(GetSystemContextRequest {
            session_id: session,
        })
        .await
        .unwrap();
    assert_eq!(shown.snapshot.parts, last.system.parts());
}

#[tokio::test]
async fn compaction_inside_a_run_continues_with_the_rebuilt_prompt() {
    let (runtime, model, session) = start(vec![
        reply("first"),
        ModelScript::FailEstablishment(ModelError::ContextOverflow {
            message: "fixture overflow".into(),
        }),
        reply("summary"),
        reply("second"),
    ])
    .await;
    run(&runtime, &session, "first").await;
    set_persona(&runtime, Some("latest")).await;
    run(&runtime, &session, "second").await;
    let requests = model.take_requests();
    assert_eq!(requests[1].system, requests[0].system);
    let resumed = requests.last().unwrap();
    assert!(matches!(
        resumed.conversation.messages.first(),
        Some(ConversationMessage::ContextSummary(_))
    ));
    assert!(resumed.system.parts().join("\n").contains("latest"));
}

#[tokio::test]
async fn each_kind_of_session_gets_its_own_identity_and_model() {
    use crate::SessionRole;
    use assistant_protocol::{AssistantReceptionMode, ModelSelection};
    let (runtime, _, session) = start(Vec::new()).await;
    set_persona(&runtime, Some("global identity")).await;
    let assistant = runtime
        .create_assistant(
            serde_json::from_value(serde_json::json!({
                "name": "小明", "work_instructions": "先报价后下单", "idempotency_key": "identity",
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    let controller = runtime
        .store
        .assistants(crate::AssistantLookup::Id(assistant.assistant_id.clone()))
        .await
        .unwrap()
        .remove(0)
        .controller_session_id;
    let chat = runtime.session(&controller).await.unwrap();
    let created = chat.current_system_prompt().unwrap().parts().join("\n");
    assert!(created.contains("小明") && created.contains("先报价后下单"));
    assert!(!created.contains("global identity"));

    let collaboration = runtime.session(&session).await.unwrap();
    let sources = runtime.prompt_sources();
    let prompt = sources.rebuild(&collaboration).await.unwrap().system_prompt;
    assert!(prompt.parts().join("\n").contains("global identity"));

    let catalog = runtime.prepare_session_skill_catalog(None).await.unwrap();
    let contact = assistant_protocol::AssistantContactId::new("contact").unwrap();
    for (role, contact_id, named) in [
        (SessionRole::Standard, None, false),
        (SessionRole::Controller, Some(&contact), true),
    ] {
        let prompt = sources
            .generate(
                &session,
                None,
                crate::runtime::system_prompt::PromptOwner {
                    new_assistant: None,
                    assistant_id: Some(&assistant.assistant_id),
                    contact_id,
                    role,
                    scheduled: false,
                    custom_agent: None,
                    reception_mode: contact_id.map(|_| AssistantReceptionMode::ReplyOnly),
                },
                &catalog,
            )
            .await
            .unwrap()
            .system_prompt
            .parts()
            .join("\n");
        assert_eq!(prompt.contains("小明"), named, "{prompt}");
        assert_eq!(prompt.contains("先报价后下单"), named);
        assert!(!prompt.contains("global identity"));
    }

    // 聊天与工作各用各的模型；没有单独设置时相同。
    let selection = |model: &str| -> ModelSelection {
        serde_json::from_value(serde_json::json!({
            "provider_instance_id": "provider", "model_id": model,
        }))
        .unwrap()
    };
    use assistant_protocol::ReasoningEffortKey::{High, Low};
    let mut saved = assistant.clone();
    // 工作模型为空时，单独保存的工作强度不生效。
    saved.reasoning_effort = Some(High);
    saved.work_reasoning_effort = Some(Low);
    for work in [None, Some(selection("work"))] {
        saved.model_selection = Some(selection("chat"));
        saved.work_model_selection = work.clone();
        runtime.store.update_assistant(saved.clone()).await.unwrap();
        for (role, expected) in [
            (SessionRole::Controller, selection("chat")),
            (
                SessionRole::Standard,
                work.clone().unwrap_or(selection("chat")),
            ),
        ] {
            let settings = crate::runtime::assistant_capability::load(
                runtime.store.as_ref(),
                Some(&assistant.assistant_id),
                None,
                role,
            )
            .await
            .unwrap()
            .unwrap();
            let work_effort = role == SessionRole::Standard && work.is_some();
            assert_eq!(settings.model, Some(expected));
            assert_eq!(
                settings.reasoning_effort,
                Some(if work_effort { Low } else { High })
            );
        }
    }
}

/// v0.37.2 F01 验收 C8：记忆变化通知点名被删除或改写的旧条目，未变的条目不列出。
#[test]
fn memory_notice_names_entries_that_no_longer_apply() {
    let memories = |entries: &[(&str, &str)]| {
        let body: String = entries
            .iter()
            .map(|(id, content)| {
                format!("<memory id=\"{id}\" category=\"偏好\">\n<content>{content}</content>\n</memory>\n")
            })
            .collect();
        SystemPromptSnapshot::new(vec![format!(
            "<contact_memories>\n<entries>\n{body}</entries>\n</contact_memories>"
        )])
    };
    let prompt = memories(&[("pm-a", "回复一律用英文"), ("pm-b", "来自海外采购部")]);
    let latest = memories(&[("pm-b", "来自海外采购部"), ("pm-c", "回复以“张工好”开头")]);
    let notice = crate::runtime::system_prompt::updates(
        &agent_types::ConversationSnapshot::default(),
        &prompt,
        &latest,
    )
    .unwrap()
    .expect("changed memory is announced");
    let text: String = notice
        .parts
        .iter()
        .filter_map(|part| match part {
            UserPart::InternalContext(part) => Some(part.text.as_str()),
            _ => None,
        })
        .collect();
    let (_, withdrawn) = text
        .split_once("no longer apply")
        .expect("withdrawn entries are named");
    assert!(withdrawn.contains("- 回复一律用英文"), "{text}");
    assert!(!withdrawn.contains("来自海外采购部"), "{text}");
    assert!(!withdrawn.contains("张工好"), "{text}");

    // 只新增条目时不附加失效清单。
    let added = memories(&[
        ("pm-a", "回复一律用英文"),
        ("pm-b", "来自海外采购部"),
        ("pm-c", "回复以“张工好”开头"),
    ]);
    let notice = crate::runtime::system_prompt::updates(
        &agent_types::ConversationSnapshot::default(),
        &prompt,
        &added,
    )
    .unwrap()
    .unwrap();
    assert!(notice.parts.iter().all(|part| match part {
        UserPart::InternalContext(part) => !part.text.contains("no longer apply"),
        _ => true,
    }));
}
