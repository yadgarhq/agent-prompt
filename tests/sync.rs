//! `SyncAgentPrompts`: the caller check and the relay (seeds SD-AP3,
//! criteria 1 and 2; ADR-1888).
//!
//! The admitted call and the refused leaf go over REAL mTLS (`support::tls`),
//! because the handler reads the caller's name off the verified client leaf.
//! The scope shapes go through `sync_as`, the seam the handler calls, so each
//! refusal is checked with a store that records every call.

mod support;

use support::db_stub::{scope_of, wire, Script, U0};
use support::tls::tls_client;
use tonic::{Code, Request};
use yadgar_agent_prompt::caller::{SYNC_CALLER, SYSTEM_USER_ID};
use yadgar_agent_prompt::pb::yadgar::agentprompt::v1 as db;
use yadgar_agent_prompt::pb::yadgar::agentpromptapi::v1 as api;
use yadgar_agent_prompt::pb::yadgar::common::v1::{Level, Origin};
use yadgar_dial::Deadline;

/// A GOVERNED sync of two prompts, every field set, as the seeder sends it.
fn governed(user: &str) -> api::SyncAgentPromptsRequest {
    api::SyncAgentPromptsRequest {
        scope: scope_of(user),
        origin: Origin::Governed as i32,
        prompts: vec![
            api::DeclaredAgentPrompt {
                seed_key: "governed/org/pattern/review".into(),
                level: Level::Org as i32,
                team_id: String::new(),
                kind: db::Kind::Pattern as i32,
                name: "review".into(),
                purpose: "review a PR".into(),
                content: "Review it.".into(),
                composes: vec!["d1".into(), "d2".into()],
            },
            api::DeclaredAgentPrompt {
                seed_key: "governed/team/backend/discipline/d1".into(),
                level: Level::Team as i32,
                team_id: "yadgar:team:backend".into(),
                kind: db::Kind::Discipline as i32,
                name: "d1".into(),
                purpose: "the d1 rule".into(),
                content: "D1.".into(),
                composes: vec![],
            },
        ],
        allow_mass_removal: true,
        corpus_digest: "sha256:abc".into(),
    }
}

fn answered() -> db::SyncAgentPromptsResponse {
    db::SyncAgentPromptsResponse {
        inserted: 1,
        updated: 2,
        restored: 3,
        removed: 4,
        unchanged: 5,
        declared: 2,
    }
}

#[test]
fn the_constants_are_the_literals_the_rulings_name() {
    assert_eq!(SYNC_CALLER, "seeder-caller");
    assert_eq!(
        SYSTEM_USER_ID,
        "yadgar:user:01938a6e-2c00-7000-8000-000000000001"
    );
    assert_eq!(SYSTEM_USER_ID, U0);
}

/// Criterion 1: `seeder-caller` with scope user U0 is relayed field for field,
/// and the store's answer is returned whole.
#[tokio::test]
async fn the_seeder_is_relayed_field_for_field_and_the_answer_returned() {
    let (mut client, seen, _pem) = tls_client(
        Script {
            sync: Some(Ok(answered())),
            ..Default::default()
        },
        "seeder-caller",
    )
    .await;
    let sent = governed(U0);
    let got = client
        .sync_agent_prompts(Request::new(sent.clone()))
        .await
        .expect("the seeder is admitted")
        .into_inner();
    assert_eq!(
        (
            got.inserted,
            got.updated,
            got.restored,
            got.removed,
            got.unchanged,
            got.declared
        ),
        (1, 2, 3, 4, 5, 2)
    );

    let seen = seen.lock().unwrap();
    assert_eq!(seen.order, vec!["SyncAgentPrompts"]);
    let relayed = &seen.sync[0];
    assert_eq!(relayed.scope, sent.scope);
    assert_eq!(relayed.origin, sent.origin);
    assert_eq!(relayed.allow_mass_removal, sent.allow_mass_removal);
    assert_eq!(relayed.corpus_digest, sent.corpus_digest);
    assert_eq!(relayed.prompts.len(), 2);
    for (r, s) in relayed.prompts.iter().zip(&sent.prompts) {
        assert_eq!(r.seed_key, s.seed_key);
        assert_eq!(r.level, s.level);
        assert_eq!(r.team_id, s.team_id);
        assert_eq!(r.kind, s.kind);
        assert_eq!(r.name, s.name);
        assert_eq!(r.purpose, s.purpose);
        assert_eq!(r.content, s.content);
        assert_eq!(r.composes, s.composes);
    }
}

/// Criterion 2, the certificate: `gateway-caller` with the seeder's scope is
/// `PERMISSION_DENIED` over a real handshake, and the store sees no call.
#[tokio::test]
async fn the_gateway_s_leaf_with_the_seeder_s_scope_is_refused() {
    let (mut client, seen, _pem) = tls_client(Script::default(), "gateway-caller").await;
    let err = client
        .sync_agent_prompts(Request::new(governed(U0)))
        .await
        .expect_err("refused");
    assert_eq!(err.code(), Code::PermissionDenied, "{err:?}");
    assert!(
        err.message().contains("gateway-caller"),
        "{}",
        err.message()
    );
    assert_eq!(seen.lock().unwrap().calls(), 0);
}

/// Criterion 2, every refused shape, before any upstream call.
#[tokio::test]
async fn every_other_shape_is_refused_before_any_upstream_call() {
    let (service, seen) = wire(Script::default()).await;
    let other = "yadgar:user:01938a6e-2c00-7000-8000-000000000002";
    let shapes: Vec<(Option<&str>, api::SyncAgentPromptsRequest)> = vec![
        (Some("gateway-caller"), governed(U0)),
        (Some("seeder-caller"), governed(other)),
        (Some("seeder-caller"), governed("yadgar:user:u1")),
        (Some("seeder-caller"), governed("")),
        (
            Some("seeder-caller"),
            api::SyncAgentPromptsRequest {
                scope: None,
                ..governed(U0)
            },
        ),
        (Some("Seeder-Caller"), governed(U0)),
        (None, governed(U0)),
    ];
    for (caller, req) in shapes {
        let err = service
            .sync_as(caller, req, Deadline::none())
            .await
            .expect_err("refused");
        assert_eq!(err.code(), Code::PermissionDenied, "{caller:?}: {err:?}");
    }
    assert_eq!(seen.lock().unwrap().calls(), 0);
}

/// A cleartext caller presents no certificate at all: refused the same way.
#[tokio::test]
async fn no_client_certificate_is_refused() {
    let (mut client, seen) = support::db_stub::client(Script::default()).await;
    let err = client
        .sync_agent_prompts(Request::new(governed(U0)))
        .await
        .expect_err("refused");
    assert_eq!(err.code(), Code::PermissionDenied, "{err:?}");
    assert_eq!(seen.lock().unwrap().calls(), 0);
}

/// The store's refusal keeps its code and its words: the mass-removal guard
/// and a bad declaration are the seeder's to read, not a version mismatch.
#[tokio::test]
async fn the_store_s_refusal_is_returned_with_its_code_and_words() {
    for (code, message) in [
        (
            Code::FailedPrecondition,
            "the sync removes 3 of 4 live rows",
        ),
        (Code::InvalidArgument, "prompts[0].level is LEVEL_USER"),
    ] {
        let (service, _seen) = wire(Script {
            sync: Some(Err((code, message.to_string()))),
            ..Default::default()
        })
        .await;
        let err = service
            .sync_as(Some("seeder-caller"), governed(U0), Deadline::none())
            .await
            .expect_err("the store refused");
        assert_eq!(err.code(), code);
        assert_eq!(err.message(), message);
    }
}
