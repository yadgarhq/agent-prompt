//! Create, and the request checks every write makes before any upstream call
//! (plan, AP5 criteria 1-3; "Idempotency"; "Fields").

mod support;

use prost_types::FieldMask;
use support::db_stub::{key, scope, wire, Script};
use tonic::{Code, Request};
use yadgar_agent_prompt::pb::yadgar::agentprompt::v1 as db;
use yadgar_agent_prompt::pb::yadgar::agentpromptapi::v1 as api;
use yadgar_agent_prompt::pb::yadgar::agentpromptapi::v1::agent_prompt_service_server::AgentPromptService;
use yadgar_agent_prompt::pb::yadgar::common::v1 as common;

fn create(
    kind: db::Kind,
    name: &str,
    content: &str,
    composes: &[&str],
) -> api::CreateAgentPromptRequest {
    api::CreateAgentPromptRequest {
        idempotency: key("k1"),
        scope: scope(),
        kind: kind as i32,
        name: name.into(),
        purpose: "p".into(),
        content: content.into(),
        composes: composes.iter().map(|s| s.to_string()).collect(),
    }
}

/// Criterion 1: create passes the fields and the key through, and answers the
/// `meta` the store returned.
#[tokio::test]
async fn create_passes_the_request_through_and_returns_the_store_s_meta() {
    let meta = common::Meta {
        id: "yadgar:agent-prompt:0190-x".into(),
        version: 1,
        ..Default::default()
    };
    let (service, seen) = wire(Script {
        create: Some(Ok(db::CreateAgentPromptResponse {
            meta: Some(meta.clone()),
        })),
        ..Default::default()
    })
    .await;

    let answer = service
        .create_agent_prompt(Request::new(create(db::Kind::Pattern, "x", "c", &[])))
        .await
        .expect("created")
        .into_inner();

    assert_eq!(answer.meta, Some(meta));
    let seen = seen.lock().unwrap();
    // The name-claim resolve (seeds SD-AP3, OR4 (c)), then the create. A name
    // nothing claims never looks the key up: the store's claim decides.
    assert_eq!(seen.order, vec!["ResolveAgentPrompts", "CreateAgentPrompt"]);
    let sent = &seen.create[0];
    assert_eq!(sent.kind, db::Kind::Pattern as i32);
    assert_eq!(sent.name, "x");
    assert_eq!(sent.purpose, "p");
    assert_eq!(sent.content, "c");
    assert!(sent.composes.is_empty());
    assert_eq!(sent.idempotency, key("k1"));
    assert_eq!(sent.scope, scope());
}

/// A create's ALREADY_EXISTS reaches the caller with the store's text, which
/// names the URN that holds the name (D48's exception; plan, "Failure
/// semantics").
#[tokio::test]
async fn already_exists_reaches_the_caller_naming_the_urn() {
    let text =
        "KIND_PATTERN \"x\" already exists: a USER row holds it (yadgar:agent-prompt:0190-a)";
    let (service, _) = wire(Script {
        create: Some(Err((Code::AlreadyExists, text.into()))),
        ..Default::default()
    })
    .await;
    let refused = service
        .create_agent_prompt(Request::new(create(db::Kind::Pattern, "x", "c", &[])))
        .await
        .expect_err("the name is taken");
    assert_eq!(refused.code(), Code::AlreadyExists);
    assert!(
        refused.message().contains("yadgar:agent-prompt:0190-a"),
        "{refused:?}"
    );
}

