use super::*;
use agent_tools::{Tool, ToolContext};
use agent_types::ToolCallId;

#[path = "reference_tests.rs"]
mod reference_tests;

fn catalog_with(mut skill: SkillCandidate) -> SkillCatalog {
    skill.definition_digest = format!("sha256-v1:{}", "1".repeat(64));
    SkillCatalog::from_discovery(SkillDiscovery {
        status: SkillDiscoveryStatus::Available,
        candidates: vec![skill.clone()],
        winners: vec![skill],
        diagnostics: Vec::new(),
    })
    .expect("catalog")
}

fn candidate(name: &str, source: SkillSource, path: &str) -> SkillCandidate {
    SkillCandidate {
        name: SkillName::parse(name).expect("valid name"),
        description: format!("{name} description"),
        source,
        plugin_name: None,
        plugin_sha256: None,
        workspace_root_order: matches!(
            source,
            SkillSource::WorkspaceEzAssistant | SkillSource::WorkspaceAgents
        )
        .then_some(0),
        source_path: path.to_owned(),
        definition_digest: format!("digest-{path}"),
        body: "instructions".to_owned(),
        metadata: SkillMetadata::default(),
        model_invocable: true,
        user_invocable: true,
    }
}

#[test]
fn name_validation_matches_stable_agent_skills_subset() {
    for valid in ["a", "review-pr", "skill2"] {
        assert_eq!(SkillName::parse(valid).expect("valid").as_str(), valid);
    }
    for invalid in ["", "Review", "-review", "review-", "review--pr", "审查"] {
        assert!(SkillName::parse(invalid).is_err(), "{invalid}");
    }
}

#[test]
fn builtin_skill_has_lowest_priority_and_a_non_filesystem_activation_source() {
    let builtin = candidate(
        "skill-creator",
        SkillSource::Builtin,
        "builtin:skill-creator",
    );
    let scan = |candidates| SkillScanResult {
        candidates,
        diagnostics: vec![],
        complete: true,
    };
    for source in [
        SkillSource::UserAgents,
        SkillSource::UserEzAssistant,
        SkillSource::WorkspaceEzAssistant,
    ] {
        let custom = candidate("skill-creator", source, "/fixture/custom");
        let discovery = compile_skill_discovery(scan(vec![builtin.clone(), custom]), &[]);
        assert_eq!(discovery.winners[0].source, source);
    }
    let disabled = compile_skill_discovery(
        scan(vec![builtin.clone()]),
        &[SkillNameState {
            name: builtin.name.clone(),
            enabled: false,
            updated_at_ms: 1,
        }],
    );
    assert!(disabled.winners.is_empty());
    let catalog = catalog_with(builtin);
    let definition = &catalog.definitions[0];
    let activation = super::activation::render_user_activation(&catalog.revision, definition);
    assert!(activation.contains("builtin_skill: skill-creator"));
    assert!(activation.contains("no filesystem resource directory"));
    assert!(!activation.contains("shared_skill_root"));
    assert!(
        super::activation::render_model_activation(&catalog.revision, definition)
            .contains("builtin_skill: skill-creator")
    );
    let frozen = activation.clone();
    let restored: SkillCatalog =
        serde_json::from_str(&serde_json::to_string(&catalog).unwrap()).unwrap();
    restored.validate_structure().unwrap();
    assert_eq!(
        super::activation::render_user_activation(&restored.revision, &restored.definitions[0]),
        frozen
    );
    let mut invalid = restored;
    invalid.definitions[0].source_path = "/pretend/builtin".into();
    assert!(invalid.validate_structure().is_err());
}

#[test]
fn source_priority_and_disabled_name_are_deterministic_without_fallback() {
    let scan = SkillScanResult {
        candidates: vec![
            candidate("review", SkillSource::UserAgents, "/u/.agents/review"),
            candidate(
                "review",
                SkillSource::WorkspaceEzAssistant,
                "/w/.ez-assistant/review",
            ),
            candidate("write", SkillSource::UserEzAssistant, "/u/.ez/write"),
        ],
        diagnostics: Vec::new(),
        complete: true,
    };
    let enabled = compile_skill_discovery(scan.clone(), &[]);
    assert_eq!(enabled.winners.len(), 2);
    assert_eq!(enabled.winners[0].source, SkillSource::WorkspaceEzAssistant);

    let disabled = compile_skill_discovery(
        scan,
        &[SkillNameState {
            name: SkillName::parse("review").expect("name"),
            enabled: false,
            updated_at_ms: 1,
        }],
    );
    assert_eq!(
        disabled
            .winners
            .iter()
            .map(|winner| winner.name.as_str())
            .collect::<Vec<_>>(),
        vec!["write"]
    );
    assert!(
        disabled
            .diagnostics
            .iter()
            .any(|diagnostic| { diagnostic.code == SkillDiagnosticCode::DisabledByName })
    );
}

