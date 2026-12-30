//! The caller fingerprint, pinned with known answers (plan, AP5 criterion 22;
//! ADR-1051 rule 5).
//!
//! The hex below was computed OUTSIDE this crate, so a change to the
//! derivation turns these tests red:
//!
//! ```text
//! printf 'id: "yadgar:agent-prompt:0190-a"\nexpect_version: 4\n\
//! mask { paths: "content" paths: "purpose" }\ncontent: "c"\npurpose: "p"\n' \
//!   | protoc --encode=yadgar.agentpromptapi.v1.EditAgentPromptRequest -Iproto \
//!     proto/yadgar/agentpromptapi/v1/agentpromptapi.proto > edit.bin
//! (printf '/yadgar.agentpromptapi.v1.AgentPromptService/EditAgentPrompt\0'; \
//!   cat edit.bin) | sha256sum
//! ```
//!
//! and the same for `RemoveAgentPromptRequest` with `id` and
//! `expect_version: 4` under `.../RemoveAgentPrompt`. libprotoc 36.2 at proto
//! v11.0.0.

use prost_types::FieldMask;
use yadgar_agent_prompt::fingerprint;
use yadgar_agent_prompt::pb::yadgar::agentpromptapi::v1 as api;
use yadgar_agent_prompt::pb::yadgar::common::v1 as common;

const EDIT_KNOWN: &str = "67c6bbe47fc5cc11dfd43af0dd25e58ee21ee732f9d7728215f263df817255d2";
const REMOVE_KNOWN: &str = "ea02971acc3cd21baf1b020dd8fdcbcc47e588b111e1ec1b56e2d6b257967fd1";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn edit(paths: &[&str]) -> api::EditAgentPromptRequest {
    api::EditAgentPromptRequest {
        idempotency: Some(common::Idempotency { key: "k1".into() }),
        scope: Some(common::Scope {
            user_id: "yadgar:user:u1".into(),
            project_id: "yadgar:project:p1".into(),
            ..Default::default()
        }),
        id: "yadgar:agent-prompt:0190-a".into(),
        expect_version: 4,
        mask: Some(FieldMask {
            paths: paths.iter().map(|s| s.to_string()).collect(),
        }),
        content: "c".into(),
        purpose: "p".into(),
        composes: Vec::new(),
    }
}

#[test]
fn the_edit_fingerprint_is_the_known_answer() {
    assert_eq!(
        hex(&fingerprint::edit_agent_prompt(&edit(&[
            "content", "purpose"
        ]))),
        EDIT_KNOWN
    );
}

#[test]
fn the_mask_order_does_not_change_the_fingerprint() {
    assert_eq!(
        hex(&fingerprint::edit_agent_prompt(&edit(&[
            "purpose", "content"
        ]))),
        EDIT_KNOWN
    );
    assert_eq!(
        hex(&fingerprint::edit_agent_prompt(&edit(&[
            "purpose", "content", "purpose"
        ]))),
        EDIT_KNOWN,
        "a repeated path counts once"
    );
}

#[test]
fn scope_and_key_are_outside_the_fingerprint() {
    let mut other = edit(&["content", "purpose"]);
    other.scope = None;
    other.idempotency = Some(common::Idempotency { key: "k2".into() });
    assert_eq!(hex(&fingerprint::edit_agent_prompt(&other)), EDIT_KNOWN);
}

#[test]
fn a_different_field_changes_the_fingerprint() {
    let mut other = edit(&["content", "purpose"]);
    other.content = "c2".into();
    assert_ne!(hex(&fingerprint::edit_agent_prompt(&other)), EDIT_KNOWN);
}

#[test]
fn the_remove_fingerprint_is_the_known_answer() {
    let request = api::RemoveAgentPromptRequest {
        idempotency: Some(common::Idempotency { key: "k1".into() }),
        scope: None,
        id: "yadgar:agent-prompt:0190-a".into(),
        expect_version: 4,
    };
    assert_eq!(
        hex(&fingerprint::remove_agent_prompt(&request)),
        REMOVE_KNOWN
    );
}

/// The create lookup's fingerprint is 32 bytes and ignores `scope` and
/// `idempotency`, as the edit and remove ones do.
#[test]
fn a_create_fingerprint_is_32_bytes_over_the_payload_only() {
    use yadgar_agent_prompt::pb::yadgar::agentpromptapi::v1::CreateAgentPromptRequest;
    let a = CreateAgentPromptRequest {
        name: "review".into(),
        content: "c".into(),
        ..Default::default()
    };
    let mut b = a.clone();
    b.idempotency = Some(Default::default());
    assert_eq!(fingerprint::create_agent_prompt(&a).len(), 32);
    assert_eq!(
        fingerprint::create_agent_prompt(&a),
        fingerprint::create_agent_prompt(&b)
    );
    b.content = "d".into();
    assert_ne!(
        fingerprint::create_agent_prompt(&a),
        fingerprint::create_agent_prompt(&b)
    );
}
