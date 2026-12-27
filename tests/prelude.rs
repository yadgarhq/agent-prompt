//! ComposePrelude (plan, AP5 criteria 8-16 and 18; "ComposePrelude").
//!
//! The text format, stated once: each part is whole; a discipline or the
//! pattern is its header line, one `\n`, then its body; the recall hint is
//! `## Recall hint`, one `\n`, then the suggestion line; parts are joined by
//! one blank line (`\n\n`). The contract has no header.

mod support;

use support::db_stub::{row, scope, wire, Script};
use tonic::{Code, Request};
use yadgar_agent_prompt::pb::yadgar::agentprompt::v1 as db;
use yadgar_agent_prompt::pb::yadgar::agentpromptapi::v1 as api;
use yadgar_agent_prompt::pb::yadgar::agentpromptapi::v1::agent_prompt_service_server::AgentPromptService;
use yadgar_agent_prompt::pb::yadgar::common::v1::Level;

fn compose(pattern: &str, task_topic: &str) -> Request<api::ComposePreludeRequest> {
    Request::new(api::ComposePreludeRequest {
        scope: scope(),
        pattern: pattern.into(),
        task_topic: task_topic.into(),
    })
}

fn pattern(name: &str, composes: &[&str], body: &str) -> db::AgentPrompt {
    row(db::Kind::Pattern, name, Level::User, 5, body, composes)
}

fn discipline(name: &str, level: Level, version: u64, body: &str) -> db::AgentPrompt {
    row(db::Kind::Discipline, name, level, version, body, &[])
}

/// The library of criterion 8: `p` composing d1 and d2, plus a contract.
fn library() -> Vec<db::AgentPrompt> {
    vec![
        pattern("p", &["d1", "d2"], "PATTERN BODY"),
        discipline("contract", Level::System, 1, "CONTRACT BODY"),
        discipline("d1", Level::System, 1, "D1 BODY"),
        discipline("d2", Level::Org, 2, "D2 BODY"),
    ]
}

fn names(request: &db::ResolveAgentPromptsRequest) -> Vec<&str> {
    request.names.iter().map(String::as_str).collect()
}

/// Criterion 8: two resolve calls, in order, and the text in order.
#[tokio::test]
async fn the_prelude_is_the_contract_the_disciplines_the_pattern_and_the_hint() {
    let (service, seen) = wire(Script {
        library: library(),
        ..Default::default()
    })
    .await;

    let answer = service
        .compose_prelude(compose("p", "vacuum"))
        .await
        .expect("composed")
        .into_inner();

    assert_eq!(
        answer.text,
        "CONTRACT BODY\n\n\
         ## Discipline [d1 system v1]\nD1 BODY\n\n\
         ## Discipline [d2 org v2]\nD2 BODY\n\n\
         ## Agent-prompt [p user v5]\nPATTERN BODY\n\n\
         ## Recall hint\nSuggest: `recall(\"vacuum\")` before starting."
    );
    let seen = seen.lock().unwrap();
    assert_eq!(
        seen.order,
        vec!["ResolveAgentPrompts", "ResolveAgentPrompts"]
    );
    assert_eq!(seen.resolve[0].kind, db::Kind::Pattern as i32);
    assert_eq!(names(&seen.resolve[0]), vec!["p"]);
    assert_eq!(seen.resolve[1].kind, db::Kind::Discipline as i32);
    assert_eq!(names(&seen.resolve[1]), vec!["contract", "d1", "d2"]);
    assert_eq!(seen.resolve[1].scope, scope());
}

/// Criterion 9: a pattern body of 65,536 bytes is in the text whole.
#[tokio::test]
async fn a_body_at_the_bound_is_never_truncated() {
    let body: String = "0123456789abcdef".repeat(4096);
    assert_eq!(body.len(), 65_536);
    let (service, _) = wire(Script {
        library: vec![
            pattern("p", &[], &body),
            discipline("contract", Level::System, 1, "C"),
        ],
        ..Default::default()
    })
    .await;
    let answer = service
        .compose_prelude(compose("p", ""))
        .await
        .expect("composed")
        .into_inner();
    assert!(answer.text.contains(&body), "the body must be whole");
    assert!(answer.text.ends_with(&body));
}