#[test]
fn enabled_plugin_shadows_independent_skill_without_inheriting_its_name_switch() {
    let mut plugin = candidate("review", SkillSource::Plugin, "/plugin/review");
    plugin.plugin_name = Some("review-tools".to_owned());
    plugin.plugin_sha256 = Some("a".repeat(64));
    let disabled = [SkillNameState {
        name: SkillName::parse("review").expect("name"),
        enabled: false,
        updated_at_ms: 1,
    }];
    let plugin_only = compile_skill_discovery(
        SkillScanResult {
            candidates: vec![plugin.clone()],
            diagnostics: Vec::new(),
            complete: true,
        },
        &disabled,
    );
    assert_eq!(plugin_only.winners.len(), 1);
    assert_eq!(
        plugin_only.winners[0].plugin_name.as_deref(),
        Some("review-tools")
    );

    let with_independent = compile_skill_discovery(
        SkillScanResult {
            candidates: vec![
                plugin,
                candidate("review", SkillSource::UserAgents, "/user/review"),
            ],
            diagnostics: Vec::new(),
            complete: true,
        },
        &disabled,
    );
    assert_eq!(with_independent.winners.len(), 1);
    assert_eq!(with_independent.winners[0].source, SkillSource::Plugin);
    assert_eq!(
        with_independent.winners[0].plugin_name.as_deref(),
        Some("review-tools")
    );
    assert!(
        with_independent
            .diagnostics
            .iter()
            .any(
                |diagnostic| diagnostic.code == SkillDiagnosticCode::Shadowed
                    && diagnostic.source == Some(SkillSource::UserAgents)
            )
    );
}

#[test]
fn two_enabled_plugins_with_the_same_skill_name_have_no_winner() {
    let mut first = candidate("review", SkillSource::Plugin, "/plugin/first/review");
    first.plugin_name = Some("first".to_owned());
    first.plugin_sha256 = Some("a".repeat(64));
    let mut second = candidate("review", SkillSource::Plugin, "/plugin/second/review");
    second.plugin_name = Some("second".to_owned());
    second.plugin_sha256 = Some("b".repeat(64));
    let discovery = compile_skill_discovery(
        SkillScanResult {
            candidates: vec![
                candidate("review", SkillSource::HostSupplement, "/shared/review"),
                first,
                second,
            ],
            diagnostics: Vec::new(),
            complete: true,
        },
        &[],
    );
    assert!(discovery.winners.is_empty());
    assert!(
        discovery
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == SkillDiagnosticCode::PluginConflict)
    );
}

#[test]
fn same_source_conflict_has_no_winner_and_input_order_does_not_matter() {
    let first = SkillScanResult {
        candidates: vec![
            candidate("review", SkillSource::WorkspaceAgents, "/w/a"),
            candidate("review", SkillSource::WorkspaceAgents, "/w/b"),
        ],
        diagnostics: Vec::new(),
        complete: true,
    };
    let mut reversed = first.clone();
    reversed.candidates.reverse();
    let first = compile_skill_discovery(first, &[]);
    let reversed = compile_skill_discovery(reversed, &[]);
    assert_eq!(first, reversed);
    assert!(first.winners.is_empty());
    assert_eq!(
        first.diagnostics[0].code,
        SkillDiagnosticCode::SameSourceConflict
    );
}

#[test]
fn incomplete_scan_never_exposes_partial_winners() {
    let discovery = compile_skill_discovery(
        SkillScanResult {
            candidates: vec![candidate(
                "review",
                SkillSource::WorkspaceAgents,
                "/w/review",
            )],
            diagnostics: Vec::new(),
            complete: false,
        },
        &[],
    );
    assert_eq!(discovery.status, SkillDiscoveryStatus::Unavailable);
    assert!(discovery.winners.is_empty());
}

