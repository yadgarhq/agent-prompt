//! `SEEDED_READ_ONLY`: a live edit or removal of a seeded row is refused by
//! this tier before any write reaches the store (seeds SD-AP3, criteria 3-5;
//! ADR-1618, ADR-1625).
//!
//! THE ROW IS CLASSIFIED BY `origin`, NEVER BY `level`. A STARTER row and a
//! SYSTEM row both sit at `LEVEL_SYSTEM`; only the origin tells them apart,
//! and each gets its own advice.

mod support;

use prost_types::FieldMask;
use support::db_stub::{key, row, scope, starter, wire, Script};
use tonic::{Code, Request, Status};
use yadgar_agent_prompt::pb::yadgar::agentprompt::v1 as db;
use yadgar_agent_prompt::pb::yadgar::agentpromptapi::v1 as api;
use yadgar_agent_prompt::pb::yadgar::agentpromptapi::v1::agent_prompt_service_server::AgentPromptService;
use yadgar_agent_prompt::pb::yadgar::common::v1::{Level, Origin};

const GOVERNED: &str = "is governed content; change it by a pull request to the \
                        organisation's Argo CD repository";
const SYSTEM: &str = "is system content; copy it under a new name to change it";
const STARTER: &str = "is starter content; create your own item named review to overlay \
                       it, or copy it under a new name";

fn edit(id: &str) -> api::EditAgentPromptRequest {
    api::EditAgentPromptRequest {
        idempotency: key("k1"),
        scope: scope(),
        id: id.into(),
        expect_version: 1,
        mask: Some(FieldMask {
            paths: vec!["content".into()],
        }),
        purpose: String::new(),
        content: "mine now".into(),
        composes: Vec::new(),
    }
}

fn remove(id: &str) -> api::RemoveAgentPromptRequest {
    api::RemoveAgentPromptRequest {
        idempotency: key("k1"),
        scope: scope(),
        id: id.into(),
        expect_version: 1,
    }
}

fn holding(prompt: db::AgentPrompt) -> Script {
    Script {
        get: Some(Ok(db::GetAgentPromptResponse {
            prompt: Some(prompt),
        })),
        ..Default::default()
    }
}

fn id_of(prompt: &db::AgentPrompt) -> String {
    prompt.meta.as_ref().unwrap().id.clone()
}

/// The refusal is FAILED_PRECONDITION, starts with the token and the row's
/// URN, and ends with the advice for its origin.
fn assert_refused(err: &Status, id: &str, advice: &str) {
    assert_eq!(err.code(), Code::FailedPrecondition, "{err:?}");
    assert!(id.starts_with("yadgar:agent-prompt:"));
    assert_eq!(err.message(), format!("SEEDED_READ_ONLY: {id} {advice}"));
}

async fn edit_refused(prompt: db::AgentPrompt, advice: &str) {
    let id = id_of(&prompt);
    let (service, seen) = wire(holding(prompt)).await;
    let err = service
        .edit_agent_prompt(Request::new(edit(&id)))
        .await
        .expect_err("refused");
    assert_refused(&err, &id, advice);
    assert_eq!(
        seen.lock().unwrap().writes(),
        0,
        "no update reaches the -db"
    );
}

async fn remove_refused(prompt: db::AgentPrompt, advice: &str) {
    let id = id_of(&prompt);
    let (service, seen) = wire(holding(prompt)).await;
    let err = service
        .remove_agent_prompt(Request::new(remove(&id)))
        .await
        .expect_err("refused");
    assert_refused(&err, &id, advice);
    assert_eq!(
        seen.lock().unwrap().writes(),
        0,
        "no delete reaches the -db"
    );
}

/// Criterion 3: a live GOVERNED prompt (TEAM `backend`, readable by `u1`).
#[tokio::test]
async fn editing_a_governed_prompt_is_seeded_read_only() {
    let team = row(db::Kind::Pattern, "review", Level::Team, 1, "T", &[]);
    assert_eq!(team.origin, Origin::Governed as i32);
    edit_refused(team, GOVERNED).await;
    let org = row(db::Kind::Pattern, "review", Level::Org, 1, "O", &[]);
    edit_refused(org.clone(), GOVERNED).await;
    remove_refused(org, GOVERNED).await;
}

/// Criterion 4: removing a SYSTEM prompt.
#[tokio::test]
async fn removing_a_system_prompt_is_seeded_read_only() {
    let system = row(db::Kind::Pattern, "review", Level::System, 1, "S", &[]);
    assert_eq!(system.origin, Origin::System as i32);
    remove_refused(system.clone(), SYSTEM).await;
    edit_refused(system, SYSTEM).await;
}

/// Criterion 5: editing a STARTER pattern `review`. It sits at LEVEL_SYSTEM,
/// as a SYSTEM row does, and still gets the starter advice.
#[tokio::test]
async fn editing_a_starter_prompt_is_seeded_read_only_with_the_overlay_advice() {
    let starter = starter(db::Kind::Pattern, "review", 1, "S");
    assert_eq!(starter.level, Level::System as i32);
    edit_refused(starter.clone(), STARTER).await;
    remove_refused(starter, STARTER).await;
}

/// The caller's own USER row still reaches the store.
#[tokio::test]
async fn a_user_row_is_edited_and_removed() {
    let mine = row(db::Kind::Pattern, "review", Level::User, 1, "U", &[]);
    let id = id_of(&mine);
    let (service, seen) = wire(holding(mine.clone())).await;
    service
        .edit_agent_prompt(Request::new(edit(&id)))
        .await
        .expect("a USER row is editable");
    let (service2, seen2) = wire(holding(mine)).await;
    service2
        .remove_agent_prompt(Request::new(remove(&id)))
        .await
        .expect("a USER row is removable");
    assert_eq!(seen.lock().unwrap().update.len(), 1);
    assert_eq!(seen2.lock().unwrap().delete.len(), 1);
}

/// An origin this build cannot classify is a store fault, never a pass: the
/// `-db` stores one on every row and never answers ORIGIN_UNSPECIFIED. Both
/// an unset and an unknown origin are INTERNAL, and nothing is written.
#[tokio::test]
async fn an_unset_or_unknown_origin_is_internal_and_writes_nothing() {
    for origin in [Origin::Unspecified as i32, 99] {
        let mut odd = row(db::Kind::Pattern, "review", Level::User, 1, "U", &[]);
        odd.origin = origin;
        let id = id_of(&odd);
        let (service, seen) = wire(holding(odd.clone())).await;
        let err = service
            .edit_agent_prompt(Request::new(edit(&id)))
            .await
            .expect_err("refused");
        assert_eq!(err.code(), Code::Internal, "{origin}: {err:?}");
        assert!(err.message().contains(&id), "{}", err.message());
        assert!(err.message().contains(&format!("origin {origin}")));
        assert!(err.message().contains("edit"), "{}", err.message());
        assert_eq!(seen.lock().unwrap().writes(), 0);

        let (service, seen) = wire(holding(odd)).await;
        let err = service
            .remove_agent_prompt(Request::new(remove(&id)))
            .await
            .expect_err("refused");
        assert_eq!(err.code(), Code::Internal, "{origin}: {err:?}");
        assert!(err.message().contains("remove"), "{}", err.message());
        assert_eq!(seen.lock().unwrap().writes(), 0);
    }
}