/// Criterion 10: an empty topic has no hint; a topic of 257 code points, one
/// holding `\n`, or an empty pattern is INVALID_ARGUMENT with no call.
#[tokio::test]
async fn the_topic_and_the_pattern_are_checked_before_any_call() {
    let (service, _) = wire(Script {
        library: library(),
        ..Default::default()
    })
    .await;
    let answer = service
        .compose_prelude(compose("p", ""))
        .await
        .expect("composed")
        .into_inner();
    assert!(!answer.text.contains("## Recall hint"), "{}", answer.text);
    assert!(answer.text.ends_with("PATTERN BODY"));

    let long_topic = "é".repeat(257);
    for (pattern, topic) in [
        ("p", long_topic.as_str()),
        ("p", "two\nlines"),
        ("", "vacuum"),
        ("Not A Name", "vacuum"),
    ] {
        let (service, seen) = wire(Script {
            library: library(),
            ..Default::default()
        })
        .await;
        let refused = service
            .compose_prelude(compose(pattern, topic))
            .await
            .expect_err("refused");
        assert_eq!(
            refused.code(),
            Code::InvalidArgument,
            "{pattern:?} {topic:?}"
        );
        assert_eq!(seen.lock().unwrap().calls(), 0, "{pattern:?} {topic:?}");
    }

    // 256 code points fit.
    let (service, _) = wire(Script {
        library: library(),
        ..Default::default()
    })
    .await;
    service
        .compose_prelude(compose("p", &"é".repeat(256)))
        .await
        .expect("256 code points fit");
}

/// Criterion 11: a missing pattern is UNRESOLVED_NAME, with no second call.
#[tokio::test]
async fn a_missing_pattern_is_unresolved_name_and_stops() {
    let (service, seen) = wire(Script::default()).await;
    let refused = service
        .compose_prelude(compose("p", "vacuum"))
        .await
        .expect_err("missing");
    assert_eq!(refused.code(), Code::NotFound);
    assert!(
        refused.message().starts_with("UNRESOLVED_NAME: PATTERN"),
        "{refused:?}"
    );
    assert_eq!(seen.lock().unwrap().resolve.len(), 1);
}

/// Criterion 12: a missing composed discipline is UNRESOLVED_DISCIPLINE.
#[tokio::test]
async fn a_missing_discipline_is_unresolved_discipline() {
    let mut lib = library();
    lib.retain(|p| p.name != "d2");
    let (service, _) = wire(Script {
        library: lib,
        ..Default::default()
    })
    .await;
    let refused = service
        .compose_prelude(compose("p", "vacuum"))
        .await
        .expect_err("d2 missing");
    assert_eq!(refused.code(), Code::FailedPrecondition);
    assert!(
        refused.message().starts_with("UNRESOLVED_DISCIPLINE: d2"),
        "{refused:?}"
    );
}

/// Criterion 13: a missing contract is a line, not an error, and no part.
#[tokio::test]
async fn a_missing_contract_is_one_line_and_no_part() {
    let mut lib = library();
    lib.retain(|p| p.name != "contract");
    let (service, _) = wire(Script {
        library: lib,
        ..Default::default()
    })
    .await;
    let answer = service
        .compose_prelude(compose("p", "vacuum"))
        .await
        .expect("composed")
        .into_inner();
    assert!(
        answer
            .text
            .starts_with("No contract is defined at any level.\n\n## Discipline [d1"),
        "{}",
        answer.text
    );
    let part_names: Vec<&str> = answer.parts.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(part_names, vec!["d1", "d2", "p"]);
}

