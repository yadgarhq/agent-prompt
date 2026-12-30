//! Edit and remove: the keyed lookup, the read, the CAS write and the
//! VERSION_MISMATCH token (plan, AP5 criteria 19-21; ADR-1050, ADR-1051).

mod support;

use prost_types::FieldMask;
use support::db_stub::{key, row, scope, wire, Script};
use tonic::{Code, Request};
use yadgar_agent_prompt::fingerprint;
use yadgar_agent_prompt::pb::yadgar::agentprompt::v1 as db;
use yadgar_agent_prompt::pb::yadgar::agentpromptapi::v1 as api;
use yadgar_agent_prompt::pb::yadgar::agentpromptapi::v1::agent_prompt_service_server::AgentPromptService;
use yadgar_agent_prompt::pb::yadgar::common::v1 as common;
use yadgar_agent_prompt::pb::yadgar::common::v1::Level;

const ID: &str = "yadgar:agent-prompt:0190-a";

fn edit(expect_version: u64, paths: &[&str]) -> api::EditAgentPromptRequest {
    api::EditAgentPromptRequest {
        idempotency: key("k1"),
        scope: scope(),
        id: ID.into(),
        expect_version,
        mask: Some(FieldMask {
            paths: paths.iter().map(|s| s.to_string()).collect(),
        }),
        purpose: "p2".into(),
        content: "c2".into(),
        composes: Vec::new(),
    }
}

fn remove(expect_version: u64) -> api::RemoveAgentPromptRequest {
    api::RemoveAgentPromptRequest {
        idempotency: key("k1"),
        scope: scope(),
        id: ID.into(),
        expect_version,
    }
}

fn stored(version: u64) -> Option<Result<db::GetAgentPromptResponse, (Code, String)>> {
    Some(Ok(db::GetAgentPromptResponse {
        prompt: Some(row(db::Kind::Pattern, "a", Level::User, version, "c", &[])),
    }))
}

/// Criterion 19: a recorded update for `k1` is replayed, with no read and no
/// write.
#[tokio::test]
async fn a_recorded_update_is_replayed_with_no_read_and_no_write() {
    let recorded = common::Meta {
        id: ID.into(),
        version: 9,
        ..Default::default()
    };
    let (service, seen) = wire(Script {
        lookup: Some(Ok(db::LookupWriteResponse {
            outcome: Some(db::lookup_write_response::Outcome::Update(
                db::UpdateAgentPromptResponse {
                    meta: Some(recorded.clone()),
                },
            )),
        })),
        ..Default::default()
    })
    .await;

    let request = edit(4, &["content"]);
    let answer = service
        .edit_agent_prompt(Request::new(request.clone()))
        .await
        .expect("replayed")
        .into_inner();

    assert_eq!(answer.meta, Some(recorded));
    let seen = seen.lock().unwrap();
    assert_eq!(seen.order, vec!["LookupWrite"]);
    assert!(seen.get.is_empty() && seen.update.is_empty());
    let lookup = &seen.lookup[0];
    assert_eq!(lookup.rpc, db::WriteRpc::UpdateAgentPrompt as i32);
    assert_eq!(lookup.idempotency, key("k1"));
    assert_eq!(
        lookup.caller_fingerprint,
        fingerprint::edit_agent_prompt(&request)
    );
    assert_eq!(lookup.caller_fingerprint.len(), 32);
}

/// A lookup miss reads, then writes with the same fingerprint the lookup sent.
#[tokio::test]
async fn a_miss_reads_then_writes_with_the_lookup_s_fingerprint() {
    let meta = common::Meta {
        id: ID.into(),
        version: 5,
        ..Default::default()
    };
    let (service, seen) = wire(Script {
        get: stored(4),
        update: Some(Ok(db::UpdateAgentPromptResponse {
            meta: Some(meta.clone()),
        })),
        ..Default::default()
    })
    .await;
    let answer = service
        .edit_agent_prompt(Request::new(edit(4, &["content"])))
        .await
        .expect("edited")
        .into_inner();
    assert_eq!(answer.meta, Some(meta));
    let seen = seen.lock().unwrap();
    assert_eq!(
        seen.order,
        vec!["LookupWrite", "GetAgentPrompt", "UpdateAgentPrompt"]
    );
    let update = &seen.update[0];
    assert_eq!(update.caller_fingerprint, seen.lookup[0].caller_fingerprint);
    assert_eq!(update.id, ID);
    assert_eq!(update.expect_version, 4);
    assert_eq!(update.content, "c2");
    assert_eq!(update.idempotency, key("k1"));
    assert_eq!(
        update.mask.as_ref().map(|m| m.paths.clone()),
        Some(vec!["content".to_string()])
    );
}

