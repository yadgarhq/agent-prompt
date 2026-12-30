//! `SyncAgentPrompts`: the caller check, then the relay (seeds SD-AP3).
//!
//! This tier adds no rule of its own to a sync. It admits the seeder as U0
//! (ADR-1886), then hands the request to `agent-prompt-db` field for field and
//! returns the store's answer whole. The store validates the declaration, runs
//! the mass-removal guard and writes; it admits only this service's leaf.

use tonic::Status;
use yadgar_dial::Deadline;

use super::AgentPrompt;
use crate::caller;
use crate::pb::yadgar::agentprompt::v1 as db;
use crate::pb::yadgar::agentpromptapi::v1 as api;

impl AgentPrompt {
    /// The sync as `caller`, the client certificate's common name if one was
    /// verified. The caller check runs before any upstream call.
    pub async fn sync_as(
        &self,
        caller: Option<&str>,
        req: api::SyncAgentPromptsRequest,
        deadline: Deadline,
    ) -> Result<api::SyncAgentPromptsResponse, Status> {
        caller::admit(caller, req.scope.as_ref())?;
        let request = relayed(req);
        let r = deadline
            .call(self.ceiling, tonic::Request::new(request), |r| {
                let mut db = self.db.clone();
                async move { db.sync_agent_prompts(r).await }
            })
            .await
            .map_err(refused)?
            .into_inner();
        Ok(api::SyncAgentPromptsResponse {
            inserted: r.inserted,
            updated: r.updated,
            restored: r.restored,
            removed: r.removed,
            unchanged: r.unchanged,
            declared: r.declared,
        })
    }
}

/// The store half of the request, field for field. Written out whole, with no
/// `..Default::default()`, so a field either package gains fails the build
/// here instead of being dropped in transit.
fn relayed(req: api::SyncAgentPromptsRequest) -> db::SyncAgentPromptsRequest {
    db::SyncAgentPromptsRequest {
        scope: req.scope,
        origin: req.origin,
        prompts: req
            .prompts
            .into_iter()
            .map(|p| db::DeclaredAgentPrompt {
                seed_key: p.seed_key,
                level: p.level,
                team_id: p.team_id,
                kind: p.kind,
                name: p.name,
                purpose: p.purpose,
                content: p.content,
                composes: p.composes,
            })
            .collect(),
        allow_mass_removal: req.allow_mass_removal,
        corpus_digest: req.corpus_digest,
    }
}

/// The store's refusal of a sync, with its code AND its words.
///
/// NOT [`super::passthrough`]. That mapping rewrites FAILED_PRECONDITION as a
/// version mismatch and INVALID_ARGUMENT as a reused idempotency key, and a
/// sync has neither: its FAILED_PRECONDITION is the mass-removal guard
/// (ADR-1706) and its INVALID_ARGUMENT names the bad declaration. The only
/// caller is the seeder, admitted above, and it needs the store's sentence to
/// say which entry to fix. DEADLINE_EXCEEDED arrives already relabelled by
/// `Deadline::call` (ADR-1021).
fn refused(status: Status) -> Status {
    tracing::warn!(
        code = ?status.code(),
        db_message = status.message(),
        "agent-prompt-db refused a sync"
    );
    Status::new(status.code(), status.message().to_string())
}
