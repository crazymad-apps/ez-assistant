//! 助理主控使用工作区：查看、新建、复用与范围（v0.37.2 F04 M1）。
use super::contact_confirmations::{
    DynamicModel, SeenModelRequests, no_reply_events, runtime_with_ttl,
    setup_assistant_and_channel, tool_call_events, wait_for,
};
use super::contact_schedules::message_from;
use super::*;
use assistant_protocol::{
    AssistantChannelReception, AssistantId, AssistantReceptionMode, CreateSubscriptionRequest,
    DeleteAssistantRequest, ListWorkspacesRequest, PrepareDeleteAssistantRequest,
    RegisterWorkspaceRequest, RemoveWorkspaceRequest, SubscriptionConfiguration,
    UpdateAssistantRequest, WorkspaceId, WorkspaceSummary,
};

const NEW_PROJECT: &str = "NEW-PROJECT";
const USE_DIRECTORY: &str = "USE-DIRECTORY";
const ASK: &str = "你好";

/// 主控收到 NEW_PROJECT 时新建工作区并在其中建工作会话，收到 USE_DIRECTORY 时登记已有目录。
fn fixture() -> (Arc<AssistantRuntime>, SeenModelRequests) {
    let seen: SeenModelRequests = Arc::new(Mutex::new(Vec::new()));
    let model = Arc::new(DynamicModel {
        capabilities: model_capabilities(true),
        seen: seen.clone(),
        responder: Arc::new(|idx, tools, last| {
            if !tools.iter().any(|tool| tool == "create_workspace") {
                return no_reply_events(&format!("other-{idx}"));
            }
            let call = |name: &str, args| tool_call_events(&format!("{name}-{idx}"), name, args);
            if last.contains("created_by_you") {
                let start = last.find("w_").expect("workspace id");
                let id: String = last[start..]
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
                    .collect();
                return call(
                    "create_work_session",
                    json!({"title": "第一步", "workspace_id": id}),
                );
            }
            if last.contains(NEW_PROJECT) {
                return call("create_workspace", json!({"name": "方屿"}));
            }
            if last.contains(USE_DIRECTORY) {
                return call(
                    "create_workspace",
                    json!({"name": "已有", "directory": "/workspace/existing"}),
                );
            }
            no_reply_events(&format!("quiet-{idx}"))
        }),
    });
    let runtime = runtime_with_ttl(model, Duration::from_secs(60));
    runtime.set_subscription_endpoint("http://127.0.0.1:1/subscriptions/personal".into());
    (runtime, seen)
}

fn delegate() -> AssistantChannelReception {
    AssistantChannelReception {
        enabled: true,
        mode: AssistantReceptionMode::Delegate,
        ..Default::default()
    }
}

/// 借一次订阅事件把文本送进助理主控。
async fn tell_controller(runtime: &Arc<AssistantRuntime>, assistant: &AssistantId, text: &str) {
    let created = runtime
        .create_subscription(CreateSubscriptionRequest {
            assistant_id: assistant.clone(),
            contact_id: None,
            configuration: SubscriptionConfiguration {
                name: "测试".into(),
                instructions: None,
                interval_minutes: 1,
            },
        })
        .await
        .unwrap();
    runtime
        .accept_subscription_event(
            &created.subscription.subscription_id,
            created.token.expose(),
            super::super::subscriptions::SubscriptionPush {
                title: None,
                text: text.into(),
                url: None,
                occurred_at_ms: None,
                event_id: None,
            },
        )
        .await
        .unwrap();
    runtime
        .deliver_due_subscriptions(super::super::now_ms().unwrap() + 6_000)
        .await
        .unwrap();
}

async fn workspaces(runtime: &AssistantRuntime) -> Vec<WorkspaceSummary> {
    runtime
        .list_workspaces(ListWorkspacesRequest::default())
        .await
        .unwrap()
        .workspaces
}

fn new_id(n: usize) -> WorkspaceId {
    WorkspaceId::new(format!("w_test-{n}")).unwrap()
}

