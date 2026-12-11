//! 旧版用摘要替换正文前缀，同时保留原 Input、Run 及消息引用。
use super::*;
use crate::storage::migrations;

fn compacted_fixture() -> (tempfile::TempDir, Vec<ConversationMessage>) {
    let home = fixture();
    let db = database(home.path());
    let messages = vec![
        ConversationMessage::ContextSummary(agent_types::ContextSummaryMessage {
            id: MessageId::new("old-summary").unwrap(),
            text: "summarized prefix".into(),
            retained_user_message_id: None,
            model: None,
            usage: None,
            compacted_usage: None,
            usage_adjustment: None,
            programmatic_context: None,
        }),
        ConversationMessage::User(UserMessage {
            id: MessageId::new("retained-user").unwrap(),
            origin: Default::default(),
            transcript_visibility: Default::default(),
            parts: vec![UserPart::Text(TextPart {
                id: PartId::new("retained-part").unwrap(),
                text: "retained suffix".into(),
            })],
        }),
    ];
    db.execute_batch("UPDATE sessions SET body_generation=2,message_count=2;
        UPDATE inputs SET idempotency_key='request-before-compact';
        INSERT INTO inputs(input_id,session_id,user_message_id,state,accepted_at_ms)
        VALUES('retained-input','old-session','retained-user','committed',21);
        INSERT INTO runs(run_id,session_id,input_id,attempt,status,cancel_requested,created_at_ms,finished_at_ms)
        VALUES('retained-run','old-session','retained-input',1,'completed',0,21,25);
        INSERT INTO run_message_refs(run_id,message_id) VALUES('retained-run','retained-user');
        INSERT INTO session_history_operations(operation_id,session_id,kind,state,source_generation,result_generation,compacted_message_count,retained_message_count,created_at_ms,finished_at_ms)
        VALUES('compact-prefix','old-session','compact','completed',1,2,1,1,30,31);").unwrap();
    fs::write(
        owner_path(home.path(), &owner(), 2).unwrap(),
        conversation::encode_messages(&messages).unwrap(),
    )
    .unwrap();
    (home, messages)
}

#[test]
fn full_upgrade_preserves_compacted_run_and_input_identity() {
    let (home, messages) = compacted_fixture();
    let manifest = migrations::product_manifest();
    migrations::migrate(home.path(), "0.37.1", &manifest).unwrap();
    let generation = database(home.path())
        .query_row(
            "SELECT body_generation FROM sessions WHERE session_id='old-session'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap() as u64;
    let doc = conversation::read_document(
        &owner_path(home.path(), &owner(), generation).unwrap(),
        &owner(),
        generation,
    )
    .unwrap();
    assert_eq!(doc.conversation.messages, messages);
    let facts = doc.history.unwrap();
    assert_eq!(
        (
            facts.runs.len(),
            facts.inputs.len(),
            facts.message_origins.len()
        ),
        (2, 2, 1)
    );
    let old = facts
        .runs
        .iter()
        .find(|r| r.run_id.as_str() == "old-run")
        .unwrap();
    assert_eq!(old.status, Some(assistant_protocol::RunStatus::Failed));
    assert_eq!(old.finished_at_ms, Some(20));
    assert!(old.last_message_id.is_none());
    let input = facts
        .inputs
        .iter()
        .find(|i| Some(&i.input_id) == old.input_id.as_ref())
        .unwrap();
    assert_eq!(
        input.idempotency_key.as_ref().unwrap().as_str(),
        "request-before-compact"
    );
    assert_eq!(
        facts.message_origins[0].message_id.as_str(),
        "retained-user"
    );
    assert!(
        migrations::migrate(home.path(), "0.37.1", &manifest)
            .unwrap()
            .applied
            .is_empty()
    );
}

#[test]
fn unexplained_references_still_block_a_compacted_session_upgrade() {
    for change in [
        "UPDATE session_history_operations SET state='cancelled'",
        "UPDATE session_history_operations SET result_generation=3",
        "UPDATE runs SET finished_at_ms=32 WHERE run_id='old-run'",
        "INSERT INTO run_message_refs(run_id,message_id) VALUES('old-run','another-missing-message')",
        "INSERT INTO inputs(input_id,session_id,user_message_id,state,accepted_at_ms) VALUES('orphan','old-session','unrelated','committed',1)",
    ] {
        let (home, _) = compacted_fixture();
        let db = database(home.path());
        db.execute_batch(change).unwrap();
        let before = backup::evidence(&db).unwrap();
        drop(db);
        assert!(migrate(home.path(), "0.32.1", &product_manifest()).is_err());
        assert_eq!(backup::evidence(&database(home.path())).unwrap(), before);
    }
}