#[test]
fn frozen_catalog_revision_ignores_shared_source_paths_and_prompt_is_safe_and_deterministic() {
    let discovery = compile_skill_discovery(
        SkillScanResult {
            candidates: vec![SkillCandidate {
                description: "Review <carefully> & report".to_owned(),
                definition_digest: format!("sha256-v1:{}", "1".repeat(64)),
                ..candidate(
                    "review",
                    SkillSource::WorkspaceEzAssistant,
                    "/workspace/skill",
                )
            }],
            diagnostics: Vec::new(),
            complete: true,
        },
        &[],
    );
    let catalog = SkillCatalog::from_discovery(discovery).expect("catalog");
    catalog.validate_structure().expect("valid catalog");
    assert_eq!(catalog.definitions[0].source_path, "/workspace/skill");
    let relocated = SkillCatalog::from_discovery(compile_skill_discovery(
        SkillScanResult {
            candidates: vec![SkillCandidate {
                description: "Review <carefully> & report".to_owned(),
                definition_digest: format!("sha256-v1:{}", "1".repeat(64)),
                ..candidate(
                    "review",
                    SkillSource::WorkspaceEzAssistant,
                    "/relocated/workspace/skill",
                )
            }],
            diagnostics: Vec::new(),
            complete: true,
        },
        &[],
    ))
    .expect("relocated catalog");
    assert_eq!(catalog.revision, relocated.revision);
    let prompt = catalog.render_system_prompt_part();
    assert!(prompt.contains("description=\"Review &lt;carefully&gt; &amp; report\""));
    assert!(!prompt.contains("/workspace/"));
}

#[test]
fn legacy_and_empty_catalogs_have_a_stable_empty_revision() {
    let legacy = SkillCatalog::legacy_unavailable();
    let empty = SkillCatalog::from_discovery(SkillDiscovery {
        status: SkillDiscoveryStatus::Available,
        candidates: Vec::new(),
        winners: Vec::new(),
        diagnostics: Vec::new(),
    })
    .expect("empty catalog");
    assert_eq!(legacy.revision, empty.revision);
    assert_eq!(empty.status, SkillCatalogStatus::Empty);
    assert_eq!(legacy.status, SkillCatalogStatus::LegacyUnavailable);
    assert!(
        serde_json::from_str::<SkillCatalog>(&serde_json::to_string(&legacy).expect("serialize"))
            .expect("deserialize")
            .validate_structure()
            .is_ok()
    );
}

#[tokio::test]
async fn load_skill_reports_staged_already_active_and_stable_failures() {
    let catalog = catalog_with(candidate(
        "review",
        SkillSource::WorkspaceEzAssistant,
        "/workspace/review",
    ));
    let latch = std::sync::Arc::new(SkillActivationLatch::new(Vec::new()));
    let tool = LoadSkillTool::new(catalog, latch.clone());
    let invoke = |name: &str, call_id: &str| {
        let input = tool
            .resolve(LoadSkillInput {
                name: name.to_owned(),
            })
            .expect("resolve")
            .into_input();
        let context =
            ToolContext::default().with_call_id(ToolCallId::new(call_id).expect("call id"));
        (input, context)
    };
    let (input, context) = invoke("review", "call-1");
    assert_eq!(
        tool.execute(input, context).await.expect("execute").status,
        LoadSkillStatus::Staged
    );
    let (input, context) = invoke("review", "call-2");
    assert_eq!(
        tool.execute(input, context).await.expect("execute").status,
        LoadSkillStatus::AlreadyActive
    );
    latch
        .commit(&[ToolCallId::new("call-1").expect("call id")])
        .expect("commit staged activation");
    let (input, context) = invoke("review", "call-3");
    assert_eq!(
        tool.execute(input, context).await.expect("execute").status,
        LoadSkillStatus::AlreadyActive
    );
    let (input, context) = invoke("missing", "call-4");
    assert_eq!(
        tool.execute(input, context).await.expect("execute").status,
        LoadSkillStatus::NotFound
    );

    let mut not_invocable = candidate(
        "private",
        SkillSource::WorkspaceEzAssistant,
        "/workspace/private",
    );
    not_invocable.model_invocable = false;
    let private = LoadSkillTool::new(
        catalog_with(not_invocable),
        std::sync::Arc::new(SkillActivationLatch::new(Vec::new())),
    );
    let resolved = private
        .resolve(LoadSkillInput {
            name: "private".to_owned(),
        })
        .expect("resolve");
    assert_eq!(
        private
            .execute(
                resolved.into_input(),
                ToolContext::default().with_call_id(ToolCallId::new("call-5").expect("call id")),
            )
            .await
            .expect("execute")
            .status,
        LoadSkillStatus::NotModelInvocable
    );

    let unavailable = LoadSkillTool::new(
        SkillCatalog::legacy_unavailable(),
        std::sync::Arc::new(SkillActivationLatch::new(Vec::new())),
    );
    let resolved = unavailable
        .resolve(LoadSkillInput {
            name: "review".to_owned(),
        })
        .expect("resolve");
    assert_eq!(
        unavailable
            .execute(
                resolved.into_input(),
                ToolContext::default().with_call_id(ToolCallId::new("call-6").expect("call id")),
            )
            .await
            .expect("execute")
            .status,
        LoadSkillStatus::CatalogUnavailable
    );
}

