//! ReadAgentPrompt, by name and by id (plan, AP5 criteria 4-7), and the two
//! listing passthroughs.

mod support;

use support::db_stub::{row, scope, wire, Script};
use tonic::{Code, Request};
use yadgar_agent_prompt::pb::yadgar::agentprompt::v1 as db;
use yadgar_agent_prompt::pb::yadgar::agentpromptapi::v1 as api;
use yadgar_agent_prompt::pb::yadgar::agentpromptapi::v1::agent_prompt_service_server::AgentPromptService;
use yadgar_agent_prompt::pb::yadgar::common::v1::Level;

fn by_name(kind: db::Kind, name: &str) -> api::ReadAgentPromptRequest {
    api::ReadAgentPromptRequest {
        scope: scope(),
        key: Some(api::read_agent_prompt_request::Key::ByName(api::ByName {
            kind: kind as i32,
            name: name.into(),
        })),
        version: 0,
    }
}

fn by_id(id: &str, version: u64) -> api::ReadAgentPromptRequest {
    api::ReadAgentPromptRequest {
        scope: scope(),
        key: Some(api::read_agent_prompt_request::Key::Id(id.into())),
        version,
    }
}

/// Criterion 4: by name, one ResolveAgentPrompts(kind, [name]), and the answer
/// carries the winner and its level.
#[tokio::test]
async fn by_name_resolves_and_carries_the_winner_and_its_level() {
    let winner = row(db::Kind::Pattern, "x", Level::Team, 3, "body", &[]);
    let (service, seen) = wire(Script {
        library: vec![winner.clone()],
        ..Default::default()
    })
    .await;

    let answer = service
        .read_agent_prompt(Request::new(by_name(db::Kind::Pattern, "x")))
        .await
        .expect("resolved")
        .into_inner();

    assert_eq!(answer.prompt, Some(winner));
    assert_eq!(
        answer.prompt.map(|p| p.level),
        Some(Level::Team as i32),
        "the level of the winner"
    );
    let seen = seen.lock().unwrap();
    assert_eq!(seen.order, vec!["ResolveAgentPrompts"]);
    assert_eq!(seen.resolve[0].kind, db::Kind::Pattern as i32);
    assert_eq!(seen.resolve[0].names, vec!["x".to_string()]);
    assert_eq!(seen.resolve[0].scope, scope());
}

/// Criterion 5: `missing` is NOT_FOUND starting `UNRESOLVED_NAME: PATTERN x`.
#[tokio::test]
async fn a_missing_name_is_unresolved_name() {
    let (service, _) = wire(Script::default()).await;
    let refused = service
        .read_agent_prompt(Request::new(by_name(db::Kind::Pattern, "x")))
        .await
        .expect_err("missing");
    assert_eq!(refused.code(), Code::NotFound);
    assert!(
        refused.message().starts_with("UNRESOLVED_NAME: PATTERN x"),
        "{refused:?}"
    );

    let refused = service
        .read_agent_prompt(Request::new(by_name(db::Kind::Discipline, "d")))
        .await
        .expect_err("missing");
    assert!(
        refused
            .message()
            .starts_with("UNRESOLVED_NAME: DISCIPLINE d"),
        "{refused:?}"
    );
}

/// Criterion 6: `ambiguous_teams ["t1","t2"]` is FAILED_PRECONDITION whose
/// message is exactly `AMBIGUOUS_LEVEL: x is defined by teams t1, t2`.
#[tokio::test]
async fn two_teams_is_ambiguous_level() {
    let (service, _) = wire(Script {
        ambiguous: vec![(
            db::Kind::Pattern,
            "x".into(),
            vec!["t1".into(), "t2".into()],
        )],
        ..Default::default()
    })
    .await;
    let refused = service
        .read_agent_prompt(Request::new(by_name(db::Kind::Pattern, "x")))
        .await
        .expect_err("ambiguous");
    assert_eq!(refused.code(), Code::FailedPrecondition);
    assert_eq!(
        refused.message(),
        "AMBIGUOUS_LEVEL: x is defined by teams t1, t2"
    );
}