/// Criterion 20: VERSION_MISMATCH only when the read showed another version.
#[tokio::test]
async fn version_mismatch_is_added_only_when_the_read_differed() {
    let refusal = Some(Err((Code::FailedPrecondition, "zero rows".to_string())));

    let (service, seen) = wire(Script {
        get: stored(5),
        update: refusal.clone(),
        ..Default::default()
    })
    .await;
    let refused = service
        .edit_agent_prompt(Request::new(edit(4, &["purpose"])))
        .await
        .expect_err("refused");
    assert_eq!(refused.code(), Code::FailedPrecondition);
    assert!(
        refused.message().starts_with("VERSION_MISMATCH:"),
        "{refused:?}"
    );
    assert_eq!(seen.lock().unwrap().update.len(), 1);

    let (service, seen) = wire(Script {
        get: stored(4),
        update: refusal,
        ..Default::default()
    })
    .await;
    let refused = service
        .edit_agent_prompt(Request::new(edit(4, &["purpose"])))
        .await
        .expect_err("refused");
    assert_eq!(refused.code(), Code::FailedPrecondition);
    assert!(
        !refused.message().starts_with("VERSION_MISMATCH:"),
        "{refused:?}"
    );
    assert_eq!(seen.lock().unwrap().update.len(), 1, "exactly one update");
}

/// An edit's read NOT_FOUND passes through, and nothing is written.
#[tokio::test]
async fn an_edit_of_a_missing_prompt_is_not_found() {
    let (service, seen) = wire(Script {
        get: Some(Err((Code::NotFound, "no row".into()))),
        ..Default::default()
    })
    .await;
    let refused = service
        .edit_agent_prompt(Request::new(edit(4, &["content"])))
        .await
        .expect_err("not found");
    assert_eq!(refused.code(), Code::NotFound);
    assert!(seen.lock().unwrap().update.is_empty());
}

/// An empty mask, a path outside purpose/content/composes, an empty id or a
/// masked field over its bound is INVALID_ARGUMENT before any call.
#[tokio::test]
async fn malformed_edits_are_refused_before_any_call() {
    let mut no_mask = edit(4, &[]);
    no_mask.mask = None;
    let mut no_id = edit(4, &["content"]);
    no_id.id.clear();
    let mut big = edit(4, &["content"]);
    big.content = "c".repeat(65_537);
    let mut bad_compose = edit(4, &["composes"]);
    bad_compose.composes = vec!["Bad".into()];
    for (what, request) in [
        ("empty mask", edit(4, &[])),
        ("absent mask", no_mask),
        ("other path", edit(4, &["name"])),
        ("no id", no_id),
        ("content over the bound", big),
        ("bad compose", bad_compose),
    ] {
        let (service, seen) = wire(Script::default()).await;
        let refused = service
            .edit_agent_prompt(Request::new(request))
            .await
            .expect_err(what);
        assert_eq!(refused.code(), Code::InvalidArgument, "{what}: {refused:?}");
        assert_eq!(seen.lock().unwrap().calls(), 0, "{what}");
    }
}

/// Criterion 21: a remove whose read is NOT_FOUND still sends the delete.
#[tokio::test]
async fn a_remove_whose_read_is_not_found_still_deletes() {
    let (service, seen) = wire(Script {
        get: Some(Err((Code::NotFound, "no row".into()))),
        ..Default::default()
    })
    .await;
    service
        .remove_agent_prompt(Request::new(remove(3)))
        .await
        .expect("the store decides");
    let seen = seen.lock().unwrap();
    assert_eq!(
        seen.order,
        vec!["LookupWrite", "GetAgentPrompt", "DeleteAgentPrompt"]
    );
    let delete = &seen.delete[0];
    assert_eq!(delete.id, ID);
    assert_eq!(delete.expect_version, 3);
    assert_eq!(delete.caller_fingerprint, seen.lookup[0].caller_fingerprint);
    assert_eq!(seen.lookup[0].rpc, db::WriteRpc::DeleteAgentPrompt as i32);
}

/// A remove refused after a read at another version is VERSION_MISMATCH; a
/// recorded delete is replayed with no read and no delete.
#[tokio::test]
async fn remove_carries_the_token_and_replays_a_recorded_delete() {
    let (service, _) = wire(Script {
        get: stored(5),
        delete: Some(Err((Code::FailedPrecondition, "zero rows".into()))),
        ..Default::default()
    })
    .await;
    let refused = service
        .remove_agent_prompt(Request::new(remove(4)))
        .await
        .expect_err("refused");
    assert!(
        refused.message().starts_with("VERSION_MISMATCH:"),
        "{refused:?}"
    );

    let (service, seen) = wire(Script {
        lookup: Some(Ok(db::LookupWriteResponse {
            outcome: Some(db::lookup_write_response::Outcome::Delete(
                db::DeleteAgentPromptResponse {},
            )),
        })),
        ..Default::default()
    })
    .await;
    service
        .remove_agent_prompt(Request::new(remove(4)))
        .await
        .expect("replayed");
    assert_eq!(seen.lock().unwrap().order, vec!["LookupWrite"]);
}