/// 主控新建工作区并在其中派工，创建者可见；分身没有这两个工具；删除助理后项目保留、创建者清空。
#[tokio::test]
async fn the_assistant_opens_work_sessions_in_a_workspace_it_created() {
    let (runtime, seen) = fixture();
    let (assistant, channel) = setup_assistant_and_channel(&runtime, delegate()).await;
    tell_controller(&runtime, &assistant, NEW_PROJECT).await;
    wait_for("work session created", || {
        seen.lock()
            .unwrap()
            .iter()
            .any(|(_, last)| last.contains("\"work_"))
            .then_some(())
    })
    .await;
    let created = workspaces(&runtime).await.remove(0);
    assert_eq!(created.label, "方屿");
    assert_eq!(created.user_directory, None);
    assert_eq!(created.created_by_assistant_id.as_ref(), Some(&assistant));
    let sessions = runtime
        .store
        .query_session_summaries(crate::SessionSummaryQuery {
            assistant_id: Some(assistant.clone()),
            role: Some(assistant_protocol::SessionRoleSnapshot::Standard),
            limit: 10,
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(
        sessions[0].workspace_id.as_ref(),
        Some(&created.workspace_id)
    );

    // 调试图谱带上会话所在的工作区，主人移除后仍给出名称。
    for removed in [false, true] {
        if removed {
            runtime
                .remove_workspace(RemoveWorkspaceRequest {
                    workspace_id: created.workspace_id.clone(),
                })
                .await
                .unwrap();
        }
        let graph = runtime
            .get_assistant_debug_graph(assistant_protocol::GetAssistantDebugGraphRequest {
                assistant_id: assistant.clone(),
            })
            .await
            .unwrap();
        assert_eq!(
            graph.workspaces,
            [assistant_protocol::AssistantDebugWorkspace {
                workspace_id: created.workspace_id.clone(),
                label: "方屿".into(),
                removed,
            }]
        );
    }
    runtime
        .restore_workspace(assistant_protocol::RestoreWorkspaceRequest {
            workspace_id: created.workspace_id.clone(),
        })
        .await
        .unwrap();

    message_from(&runtime, &channel, "zhang", "张三", ASK).await;
    let reception = wait_for("contact chat ran", || {
        seen.lock()
            .unwrap()
            .iter()
            .find(|(_, last)| last.contains(ASK))
            .map(|(tools, _)| tools.clone())
    })
    .await;
    assert!(reception.iter().any(|tool| tool == "create_work_session"));
    assert!(
        !reception
            .iter()
            .any(|tool| tool.ends_with("_workspaces") || tool == "create_workspace")
    );

    let prepared = runtime
        .prepare_delete_assistant(PrepareDeleteAssistantRequest {
            assistant_id: assistant.clone(),
        })
        .await
        .unwrap();
    // 删除期间后台仍在收尾时，等待者可能先超时；以结果为准。
    let _ = runtime
        .delete_assistant(DeleteAssistantRequest {
            assistant_id: assistant,
            confirmation_token: prepared.confirmation_token,
        })
        .await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let current = runtime.workspaces.read().unwrap()[&created.workspace_id].clone();
            if current.created_by.is_none() {
                assert_eq!(current.label, "方屿");
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("creator is cleared after the assistant is deleted");
}

/// 已登记的目录原样复用，主人移除的不恢复；同一 ID 重放返回原工作区；只统计自己新建且可用的。
#[tokio::test]
async fn registered_directories_are_reused_and_creation_is_limited() {
    let (runtime, _) = fixture();
    let (assistant, _) = setup_assistant_and_channel(&runtime, delegate()).await;
    let owned = runtime
        .register_workspace(RegisterWorkspaceRequest {
            label: "主人的项目".into(),
            primary_directory: Some("/workspace/owned".into()),
            additional_directories: vec!["/workspace/extra".into()],
        })
        .await
        .unwrap()
        .workspace;
    let register = |n: usize, label: &str, directory: Option<&str>| {
        runtime.register_assistant_workspace(
            new_id(n),
            assistant.clone(),
            label.into(),
            directory.map(Into::into),
        )
    };
    let reused = register(0, "改名", Some("/workspace/owned")).await.unwrap();
    assert_eq!(reused.workspace_id, owned.workspace_id);
    assert_eq!(workspaces(&runtime).await, vec![owned.clone()]);

    runtime
        .remove_workspace(RemoveWorkspaceRequest {
            workspace_id: owned.workspace_id.clone(),
        })
        .await
        .unwrap();
    assert!(matches!(
        register(0, "恢复", Some("/workspace/owned")).await,
        Err(RuntimeError::WorkspaceRemoved { .. })
    ));
    assert!(workspaces(&runtime).await.is_empty());

    for n in 0..50 {
        register(n, "项目", None).await.unwrap();
    }
    assert_eq!(register(0, "重放", None).await.unwrap().label, "项目");
    assert!(register(50, "超出", None).await.is_err());
    runtime
        .remove_workspace(RemoveWorkspaceRequest {
            workspace_id: new_id(7),
        })
        .await
        .unwrap();
    register(50, "腾出", None).await.unwrap();
    assert_eq!(workspaces(&runtime).await.len(), 50);
}

/// 禁止读写本机文件的助理不能登记已有目录，只能新建由 Host 管理的工作区。
#[tokio::test]
async fn an_assistant_without_file_access_cannot_register_a_directory() {
    let (runtime, seen) = fixture();
    let (assistant, _) = setup_assistant_and_channel(&runtime, delegate()).await;
    runtime
        .update_assistant(UpdateAssistantRequest {
            work_model_selection: None,
            reasoning_effort: None,
            work_reasoning_effort: None,
            work_instructions: None,
            digest_interval_minutes: None,
            assistant_id: assistant.clone(),
            name: None,
            model_selection: None,
            specialist_agents: None,
            capabilities: Some(assistant_protocol::AssistantCapabilities {
                deny_file_access: true,
                ..Default::default()
            }),
            clear_avatar: false,
            notifications_muted: None,
            default_channel: None,
        })
        .await
        .unwrap();
    tell_controller(&runtime, &assistant, USE_DIRECTORY).await;
    wait_for("directory was rejected", || {
        seen.lock()
            .unwrap()
            .iter()
            .any(|(_, last)| last.contains("may not access local files"))
            .then_some(())
    })
    .await;
    assert!(workspaces(&runtime).await.is_empty());
}
