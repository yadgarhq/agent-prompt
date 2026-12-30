//! The caller fingerprint (ADR-1051 rule 5): what a keyed `EditAgentPrompt`
//! or `RemoveAgentPrompt` was, as 32 raw SHA-256 bytes.
//!
//! **THE DERIVATION IS task's (`src/fingerprint.rs`), over this module's
//! method paths:** SHA-256 over the fully-qualified gRPC method path as UTF-8,
//! one 0x00 byte, then the prost encoding of the decoded agentpromptapi
//! request with `scope` and `idempotency` absent, and the mask's paths sorted
//! and deduplicated. The mask is never empty here (refused before this runs),
//! so ADR-1052's empty-mask fold never runs.
//!
//! **PURE, AND A COMPATIBILITY SURFACE.** `agent-prompt-db` stores these bytes
//! on the claim and compares them on every same-key retry, so a change to any
//! part of the derivation needs an `agent-prompt-db` migration that NULLs every
//! stored caller fingerprint (a stored NULL replays, as task-db's does).
//! `tests/fingerprint.rs` pins the bytes with known answers computed outside
//! this crate.

use prost::Message;
use sha2::{Digest, Sha256};

use crate::pb::yadgar::agentpromptapi::v1 as api;

/// The method path `CreateAgentPrompt` is served at.
pub const CREATE_AGENT_PROMPT: &str =
    "/yadgar.agentpromptapi.v1.AgentPromptService/CreateAgentPrompt";
/// The method path `EditAgentPrompt` is served at.
pub const EDIT_AGENT_PROMPT: &str = "/yadgar.agentpromptapi.v1.AgentPromptService/EditAgentPrompt";
/// The method path `RemoveAgentPrompt` is served at.
pub const REMOVE_AGENT_PROMPT: &str =
    "/yadgar.agentpromptapi.v1.AgentPromptService/RemoveAgentPrompt";

/// SHA-256 over `path`, one 0x00 byte, then `encoded`.
fn digest(path: &str, encoded: &[u8]) -> Vec<u8> {
    let mut hash = Sha256::new();
    hash.update(path.as_bytes());
    hash.update([0u8]);
    hash.update(encoded);
    hash.finalize().to_vec()
}

/// The `EditAgentPromptRequest` the fingerprint encodes: `scope` and
/// `idempotency` absent, the mask's paths sorted and deduplicated.
pub fn normalised_edit(req: &api::EditAgentPromptRequest) -> api::EditAgentPromptRequest {
    let mut req = req.clone();
    req.scope = None;
    req.idempotency = None;
    req.mask = req.mask.filter(|m| !m.paths.is_empty()).map(|mut m| {
        m.paths.sort();
        m.paths.dedup();
        m
    });
    req
}

/// The `RemoveAgentPromptRequest` the fingerprint encodes: `scope` and
/// `idempotency` absent.
pub fn normalised_remove(req: &api::RemoveAgentPromptRequest) -> api::RemoveAgentPromptRequest {
    api::RemoveAgentPromptRequest {
        scope: None,
        idempotency: None,
        ..req.clone()
    }
}

/// The caller fingerprint of an `EditAgentPrompt`.
pub fn edit_agent_prompt(req: &api::EditAgentPromptRequest) -> Vec<u8> {
    digest(EDIT_AGENT_PROMPT, &normalised_edit(req).encode_to_vec())
}

/// The caller fingerprint of a `RemoveAgentPrompt`.
pub fn remove_agent_prompt(req: &api::RemoveAgentPromptRequest) -> Vec<u8> {
    digest(REMOVE_AGENT_PROMPT, &normalised_remove(req).encode_to_vec())
}

/// The caller fingerprint of a `CreateAgentPrompt`, which only the claim
/// LOOKUP carries: the store requires 32 bytes on a lookup. A create claim
/// stores none, so the lookup compares nothing: it tells "a claim exists",
/// never "the same request".
pub fn create_agent_prompt(req: &api::CreateAgentPromptRequest) -> Vec<u8> {
    let normalised = api::CreateAgentPromptRequest {
        scope: None,
        idempotency: None,
        ..req.clone()
    };
    digest(CREATE_AGENT_PROMPT, &normalised.encode_to_vec())
}