/// Criterion 7: by id with version 3 is GetAgentPromptVersion; version 0 is
/// GetAgentPrompt; version 3 with `by_name` is INVALID_ARGUMENT.
#[tokio::test]
async fn by_id_reads_the_version_asked_for() {
    let stored = row(db::Kind::Pattern, "x", Level::User, 3, "b", &[]);
    let (service, seen) = wire(Script {
        get: Some(Ok(db::GetAgentPromptResponse {
            prompt: Some(stored.clone()),
        })),
        get_version: Some(Ok(db::GetAgentPromptVersionResponse {
            prompt: Some(stored.clone()),
        })),
        ..Default::default()
    })
    .await;

    let answer = service
        .read_agent_prompt(Request::new(by_id("yadgar:agent-prompt:a", 3)))
        .await
        .expect("version 3")
        .into_inner();
    assert_eq!(answer.prompt, Some(stored.clone()));
    service
        .read_agent_prompt(Request::new(by_id("yadgar:agent-prompt:a", 0)))
        .await
        .expect("current");

    {
        let seen = seen.lock().unwrap();
        assert_eq!(seen.order, vec!["GetAgentPromptVersion", "GetAgentPrompt"]);
        assert_eq!(seen.get_version[0].id, "yadgar:agent-prompt:a");
        assert_eq!(seen.get_version[0].version, 3);
        assert_eq!(seen.get[0].id, "yadgar:agent-prompt:a");
    }

    let (service, seen) = wire(Script::default()).await;
    let mut request = by_name(db::Kind::Pattern, "x");
    request.version = 3;
    let refused = service
        .read_agent_prompt(Request::new(request))
        .await
        .expect_err("version with by_name");
    assert_eq!(refused.code(), Code::InvalidArgument);
    assert_eq!(seen.lock().unwrap().calls(), 0);
}

/// A read with no key, an empty id, or a name that breaks the rule is
/// INVALID_ARGUMENT before any call; a store NOT_FOUND by id is NOT_FOUND.
#[tokio::test]
async fn malformed_reads_are_refused_and_not_found_passes_through() {
    for request in [
        api::ReadAgentPromptRequest {
            scope: scope(),
            key: None,
            version: 0,
        },
        by_id("", 0),
        by_name(db::Kind::Pattern, "Not A Name"),
        by_name(db::Kind::Unspecified, "x"),
    ] {
        let (service, seen) = wire(Script::default()).await;
        let refused = service
            .read_agent_prompt(Request::new(request.clone()))
            .await
            .expect_err("malformed");
        assert_eq!(refused.code(), Code::InvalidArgument, "{request:?}");
        assert_eq!(seen.lock().unwrap().calls(), 0);
    }

    let (service, _) = wire(Script {
        get: Some(Err((Code::NotFound, "no row".into()))),
        ..Default::default()
    })
    .await;
    let refused = service
        .read_agent_prompt(Request::new(by_id("yadgar:agent-prompt:a", 0)))
        .await
        .expect_err("not found");
    assert_eq!(refused.code(), Code::NotFound);
}

/// FindAgentPrompts passes ListAgentPrompts through (plan, "Find").
#[tokio::test]
async fn find_passes_the_listing_through() {
    let summary = db::AgentPromptSummary {
        id: "yadgar:agent-prompt:a".into(),
        name: "a".into(),
        ..Default::default()
    };
    let (service, seen) = wire(Script {
        list: Some(Ok(db::ListAgentPromptsResponse {
            prompts: vec![summary.clone()],
            next_page_token: "n".into(),
        })),
        ..Default::default()
    })
    .await;
    let answer = service
        .find_agent_prompts(Request::new(api::FindAgentPromptsRequest {
            scope: scope(),
            kind: db::Kind::Discipline as i32,
            name_prefix: "a".into(),
            page_size: 7,
            page_token: "t".into(),
        }))
        .await
        .expect("listed")
        .into_inner();
    assert_eq!(answer.prompts, vec![summary]);
    assert_eq!(answer.next_page_token, "n");
    let seen = seen.lock().unwrap();
    let sent = &seen.list[0];
    assert_eq!(sent.kind, db::Kind::Discipline as i32);
    assert_eq!(sent.level, 0, "the public API names no level");
    assert_eq!(sent.name_prefix, "a");
    assert_eq!(sent.page_size, 7);
    assert_eq!(sent.page_token, "t");
    assert_eq!(sent.scope, scope());
}

/// ListAgentPromptVersions passes the store's history read through.
#[tokio::test]
async fn versions_pass_the_history_through() {
    let entry = db::AgentPromptVersionSummary {
        version: 2,
        ..Default::default()
    };
    let (service, seen) = wire(Script {
        versions: Some(Ok(db::ListAgentPromptVersionsResponse {
            versions: vec![entry.clone()],
            next_page_token: String::new(),
        })),
        ..Default::default()
    })
    .await;
    let answer = service
        .list_agent_prompt_versions(Request::new(api::ListAgentPromptVersionsRequest {
            scope: scope(),
            id: "yadgar:agent-prompt:a".into(),
            page_size: 5,
            page_token: String::new(),
        }))
        .await
        .expect("history")
        .into_inner();
    assert_eq!(answer.versions, vec![entry]);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.versions[0].id, "yadgar:agent-prompt:a");
    assert_eq!(seen.versions[0].page_size, 5);
}
