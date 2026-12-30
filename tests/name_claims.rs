//! Name claims under OR4 (c) (seeds SD-AP3, criterion 7; ADR-1618).
//!
//! A SYSTEM, ORG or caller-TEAM row owns its name: a USER create of that kind
//! and name is `ALREADY_EXISTS`, naming the governed row's URN, and no create
//! reaches the store. A STARTER row owns nothing: a create of its name is an
//! overlay and is admitted. The store's `ResolveAgentPrompts` decides reach
//! (a TEAM row resolves only for its members), so the u2 cases are a store
//! that does not answer the TEAM row.
//!
//! THERE IS NO RENAME RPC. `EditAgentPrompt`'s mask takes `purpose`,
//! `content` and `composes` only, so the rename half of the criterion has no
//! surface to test.

mod support;

use support::db_stub::{key, row, scope_of, starter, wire, Script};
use tonic::{Code, Request};
use yadgar_agent_prompt::pb::yadgar::agentprompt::v1 as db;
use yadgar_agent_prompt::pb::yadgar::agentpromptapi::v1 as api;
use yadgar_agent_prompt::pb::yadgar::agentpromptapi::v1::agent_prompt_service_server::AgentPromptService;
use yadgar_agent_prompt::pb::yadgar::common::v1::{Level, Origin};

const U1: &str = "yadgar:user:u1";
const U2: &str = "yadgar:user:u2";

fn create(user: &str, kind: db::Kind, name: &str) -> api::CreateAgentPromptRequest {
    api::CreateAgentPromptRequest {
        idempotency: key("k1"),
        scope: scope_of(user),
        kind: kind as i32,
        name: name.into(),
        purpose: "mine".into(),
        content: "my version".into(),
        composes: Vec::new(),
    }
}

/// `user` creates PATTERN `review` against a store whose resolve answers
/// `library`. Returns the result and how many creates reached the store.
async fn try_create(
    user: &str,
    library: Vec<db::AgentPrompt>,
) -> (Result<api::CreateAgentPromptResponse, tonic::Status>, usize) {
    let (service, seen) = wire(Script {
        library,
        ..Default::default()
    })
    .await;
    let got = service
        .create_agent_prompt(Request::new(create(user, db::Kind::Pattern, "review")))
        .await
        .map(tonic::Response::into_inner);
    let creates = seen.lock().unwrap().create.len();
    (got, creates)
}

/// Criterion 7: SYSTEM, ORG and TEAM(`backend`) `review` refuse u1's create.
#[tokio::test]
async fn a_governed_or_system_name_refuses_the_create_naming_the_urn() {
    for level in [Level::System, Level::Org, Level::Team] {
        let governed = row(db::Kind::Pattern, "review", level, 1, "G", &[]);
        let urn = governed.meta.as_ref().unwrap().id.clone();
        let (got, creates) = try_create(U1, vec![governed]).await;
        let err = got.expect_err("claimed");
        assert_eq!(err.code(), Code::AlreadyExists, "{level:?}: {err:?}");
        assert!(err.message().contains(&urn), "{level:?}: {}", err.message());
        assert_eq!(creates, 0, "{level:?}: nothing reaches the -db");
    }
}

/// The refusal names the holder's level in words: `system` for a SYSTEM row,
/// the row's level for a GOVERNED one.
#[tokio::test]
async fn the_refusal_says_what_kind_of_prompt_holds_the_name() {
    for (level, held_by) in [
        (Level::System, "system"),
        (Level::Org, "org"),
        (Level::Team, "team"),
    ] {
        let governed = row(db::Kind::Pattern, "review", level, 1, "G", &[]);
        let urn = governed.meta.as_ref().unwrap().id.clone();
        let (got, _) = try_create(U1, vec![governed]).await;
        assert_eq!(
            got.expect_err("claimed").message(),
            format!(
                "PATTERN review is held by {urn}, a {held_by} prompt, and you may not create \
                 your own under its name; copy it under a new name instead"
            )
        );
    }
}

/// A row whose origin this build cannot classify is a store fault: INTERNAL,
/// whatever its level, and nothing is created. As block answers it.
#[tokio::test]
async fn an_unknown_or_unspecified_origin_is_internal() {
    for level in [Level::System, Level::User] {
        for origin in [Origin::Unspecified as i32, 99] {
            let mut odd = row(db::Kind::Pattern, "review", level, 1, "G", &[]);
            odd.origin = origin;
            let urn = odd.meta.as_ref().unwrap().id.clone();
            let (got, creates) = try_create(U1, vec![odd]).await;
            let err = got.expect_err("unclassifiable");
            assert_eq!(err.code(), Code::Internal, "{level:?}/{origin}: {err:?}");
            assert!(err.message().contains(&urn), "{}", err.message());
            assert!(err.message().contains(&format!("origin {origin}")));
            assert_eq!(creates, 0, "{level:?}/{origin}: nothing reaches the -db");
        }
    }
}