#[test]
fn load_skill_definition_is_stable_and_uses_a_plain_string_name() {
    let tool = LoadSkillTool::new(
        SkillCatalog::legacy_unavailable(),
        std::sync::Arc::new(SkillActivationLatch::new(Vec::new())),
    );
    let mut registry = agent_tools::ToolRegistry::new();
    registry.register(tool).expect("register");
    let snapshot = registry.snapshot();
    let definition = &snapshot.definitions()[0];
    assert_eq!(definition.name.as_str(), "load_skill");
    assert_eq!(
        definition.input_schema["properties"]["name"]["type"],
        "string"
    );
    assert!(
        definition.input_schema["properties"]["name"]
            .get("enum")
            .is_none()
    );
}

#[test]
fn parent_and_child_activation_latches_do_not_share_active_state() {
    let mut catalog = catalog_with(candidate(
        "review",
        SkillSource::WorkspaceEzAssistant,
        "/workspace/review",
    ));
    let definition = catalog.definitions.remove(0);
    let parent = SkillActivationLatch::new(Vec::new());
    let child = SkillActivationLatch::new(Vec::new());
    assert!(
        parent
            .stage(
                ToolCallId::new("parent-call").expect("call id"),
                definition.clone(),
                catalog.revision.clone(),
            )
            .expect("stage parent")
    );
    assert!(
        child
            .stage(
                ToolCallId::new("child-call").expect("call id"),
                definition,
                catalog.revision.clone()
            )
            .expect("stage child")
    );
}

#[test]
fn skill_name_switch_is_shared_by_plugin_and_independent_consumers() {
    let states = [SkillNameState {
        name: SkillName::parse("review").unwrap(),
        enabled: false,
        updated_at_ms: 1,
    }];
    assert!(!SkillNameState::enabled_for("review", None, &states));
    assert!(SkillNameState::enabled_for("other", None, &states));
    assert!(SkillNameState::enabled_for(
        "review",
        Some("review-tools"),
        &states
    ));
}

#[test]
fn assistant_allowlists_narrow_the_run_catalog_by_standalone_name_and_whole_plugin() {
    let mut standalone = candidate("review", SkillSource::UserEzAssistant, "/skills/review");
    standalone.definition_digest = format!("sha256-v1:{}", "1".repeat(64));
    let mut packaged = candidate("quote", SkillSource::Plugin, "/plugins/sales/quote");
    packaged.plugin_name = Some("sales".to_owned());
    packaged.plugin_sha256 = Some("a".repeat(64));
    packaged.definition_digest = format!("sha256-v1:{}", "2".repeat(64));
    let catalog = SkillCatalog::from_discovery(SkillDiscovery {
        status: SkillDiscoveryStatus::Available,
        candidates: vec![standalone.clone(), packaged.clone()],
        winners: vec![standalone, packaged],
        diagnostics: Vec::new(),
    })
    .expect("catalog");
    let names = |capabilities: &assistant_protocol::AssistantCapabilities| {
        let mut narrowed = catalog.clone();
        narrowed.retain_definitions(|definition| {
            capabilities.permits_skill(definition.name.as_str(), definition.plugin_name.as_deref())
        });
        (
            narrowed
                .definitions
                .iter()
                .map(|definition| definition.name.as_str().to_owned())
                .collect::<Vec<_>>(),
            narrowed.status,
        )
    };
    let mut capabilities = assistant_protocol::AssistantCapabilities::default();
    assert_eq!(names(&capabilities), (vec![], SkillCatalogStatus::Empty));
    // 插件 Skill 不能按名称单独放行，只能放行整个插件。
    capabilities.skill_allowlist = vec!["review".into(), "quote".into()];
    assert_eq!(names(&capabilities).0, vec!["review"]);
    capabilities.plugin_allowlist = vec!["sales".into()];
    assert_eq!(names(&capabilities).0, vec!["quote", "review"]);
    // 同名的独立 MCP 与插件 MCP 不能交换资格。
    assert!(capabilities.permits_mcp("crm", Some("sales")));
    assert!(!capabilities.permits_mcp("crm", None));
    capabilities.mcp_allowlist = vec!["crm".into()];
    assert!(capabilities.permits_mcp("crm", None));
    assert!(!capabilities.permits_mcp("crm", Some("other")));
}
