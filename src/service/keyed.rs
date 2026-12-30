//! Edit and remove: the keyed lookup (ADR-1051), the read, and the CAS write
//! (plan, "Edit and remove"), in task's order (`src/service/keyed.rs`).
//!
//! **WHY THE LOOKUP RUNS BEFORE THE READ.** A same-key retry whose first
//! attempt was applied can fail the read (the prompt was removed), or build a
//! different store payload, before `agent-prompt-db` ever sees the key. D9
//! says a repeated key is a replay. So edit and remove ask the claim ledger
//! first, after their request-only checks and before anything else.
//!
//! **EVERY WRITE HERE HAS A KEY.** Unlike task, this service refuses an empty
//! key before any call (`bounds::check_key`), so the lookup always runs.
//!
//! A LOOKUP FAILURE FAILS THE CALL through [`passthrough`]. There is no
//! fallback to the unlooked-up path: a store outage must stay visible.

use tonic::Status;
use yadgar_dial::Deadline;

use super::{bounds, passthrough, version_refused, AgentPrompt};
use crate::fingerprint;
use crate::pb::yadgar::agentprompt::v1 as db;
use crate::pb::yadgar::agentprompt::v1::lookup_write_response::Outcome;
use crate::pb::yadgar::agentpromptapi::v1 as api;
use crate::pb::yadgar::common::v1 as common;

/// What a keyed write does next.
pub(super) enum Lookup {
    /// The key is claimed: the outcome the first attempt recorded, returned
    /// with no read and no write. Boxed: the miss is the common path.
    Hit(Box<Outcome>),
    /// The key is not claimed: the caller fingerprint the write carries, the
    /// same 32 bytes the lookup sent.
    Miss(Vec<u8>),
}

impl AgentPrompt {
    /// Ask the claim ledger whether this key already holds an outcome.
    async fn look_up(
        &self,
        deadline: Deadline,
        scope: &Option<common::Scope>,
        idempotency: &Option<common::Idempotency>,
        rpc: db::WriteRpc,
        caller_fingerprint: Vec<u8>,
    ) -> Result<Lookup, Status> {
        let found = deadline
            .call(
                self.ceiling,
                tonic::Request::new(db::LookupWriteRequest {
                    scope: scope.clone(),
                    idempotency: idempotency.clone(),
                    rpc: rpc as i32,
                    caller_fingerprint: caller_fingerprint.clone(),
                }),
                |r| {
                    let mut db = self.db.clone();
                    async move { db.lookup_write(r).await }
                },
            )
            .await
            .map_err(|e| passthrough(e, "lookup"))?
            .into_inner();
        Ok(match found.outcome {
            Some(outcome) => Lookup::Hit(Box::new(outcome)),
            None => Lookup::Miss(caller_fingerprint),
        })
    }

    /// The current row, under the caller's reach.
    async fn get(
        &self,
        deadline: Deadline,
        scope: &Option<common::Scope>,
        id: &str,
    ) -> Result<tonic::Response<db::GetAgentPromptResponse>, Status> {
        deadline
            .call(
                self.ceiling,
                tonic::Request::new(db::GetAgentPromptRequest {
                    scope: scope.clone(),
                    id: id.to_string(),
                }),
                |r| {
                    let mut db = self.db.clone();
                    async move { db.get_agent_prompt(r).await }
                },
            )
            .await
    }

    /// `EditAgentPrompt`: request checks; the caller fingerprint; the lookup;
    /// the read, whose NOT_FOUND passes through; the CAS write, which carries
    /// the caller's `expect_version`, never the version just read (task's
    /// `write_transition` records why).
    pub(super) async fn edit(
        &self,
        req: api::EditAgentPromptRequest,
        deadline: Deadline,
    ) -> Result<api::EditAgentPromptResponse, Status> {
        bounds::check_key(&req.idempotency)?;
        bounds::check_id(&req.id)?;
        let paths = bounds::edit_paths(req.mask.as_ref())?;
        let writes = |path: &str| paths.iter().any(|p| p == path);
        if writes("purpose") {
            bounds::check_purpose(&req.purpose)?;
        }
        if writes("content") {
            bounds::check_content(&req.content)?;
        }
        if writes("composes") {
            bounds::check_composes(db::Kind::Pattern, &req.composes)?;
        }

        let caller_fingerprint = match self
            .look_up(
                deadline,
                &req.scope,
                &req.idempotency,
                db::WriteRpc::UpdateAgentPrompt,
                fingerprint::edit_agent_prompt(&req),
            )
            .await?
        {
            Lookup::Hit(outcome) => {
                let recorded = replayed_update(outcome)?;
                return Ok(api::EditAgentPromptResponse {
                    meta: recorded.meta,
                });
            }
            Lookup::Miss(caller_fingerprint) => caller_fingerprint,
        };

        let current = self
            .get(deadline, &req.scope, &req.id)
            .await
            .map_err(|e| passthrough(e, "edit-read"))?
            .into_inner()
            .prompt
            .ok_or_else(|| Status::not_found("no such agent prompt in this scope"))?;
        seeded_read_only(&current)?;
        // A DISCIPLINE composes nothing: refused here, where the read has
        // told this service the kind, rather than by the store's backstop.
        if writes("composes") && !req.composes.is_empty() {
            bounds::check_composes(bounds::check_kind(current.kind)?, &req.composes)?;
        }

        let read_version = current.meta.as_ref().map_or(0, |m| m.version);
        let expect_version = req.expect_version;
        let request = db::UpdateAgentPromptRequest {
            idempotency: req.idempotency,
            scope: req.scope,
            id: req.id,
            expect_version: req.expect_version,
            mask: Some(prost_types::FieldMask { paths }),
            purpose: req.purpose,
            content: req.content,
            composes: req.composes,
            caller_fingerprint,
        };
        let updated = deadline
            .call(self.ceiling, tonic::Request::new(request), |r| {
                let mut db = self.db.clone();
                async move { db.update_agent_prompt(r).await }
            })
            .await
            .map_err(|e| version_refused(e, "edit", "edit", Some(read_version), expect_version))?
            .into_inner();
        Ok(api::EditAgentPromptResponse { meta: updated.meta })
    }