/// A hit in the wrong arm is a store fault, never a second write.
#[tokio::test]
async fn a_hit_in_the_wrong_arm_is_internal() {
    let (service, seen) = wire(Script {
        lookup: Some(Ok(db::LookupWriteResponse {
            outcome: Some(db::lookup_write_response::Outcome::Delete(
                db::DeleteAgentPromptResponse {},
            )),
        })),
        ..Default::default()
    })
    .await;
    let refused = service
        .edit_agent_prompt(Request::new(edit(4, &["content"])))
        .await
        .expect_err("wrong arm");
    assert_eq!(refused.code(), Code::Internal);
    assert_eq!(seen.lock().unwrap().order, vec!["LookupWrite"]);
}

fn create_request() -> api::CreateAgentPromptRequest {
    api::CreateAgentPromptRequest {
        idempotency: key("k1"),
        scope: scope(),
        kind: db::Kind::Pattern as i32,
        name: "review".into(),
        purpose: "mine".into(),
        content: "my version".into(),
        composes: Vec::new(),
    }
}

fn recorded_create() -> db::LookupWriteResponse {
    db::LookupWriteResponse {
        outcome: Some(db::lookup_write_response::Outcome::Create(
            db::CreateAgentPromptResponse {
                meta: Some(common::Meta {
                    id: ID.into(),
                    version: 1,
                    ..Default::default()
                }),
            },
        )),
    }
}

fn org_review() -> Vec<db::AgentPrompt> {
    vec![row(db::Kind::Pattern, "review", Level::Org, 1, "G", &[])]
}

/// D9 on create, name now claimed (a governed sync landed after the first
/// attempt): a lookup HIT forwards the create to the store, whose claim
/// replays an identical payload. THE REPLAY COMES FROM THE STORE, never from
/// the lookup: a create claim stores no caller fingerprint, so the lookup
/// would replay a DIFFERENT payload under the same key too.
#[tokio::test]
async fn a_recorded_create_on_a_claimed_name_is_replayed_by_the_store() {
    let recorded = common::Meta {
        id: ID.into(),
        version: 1,
        ..Default::default()
    };
    let (service, seen) = wire(Script {
        library: org_review(),
        lookup: Some(Ok(recorded_create())),
        create: Some(Ok(db::CreateAgentPromptResponse {
            meta: Some(common::Meta {
                version: 7,
                ..recorded
            }),
        })),
        ..Default::default()
    })
    .await;
    let answer = service
        .create_agent_prompt(Request::new(create_request()))
        .await
        .expect("replayed")
        .into_inner();
    assert_eq!(answer.meta.unwrap().version, 7, "the store's answer");
    let seen = seen.lock().unwrap();
    assert_eq!(
        seen.order,
        vec!["ResolveAgentPrompts", "LookupWrite", "CreateAgentPrompt"]
    );
    assert_eq!(seen.lookup[0].rpc, db::WriteRpc::CreateAgentPrompt as i32);
    assert_eq!(seen.lookup[0].idempotency, key("k1"));
    assert_eq!(seen.lookup[0].caller_fingerprint.len(), 32);
}

/// Same key, a DIFFERENT payload, name claimed: the lookup hits, the create
/// is forwarded, and the store's refusal reaches the caller.
#[tokio::test]
async fn a_same_key_different_payload_reaches_the_store_which_refuses_it() {
    let (service, seen) = wire(Script {
        library: org_review(),
        lookup: Some(Ok(recorded_create())),
        create: Some(Err((Code::InvalidArgument, "different request".into()))),
        ..Default::default()
    })
    .await;
    let refused = service
        .create_agent_prompt(Request::new(create_request()))
        .await
        .expect_err("different request");
    assert_eq!(refused.code(), Code::InvalidArgument);
    assert_eq!(seen.lock().unwrap().create.len(), 1, "the store decided");
}

/// A fresh create on a claimed name: the lookup misses, the create is refused
/// ALREADY_EXISTS, and no create reaches the store.
#[tokio::test]
async fn a_fresh_create_on_a_claimed_name_is_refused_without_a_store_create() {
    let (service, seen) = wire(Script {
        library: org_review(),
        ..Default::default()
    })
    .await;
    let refused = service
        .create_agent_prompt(Request::new(create_request()))
        .await
        .expect_err("claimed");
    assert_eq!(refused.code(), Code::AlreadyExists);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.order, vec!["ResolveAgentPrompts", "LookupWrite"]);
    assert_eq!(seen.create.len(), 0);
}

/// A hit in the wrong arm is a store fault, never a second write.
#[tokio::test]
async fn a_create_hit_in_the_wrong_arm_is_internal() {
    let (service, seen) = wire(Script {
        library: org_review(),
        lookup: Some(Ok(db::LookupWriteResponse {
            outcome: Some(db::lookup_write_response::Outcome::Delete(
                db::DeleteAgentPromptResponse {},
            )),
        })),
        ..Default::default()
    })
    .await;
    let refused = service
        .create_agent_prompt(Request::new(create_request()))
        .await
        .expect_err("wrong arm");
    assert_eq!(refused.code(), Code::Internal);
    assert_eq!(seen.lock().unwrap().create.len(), 0);
}