/// Criterion 7, u2 (a member of no team): SYSTEM and ORG still refuse. The
/// stub does not model team reach: it answers what the script holds. THE
/// STORE'S LADDER decides that a TEAM row never resolves for u2, so this test
/// scripts a resolve that omits it and proves only that this tier then admits
/// the create. Reach itself is `agent-prompt-db`'s suite.
#[tokio::test]
async fn a_resolve_that_omits_the_team_row_admits_the_create() {
    for level in [Level::System, Level::Org] {
        let governed = row(db::Kind::Pattern, "review", level, 1, "G", &[]);
        let (got, creates) = try_create(U2, vec![governed]).await;
        assert_eq!(got.expect_err("claimed").code(), Code::AlreadyExists);
        assert_eq!(creates, 0);
    }
    let (got, creates) = try_create(U2, vec![]).await;
    got.expect("the TEAM row does not resolve for u2");
    assert_eq!(creates, 1);
}

/// A STARTER `review` sits at LEVEL_SYSTEM and claims nothing: the create is
/// an overlay and reaches the store. A level check would refuse it.
#[tokio::test]
async fn a_starter_name_admits_the_create_as_an_overlay() {
    let (got, creates) = try_create(U1, vec![starter(db::Kind::Pattern, "review", 1, "S")]).await;
    got.expect("an overlay of a starter row is admitted");
    assert_eq!(creates, 1);
}

/// The caller's own USER row: the store's unique key decides, not this tier.
#[tokio::test]
async fn the_caller_s_own_row_is_left_to_the_store() {
    let mine = row(db::Kind::Pattern, "review", Level::User, 1, "U", &[]);
    let (got, creates) = try_create(U1, vec![mine]).await;
    got.expect("the stub's create answers its default");
    assert_eq!(creates, 1);
}

/// Two of the caller's teams hold the name. THIS TIER DOES NOT REFUSE IT: the
/// resolved set lists the name as ambiguous with no URN, and
/// `agent-prompt-db`'s create refuses `ALREADY_EXISTS` naming a TEAM URN. So
/// the create is sent on, and the store's refusal reaches the caller whole.
#[tokio::test]
async fn a_name_two_of_the_caller_s_teams_hold_is_left_to_the_store() {
    let team = "yadgar:agent-prompt:team-review";
    let refusal =
        format!("PATTERN \"review\" already exists: a governed row in reach holds it ({team})");
    let (service, seen) = wire(Script {
        ambiguous: vec![(
            db::Kind::Pattern,
            "review".into(),
            vec!["yadgar:team:frontend".into(), "yadgar:team:backend".into()],
        )],
        create: Some(Err((Code::AlreadyExists, refusal.clone()))),
        ..Default::default()
    })
    .await;
    let err = service
        .create_agent_prompt(Request::new(create(U1, db::Kind::Pattern, "review")))
        .await
        .expect_err("the store refuses");
    assert_eq!(err.code(), Code::AlreadyExists);
    assert_eq!(err.message(), refusal, "the store's text names a TEAM URN");
    assert_eq!(seen.lock().unwrap().create.len(), 1, "the create was sent");
}

/// The claim is per kind: the resolve asks for the kind being created, and a
/// SYSTEM DISCIPLINE `contract` refuses a USER DISCIPLINE `contract`.
#[tokio::test]
async fn the_claim_checks_the_kind_being_created() {
    let contract = row(db::Kind::Discipline, "contract", Level::System, 1, "C", &[]);
    let (service, seen) = wire(Script {
        library: vec![contract],
        ..Default::default()
    })
    .await;
    let err = service
        .create_agent_prompt(Request::new(create(U1, db::Kind::Discipline, "contract")))
        .await
        .expect_err("claimed");
    assert_eq!(err.code(), Code::AlreadyExists);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.resolve[0].kind, db::Kind::Discipline as i32);
    assert_eq!(seen.resolve[0].names, vec!["contract".to_string()]);
    assert_eq!(seen.resolve[0].scope, scope_of(U1));
    assert_eq!(seen.create.len(), 0);
}
