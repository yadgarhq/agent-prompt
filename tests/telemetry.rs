//! The D67 record of ComposePrelude (plan, AP5 criterion 17; ADR-1681).
//!
//! One `CallRecord` per call, success or failure, with service `agent-prompt`,
//! tool `ComposePrelude` and kind READ. Under AO6 (a) (#1237) every record
//! names the requested pattern in `subject`. A success also carries the
//! winner's level word in `subject_level`; a failure carries no level.
//!
//! `set_sink` is thread-scoped, so the handler is called directly on this
//! test's current-thread runtime: its `Call` drops on this thread.

mod support;

use std::io;
use std::sync::{Arc, Mutex};

use support::db_stub::{row, scope, wire, Script};
use tonic::Request;
use yadgar_agent_prompt::pb::yadgar::agentprompt::v1 as db;
use yadgar_agent_prompt::pb::yadgar::agentpromptapi::v1 as api;
use yadgar_agent_prompt::pb::yadgar::agentpromptapi::v1::agent_prompt_service_server::AgentPromptService;
use yadgar_agent_prompt::pb::yadgar::common::v1::Level;
use yadgar_telemetry::pb::yadgar::telemetry::v1::Kind;
use yadgar_telemetry::record::{set_sink, Sink};

#[derive(Default)]
struct Capture(Mutex<Vec<String>>);

impl Sink for Capture {
    fn write_record(&self, line: &str) -> io::Result<()> {
        self.0.lock().unwrap().push(line.to_string());
        Ok(())
    }
}

fn compose(pattern: &str) -> Request<api::ComposePreludeRequest> {
    Request::new(api::ComposePreludeRequest {
        scope: scope(),
        pattern: pattern.into(),
        task_topic: "vacuum".into(),
    })
}

#[tokio::test(flavor = "current_thread")]
async fn each_compose_emits_exactly_one_read_record_with_its_outcome() {
    let (service, _) = wire(Script {
        library: vec![
            row(db::Kind::Pattern, "p", Level::User, 1, "P", &[]),
            row(db::Kind::Discipline, "contract", Level::System, 1, "C", &[]),
        ],
        ..Default::default()
    })
    .await;
    let capture = Arc::new(Capture::default());
    let guard = set_sink(capture.clone());

    service
        .compose_prelude(compose("p"))
        .await
        .expect("composed");
    service
        .compose_prelude(compose("absent"))
        .await
        .expect_err("UNRESOLVED_NAME");
    drop(guard);

    let lines = capture.0.lock().unwrap().clone();
    assert_eq!(
        lines.len(),
        2,
        "one record per call and no other: {lines:#?}"
    );
    let records: Vec<serde_json::Value> = lines
        .iter()
        .map(|l| serde_json::from_str(l).expect("a JSON record"))
        .collect();
    for record in &records {
        assert_eq!(record["service"], "agent-prompt", "{record}");
        assert_eq!(record["tool"], "ComposePrelude", "{record}");
        assert_eq!(record["kind"], Kind::Read as i32, "{record}");
        assert_eq!(record["user_id"], "yadgar:user:u1", "{record}");
    }
    assert_eq!(records[0]["outcome"], "OK");
    assert_eq!(records[1]["outcome"], "NOT_FOUND");

    // The AP5 name-and-level criterion (#1237, AO6 (a), ADR-1681). The
    // pattern is at `user` and the contract at `system`, so a level read from
    // the wrong part fails here.
    assert_eq!(records[0]["subject"], "p", "{}", records[0]);
    assert_eq!(records[0]["subject_level"], "user", "{}", records[0]);
    assert_eq!(records[1]["subject"], "absent", "{}", records[1]);
    assert!(
        records[1].get("subject_level").is_none(),
        "a failure names no level: {}",
        records[1]
    );
}

/// The winner's level is read from the pattern, not fixed. The pattern is at
/// `team` and then at `org` (never `user`), with the contract at `system`, so
/// a hard-coded level word fails here.
#[tokio::test(flavor = "current_thread")]
async fn the_record_names_the_level_of_the_winning_pattern() {
    for (level, word) in [(Level::Team, "team"), (Level::Org, "org")] {
        let (service, _) = wire(Script {
            library: vec![
                row(db::Kind::Pattern, "p", level, 1, "P", &[]),
                row(db::Kind::Discipline, "contract", Level::System, 1, "C", &[]),
            ],
            ..Default::default()
        })
        .await;
        let capture = Arc::new(Capture::default());
        let guard = set_sink(capture.clone());

        service
            .compose_prelude(compose("p"))
            .await
            .expect("composed");
        drop(guard);

        let lines = capture.0.lock().unwrap().clone();
        assert_eq!(lines.len(), 1, "one record: {lines:#?}");
        let record: serde_json::Value = serde_json::from_str(&lines[0]).expect("a JSON record");
        assert_eq!(record["subject"], "p", "{record}");
        assert_eq!(record["subject_level"], word, "{record}");
    }
}
