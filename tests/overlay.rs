//! Overlays, the SYSTEM contract, listing fields and ambiguity (seeds SD-AP3,
//! criteria 6, 8, 11 and 12; ADR-1618, ADR-1682, ADR-1676, ADR-1887).
//!
//! The store resolves; this tier renders what it is given. So each case
//! scripts the store's answer for one caller and checks what `agent-prompt`
//! makes of it.

mod support;

use support::db_stub::{client, key, row, scope_of, starter, Script};
use tonic::{Code, Request};
use yadgar_agent_prompt::pb::yadgar::agentprompt::v1 as db;
use yadgar_agent_prompt::pb::yadgar::agentpromptapi::v1 as api;
use yadgar_agent_prompt::pb::yadgar::common::v1::{Level, Origin};

const U1: &str = "yadgar:user:u1";
const U2: &str = "yadgar:user:u2";

fn compose(user: &str) -> api::ComposePreludeRequest {
    api::ComposePreludeRequest {
        scope: scope_of(user),
        pattern: "review".into(),
        task_topic: String::new(),
    }
}

/// Criterion 6: with a STARTER `review`, u1 creates a USER `review` (an
/// overlay, admitted); u1's prelude then answers u1's row at level `user`,
/// and u2's answers the STARTER row.
#[tokio::test]
async fn a_user_overlay_of_a_starter_row_resolves_for_its_owner_only() {
    let (mut c, seen) = client(Script {
        library: vec![starter(db::Kind::Pattern, "review", 1, "STARTER BODY")],
        ..Default::default()
    })
    .await;
    c.create_agent_prompt(Request::new(api::CreateAgentPromptRequest {
        idempotency: key("k1"),
        scope: scope_of(U1),
        kind: db::Kind::Pattern as i32,
        name: "review".into(),
        purpose: "mine".into(),
        content: "MY BODY".into(),
        composes: Vec::new(),
    }))
    .await
    .expect("the overlay is created");
    assert_eq!(seen.lock().unwrap().create.len(), 1);

    // The store now resolves u1's own row for u1 (ADR-1887).
    let mine = row(db::Kind::Pattern, "review", Level::User, 1, "MY BODY", &[]);
    let (mut c1, _) = client(Script {
        library: vec![mine],
        ..Default::default()
    })
    .await;
    let r = c1
        .compose_prelude(Request::new(compose(U1)))
        .await
        .expect("u1's prelude")
        .into_inner();
    assert_eq!(r.parts.last().unwrap().level, Level::User as i32);
    assert!(r.text.contains("## Agent-prompt [review user v1]\nMY BODY"));

    // And the STARTER row for u2.
    let (mut c2, _) = client(Script {
        library: vec![starter(db::Kind::Pattern, "review", 1, "STARTER BODY")],
        ..Default::default()
    })
    .await;
    let r = c2
        .compose_prelude(Request::new(compose(U2)))
        .await
        .expect("u2's prelude")
        .into_inner();
    assert!(r.text.contains("STARTER BODY"));
    assert!(!r.text.contains("MY BODY"));
}

/// Criterion 8: a seeded SYSTEM DISCIPLINE `contract` opens every prelude
/// (ADR-1682).
#[tokio::test]
async fn a_seeded_system_contract_opens_the_prelude() {
    let contract = row(
        db::Kind::Discipline,
        "contract",
        Level::System,
        1,
        "THE CONTRACT",
        &[],
    );
    assert_eq!(contract.origin, Origin::System as i32);
    let (mut c, _) = client(Script {
        library: vec![
            contract,
            row(db::Kind::Pattern, "review", Level::User, 1, "P", &[]),
        ],
        ..Default::default()
    })
    .await;
    let r = c
        .compose_prelude(Request::new(compose(U1)))
        .await
        .expect("composed")
        .into_inner();
    assert!(r.text.starts_with("THE CONTRACT"), "{}", r.text);
    assert!(!r.text.contains("No contract is defined at any level."));
}

/// Criterion 11: a listing row carries `level`, `origin` and `shadowed`
/// whole, and `ReadAgentPrompt` by id carries `shadowed_by`.
#[tokio::test]
async fn a_listing_carries_level_origin_and_shadowed_and_a_read_shadowed_by() {
    let summaries = vec![
        db::AgentPromptSummary {
            name: "review".into(),
            level: Level::User as i32,
            origin: Origin::User as i32,
            shadowed: true,
            ..Default::default()
        },
        db::AgentPromptSummary {
            name: "review".into(),
            level: Level::Team as i32,
            origin: Origin::Governed as i32,
            ..Default::default()
        },
        db::AgentPromptSummary {
            name: "style".into(),
            level: Level::System as i32,
            origin: Origin::Starter as i32,
            ..Default::default()
        },
    ];
    let mut shadowed = row(db::Kind::Pattern, "review", Level::User, 2, "U", &[]);
    shadowed.shadowed_by = Level::Team as i32;
    let (mut c, _) = client(Script {
        list: Some(Ok(db::ListAgentPromptsResponse {
            prompts: summaries.clone(),
            next_page_token: String::new(),
        })),
        get: Some(Ok(db::GetAgentPromptResponse {
            prompt: Some(shadowed.clone()),
        })),
        ..Default::default()
    })
    .await;
    let found = c
        .find_agent_prompts(Request::new(api::FindAgentPromptsRequest {
            scope: scope_of(U1),
            ..Default::default()
        }))
        .await
        .expect("listed")
        .into_inner();
    assert_eq!(found.prompts, summaries);

    let read = c
        .read_agent_prompt(Request::new(api::ReadAgentPromptRequest {
            scope: scope_of(U1),
            key: Some(api::read_agent_prompt_request::Key::Id(
                shadowed.meta.as_ref().unwrap().id.clone(),
            )),
            version: 0,
        }))
        .await
        .expect("read")
        .into_inner();
    assert_eq!(read.prompt.unwrap().shadowed_by, Level::Team as i32);
}

/// Criterion 12: the store answers `ambiguous_teams`; `ReadAgentPrompt` by
/// name and `ComposePrelude` render `AMBIGUOUS_LEVEL:` naming both teams.
#[tokio::test]
async fn two_teams_holding_the_name_render_ambiguous_level() {
    let teams = vec!["yadgar:team:frontend".into(), "yadgar:team:backend".into()];
    let script = Script {
        ambiguous: vec![(db::Kind::Pattern, "review".into(), teams)],
        ..Default::default()
    };
    let want = "AMBIGUOUS_LEVEL: review is defined by teams yadgar:team:backend, \
                yadgar:team:frontend";
    let (mut c, _) = client(script).await;
    let err = c
        .read_agent_prompt(Request::new(api::ReadAgentPromptRequest {
            scope: scope_of(U1),
            key: Some(api::read_agent_prompt_request::Key::ByName(api::ByName {
                kind: db::Kind::Pattern as i32,
                name: "review".into(),
            })),
            version: 0,
        }))
        .await
        .expect_err("ambiguous");
    assert_eq!(err.code(), Code::FailedPrecondition);
    assert_eq!(err.message(), want);
    let err = c
        .compose_prelude(Request::new(compose(U1)))
        .await
        .expect_err("ambiguous");
    assert_eq!(err.code(), Code::FailedPrecondition);
    assert_eq!(err.message(), want);
}