    /// `RemoveAgentPrompt`: request checks; the lookup (a hit replays the
    /// recorded delete); the pre-write read that supplies VERSION_MISMATCH
    /// (ADR-1050), whose NOT_FOUND does not refuse; the delete.
    pub(super) async fn remove(
        &self,
        req: api::RemoveAgentPromptRequest,
        deadline: Deadline,
    ) -> Result<api::RemoveAgentPromptResponse, Status> {
        bounds::check_key(&req.idempotency)?;
        bounds::check_id(&req.id)?;
        let caller_fingerprint = match self
            .look_up(
                deadline,
                &req.scope,
                &req.idempotency,
                db::WriteRpc::DeleteAgentPrompt,
                fingerprint::remove_agent_prompt(&req),
            )
            .await?
        {
            Lookup::Hit(outcome) => {
                replayed_delete(outcome)?;
                return Ok(api::RemoveAgentPromptResponse {});
            }
            Lookup::Miss(caller_fingerprint) => caller_fingerprint,
        };
        let current = self.remove_read(deadline, &req.scope, &req.id).await?;
        if let Some(current) = &current {
            seeded_read_only(current)?;
        }
        let read_version = current.map(|p| p.meta.map_or(0, |m| m.version));
        let expect_version = req.expect_version;
        let request = db::DeleteAgentPromptRequest {
            idempotency: req.idempotency,
            scope: req.scope,
            id: req.id,
            expect_version: req.expect_version,
            caller_fingerprint,
        };
        deadline
            .call(self.ceiling, tonic::Request::new(request), |r| {
                let mut db = self.db.clone();
                async move { db.delete_agent_prompt(r).await }
            })
            .await
            .map_err(|e| version_refused(e, "remove", "removal", read_version, expect_version))?;
        Ok(api::RemoveAgentPromptResponse {})
    }

    /// The remove's pre-write read (task's `remove_read`, ADR-1050): the row
    /// it saw, whose version supplies VERSION_MISMATCH and whose origin
    /// supplies SEEDED_READ_ONLY, or `None` when the prompt is not there to
    /// read. A NOT_FOUND goes on to the store, which decides.
    async fn remove_read(
        &self,
        deadline: Deadline,
        scope: &Option<common::Scope>,
        id: &str,
    ) -> Result<Option<db::AgentPrompt>, Status> {
        match self.get(deadline, scope, id).await {
            Ok(got) => Ok(got.into_inner().prompt),
            Err(e) if e.code() == tonic::Code::NotFound => Ok(None),
            Err(e) => Err(passthrough(e, "remove-read")),
        }
    }
}

/// `FAILED_PRECONDITION` `SEEDED_READ_ONLY:` for a live write to a seeded row
/// (seeds SD-AP3; ADR-1618, ADR-1625), with the advice for its origin.
///
/// **CLASSIFIED BY `origin`, NEVER BY `level`.** A STARTER row and a SYSTEM
/// row both sit at `LEVEL_SYSTEM`, and only the first may be overlaid. A row
/// written by the runtime API is ORIGIN_USER and passes; so does
/// ORIGIN_UNSPECIFIED, which only a store from before SD-AP2 answers, and
/// whose CAS refuses a seeded row on its own. An origin this build does not
/// know is refused: failing closed costs a user one copy.
///
/// It runs AFTER the keyed lookup, so a same-key retry still replays (D9).
fn seeded_read_only(prompt: &db::AgentPrompt) -> Result<(), Status> {
    let advice = match common::Origin::try_from(prompt.origin) {
        Ok(common::Origin::User | common::Origin::Unspecified) => return Ok(()),
        Ok(common::Origin::Governed) => "is governed content; change it by a pull request to \
                                         the organisation's Argo CD repository"
            .to_string(),
        Ok(common::Origin::System) => {
            "is system content; copy it under a new name to change it".to_string()
        }
        Ok(common::Origin::Starter) => format!(
            "is starter content; create your own item named {} to overlay it, or copy it \
             under a new name",
            prompt.name
        ),
        Err(_) => "is seeded content; copy it under a new name to change it".to_string(),
    };
    let id = prompt.meta.as_ref().map_or("", |m| m.id.as_str());
    Err(Status::failed_precondition(format!(
        "SEEDED_READ_ONLY: {id} {advice}"
    )))
}

/// A hit in the arm the lookup did not ask for. The store sets the arm that
/// matches the request's `rpc`, so this is a store fault. It is NEVER a miss:
/// that would write a second time under a key the store says it holds.
fn wrong_arm(rpc: &str) -> Status {
    tracing::error!(
        rpc,
        "agent-prompt-db answered a lookup with another write's outcome"
    );
    Status::internal("the agent-prompt store replayed an outcome for another write")
}

fn replayed_update(outcome: Box<Outcome>) -> Result<db::UpdateAgentPromptResponse, Status> {
    match *outcome {
        Outcome::Update(recorded) => Ok(recorded),
        _ => Err(wrong_arm("UpdateAgentPrompt")),
    }
}

fn replayed_delete(outcome: Box<Outcome>) -> Result<db::DeleteAgentPromptResponse, Status> {
    match *outcome {
        Outcome::Delete(recorded) => Ok(recorded),
        _ => Err(wrong_arm("DeleteAgentPrompt")),
    }
}