/// Criterion 2: an empty key, or one of 256 characters, on create, edit or
/// remove is INVALID_ARGUMENT, and the store receives no call.
#[tokio::test]
async fn a_missing_or_overlong_key_is_refused_before_any_call() {
    for bad in ["", &"k".repeat(256)] {
        let (service, seen) = wire(Script::default()).await;

        let mut c = create(db::Kind::Pattern, "x", "c", &[]);
        c.idempotency = key(bad);
        let refused = service
            .create_agent_prompt(Request::new(c))
            .await
            .expect_err("create");
        assert_eq!(refused.code(), Code::InvalidArgument, "create {bad:?}");

        let refused = service
            .edit_agent_prompt(Request::new(api::EditAgentPromptRequest {
                idempotency: key(bad),
                scope: scope(),
                id: "yadgar:agent-prompt:0190-a".into(),
                expect_version: 1,
                mask: Some(FieldMask {
                    paths: vec!["content".into()],
                }),
                content: "c2".into(),
                ..Default::default()
            }))
            .await
            .expect_err("edit");
        assert_eq!(refused.code(), Code::InvalidArgument, "edit {bad:?}");

        let refused = service
            .remove_agent_prompt(Request::new(api::RemoveAgentPromptRequest {
                idempotency: key(bad),
                scope: scope(),
                id: "yadgar:agent-prompt:0190-a".into(),
                expect_version: 1,
            }))
            .await
            .expect_err("remove");
        assert_eq!(refused.code(), Code::InvalidArgument, "remove {bad:?}");

        let seen = seen.lock().unwrap();
        assert_eq!(seen.calls(), 0, "{bad:?}: {:?}", seen.order);
    }

    // A key with no Idempotency message at all is the empty key.
    let (service, seen) = wire(Script::default()).await;
    let mut c = create(db::Kind::Pattern, "x", "c", &[]);
    c.idempotency = None;
    let refused = service
        .create_agent_prompt(Request::new(c))
        .await
        .expect_err("no key");
    assert_eq!(refused.code(), Code::InvalidArgument);
    assert_eq!(seen.lock().unwrap().calls(), 0);
}

/// A key of exactly 255 characters is accepted.
#[tokio::test]
async fn a_key_of_255_characters_is_accepted() {
    let (service, seen) = wire(Script::default()).await;
    let mut c = create(db::Kind::Pattern, "x", "c", &[]);
    c.idempotency = key(&"k".repeat(255));
    service
        .create_agent_prompt(Request::new(c))
        .await
        .expect("255 characters fit");
    assert_eq!(seen.lock().unwrap().create.len(), 1);
}

/// Criterion 3: a name of 129 characters, content of 65,537 bytes, or a
/// DISCIPLINE with `composes` is INVALID_ARGUMENT, and the store receives no
/// call.
#[tokio::test]
async fn create_bounds_are_checked_before_any_call() {
    let long_name = "a".repeat(129);
    let big = "c".repeat(65_537);
    let cases = [
        (
            "name of 129",
            create(db::Kind::Pattern, &long_name, "c", &[]),
        ),
        (
            "content of 65,537",
            create(db::Kind::Pattern, "x", &big, &[]),
        ),
        (
            "discipline with composes",
            create(db::Kind::Discipline, "x", "c", &["d1"]),
        ),
        ("unspecified kind", {
            let mut c = create(db::Kind::Pattern, "x", "c", &[]);
            c.kind = 0;
            c
        }),
        ("bad name", create(db::Kind::Pattern, "Bad Name", "c", &[])),
        ("empty content", create(db::Kind::Pattern, "x", "", &[])),
        (
            "repeated compose",
            create(db::Kind::Pattern, "x", "c", &["d1", "d1"]),
        ),
    ];
    for (what, request) in cases {
        let (service, seen) = wire(Script::default()).await;
        let refused = service
            .create_agent_prompt(Request::new(request))
            .await
            .expect_err(what);
        assert_eq!(refused.code(), Code::InvalidArgument, "{what}: {refused:?}");
        assert_eq!(seen.lock().unwrap().calls(), 0, "{what}");
    }
}

/// The exact bounds pass: a name of 128 characters and content of 65,536
/// bytes (ADR-1678).
#[tokio::test]
async fn the_exact_bounds_are_accepted() {
    let (service, seen) = wire(Script::default()).await;
    let name = "a".repeat(128);
    let content = "c".repeat(65_536);
    service
        .create_agent_prompt(Request::new(create(
            db::Kind::Pattern,
            &name,
            &content,
            &[],
        )))
        .await
        .expect("at the bounds");
    let seen = seen.lock().unwrap();
    assert_eq!(seen.create[0].content.len(), 65_536);
}
