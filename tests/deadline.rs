//! The caller's deadline bounds every `agent-prompt-db` hop (plan, AP5
//! criterion 26; ADR-1019).
//!
//! The caller reaches `agent-prompt` over a real loopback connection, so the
//! `grpc-timeout` header is set by tonic's client and read by the handler, as
//! in production. The ceiling is the chart's 14 s, well above 2 s, so an end
//! within 3 s proves the caller's deadline was used, not the ceiling.

mod support;

use std::time::{Duration, Instant};

use support::db_stub::{client, row, scope, Script};
use tonic::{Code, Request};
use yadgar_agent_prompt::pb::yadgar::agentprompt::v1 as db;
use yadgar_agent_prompt::pb::yadgar::agentpromptapi::v1 as api;
use yadgar_agent_prompt::pb::yadgar::common::v1::Level;

#[tokio::test]
async fn a_two_second_deadline_ends_compose_within_three_and_sends_no_second_resolve() {
    let (mut client, seen) = client(Script {
        library: vec![
            row(db::Kind::Pattern, "p", Level::User, 1, "P", &["d1"]),
            row(db::Kind::Discipline, "d1", Level::System, 1, "D1", &[]),
        ],
        delay: Some(Duration::from_secs(5)),
        ..Default::default()
    })
    .await;

    let mut request = Request::new(api::ComposePreludeRequest {
        scope: scope(),
        pattern: "p".into(),
        task_topic: "vacuum".into(),
    });
    request.set_timeout(Duration::from_secs(2));

    let started = Instant::now();
    let refused = tokio::time::timeout(Duration::from_secs(10), client.compose_prelude(request))
        .await
        .expect("the call must end; the test's own bound is 10 s")
        .expect_err("the store answers after the deadline");
    let took = started.elapsed();

    assert_eq!(refused.code(), Code::DeadlineExceeded, "{refused:?}");
    assert!(
        took < Duration::from_secs(3),
        "the caller must get its answer within 3 s, took {took:?}"
    );
    // Past the stub's 5 s answer: had the handler gone on, a second resolve
    // would have arrived by now.
    tokio::time::sleep(Duration::from_secs(4)).await;
    let seen = seen.lock().unwrap();
    assert_eq!(
        seen.order,
        vec!["ResolveAgentPrompts"],
        "the second resolve call is never sent"
    );
}

/// Seeds SD-AP3 criterion 9 (ADR-1021): a relayed sync whose store answers
/// after the caller's deadline minus 50 ms is `DEADLINE_EXCEEDED`, not
/// `CANCELLED`. Over real mTLS, as the seeder calls it, with a real
/// `grpc-timeout`.
#[tokio::test]
async fn a_relayed_sync_past_the_deadline_is_deadline_exceeded() {
    use support::db_stub::{scope_of, U0};
    use support::tls::tls_client;
    use yadgar_agent_prompt::pb::yadgar::common::v1::Origin;

    let (mut client, seen, _pem) = tls_client(
        Script {
            delay: Some(Duration::from_secs(5)),
            ..Default::default()
        },
        "seeder-caller",
    )
    .await;
    let mut request = Request::new(api::SyncAgentPromptsRequest {
        scope: scope_of(U0),
        origin: Origin::System as i32,
        allow_mass_removal: true,
        ..Default::default()
    });
    request.set_timeout(Duration::from_secs(2));

    let started = Instant::now();
    let refused = tokio::time::timeout(Duration::from_secs(10), client.sync_agent_prompts(request))
        .await
        .expect("the call must end; the test's own bound is 10 s")
        .expect_err("the store answers after the deadline");
    assert_eq!(refused.code(), Code::DeadlineExceeded, "{refused:?}");
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(seen.lock().unwrap().order, vec!["SyncAgentPrompts"]);
}