/// Criterion 14: AMBIGUOUS_LEVEL for the pattern stops before the second call;
/// for a discipline it names the first ambiguous name.
#[tokio::test]
async fn ambiguity_is_refused_for_the_pattern_and_for_a_discipline() {
    let (service, seen) = wire(Script {
        library: library(),
        ambiguous: vec![(
            db::Kind::Pattern,
            "p".into(),
            vec!["t1".into(), "t2".into()],
        )],
        ..Default::default()
    })
    .await;
    let refused = service
        .compose_prelude(compose("p", "vacuum"))
        .await
        .expect_err("ambiguous pattern");
    assert_eq!(refused.code(), Code::FailedPrecondition);
    assert_eq!(
        refused.message(),
        "AMBIGUOUS_LEVEL: p is defined by teams t1, t2"
    );
    assert_eq!(seen.lock().unwrap().resolve.len(), 1);

    let (service, _) = wire(Script {
        library: library(),
        ambiguous: vec![(
            db::Kind::Discipline,
            "d1".into(),
            vec!["t1".into(), "t2".into()],
        )],
        ..Default::default()
    })
    .await;
    let refused = service
        .compose_prelude(compose("p", "vacuum"))
        .await
        .expect_err("ambiguous discipline");
    assert_eq!(refused.code(), Code::FailedPrecondition);
    assert!(
        refused.message().starts_with("AMBIGUOUS_LEVEL: d1"),
        "{refused:?}"
    );
}

/// Criterion 15: a `composes` that names `contract` does not repeat it.
#[tokio::test]
async fn a_composed_contract_is_resolved_once_and_placed_first() {
    let mut lib = library();
    lib[0] = pattern("p", &["d1", "contract"], "PATTERN BODY");
    let (service, seen) = wire(Script {
        library: lib,
        ..Default::default()
    })
    .await;
    let answer = service
        .compose_prelude(compose("p", ""))
        .await
        .expect("composed")
        .into_inner();
    assert_eq!(
        names(&seen.lock().unwrap().resolve[1]),
        vec!["contract", "d1"]
    );
    assert!(
        answer.text.starts_with("CONTRACT BODY\n\n"),
        "{}",
        answer.text
    );
    assert_eq!(answer.text.matches("CONTRACT BODY").count(), 1);
    assert!(!answer.text.contains("## Discipline [contract"));
}

/// Criterion 16: no ComposePrelude sends a write RPC, success or failure.
#[tokio::test]
async fn compose_never_writes() {
    for lib in [library(), Vec::new()] {
        let (service, seen) = wire(Script {
            library: lib,
            ..Default::default()
        })
        .await;
        let _ = service.compose_prelude(compose("p", "vacuum")).await;
        let seen = seen.lock().unwrap();
        assert_eq!(seen.writes(), 0);
        assert!(seen.lookup.is_empty());
        assert!(seen.order.iter().all(|rpc| *rpc == "ResolveAgentPrompts"));
    }
}

/// Criterion 18: each part carries the resolved row's id, level, version and
/// `content_sha256`, in text order.
#[tokio::test]
async fn parts_name_each_resolved_row_in_text_order() {
    let lib = library();
    let (service, _) = wire(Script {
        library: lib.clone(),
        ..Default::default()
    })
    .await;
    let answer = service
        .compose_prelude(compose("p", "vacuum"))
        .await
        .expect("composed")
        .into_inner();
    let order = ["contract", "d1", "d2", "p"];
    assert_eq!(answer.parts.len(), order.len());
    for (part, name) in answer.parts.iter().zip(order) {
        let source = lib.iter().find(|p| p.name == name).expect("in the library");
        let meta = source.meta.as_ref().expect("meta");
        assert_eq!(part.name, name);
        assert_eq!(part.id, meta.id, "{name}");
        assert_eq!(part.version, meta.version, "{name}");
        assert_eq!(part.level, source.level, "{name}");
        assert_eq!(part.kind, source.kind, "{name}");
        assert_eq!(part.content_sha256, source.content_sha256, "{name}");
    }
}
