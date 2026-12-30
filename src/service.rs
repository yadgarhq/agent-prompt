//! `AgentPromptService`. Business rules here; storage over the `-db` API,
//! never directly (D4).
//!
//! The files split as task's do: the eight trait methods are in `handlers`;
//! the keyed writes (edit and remove, ADR-1051) are in `keyed`; the request
//! checks are in `bounds`; the seeder's sync relay is in `sync`; everything
//! they call is here.

use tonic::Status;
use yadgar_dial::Deadline;

use crate::pb::yadgar::agentprompt::v1 as db;
use crate::pb::yadgar::agentprompt::v1::agent_prompt_db_service_client::AgentPromptDbServiceClient;
use crate::pb::yadgar::agentpromptapi::v1 as api;
use crate::pb::yadgar::common::v1 as common;
use crate::prelude;

mod bounds;
mod handlers;
mod keyed;
mod sync;

/// Copy the scope fields a record needs, before the request is consumed. An
/// absent scope yields empty strings: telemetry must never be the thing that
/// fails a request (D67).
fn tel_scope(scope: Option<&common::Scope>) -> yadgar_telemetry::observe::Scope {
    yadgar_telemetry::observe::Scope {
        request_id: scope.map(|s| s.request_id.clone()).unwrap_or_default(),
        instance_id: scope.map(|s| s.instance_id.clone()).unwrap_or_default(),
        user_id: scope.map(|s| s.user_id.clone()).unwrap_or_default(),
        project_id: scope.map(|s| s.project_id.clone()).unwrap_or_default(),
    }
}

#[derive(Clone)]
pub struct AgentPrompt {
    db: AgentPromptDbServiceClient<tonic::transport::Channel>,
    /// The `-db` request timeout the channel was dialled with (ADR-1019): the
    /// CEILING on every `-db` call. The effective bound is the smaller of this
    /// and what the caller's own deadline has left.
    ceiling: std::time::Duration,
}

impl AgentPrompt {
    pub fn new(channel: tonic::transport::Channel, ceiling: std::time::Duration) -> Self {
        Self {
            db: AgentPromptDbServiceClient::new(channel),
            ceiling,
        }
    }

    /// One `ResolveAgentPrompts(kind, names)` under the caller's deadline.
    async fn resolve(
        &self,
        deadline: Deadline,
        scope: &Option<common::Scope>,
        kind: db::Kind,
        names: Vec<String>,
    ) -> Result<Vec<db::Resolution>, Status> {
        Ok(deadline
            .call(
                self.ceiling,
                tonic::Request::new(db::ResolveAgentPromptsRequest {
                    scope: scope.clone(),
                    kind: kind as i32,
                    names,
                }),
                |r| {
                    let mut db = self.db.clone();
                    async move { db.resolve_agent_prompts(r).await }
                },
            )
            .await
            .map_err(|e| passthrough(e, "resolve"))?
            .into_inner()
            .resolutions)
    }

    /// `ReadAgentPrompt` by name: one resolve, and the winner whole.
    async fn read_by_name(
        &self,
        deadline: Deadline,
        scope: &Option<common::Scope>,
        by_name: api::ByName,
    ) -> Result<db::AgentPrompt, Status> {
        let kind = bounds::check_kind(by_name.kind)?;
        bounds::check_name("name", &by_name.name)?;
        let resolutions = self
            .resolve(deadline, scope, kind, vec![by_name.name.clone()])
            .await?;
        match prelude::answer_for(&resolutions, &by_name.name)? {
            prelude::Resolved::Winner(prompt) => Ok(*prompt),
            prelude::Resolved::Missing => {
                Err(prelude::unresolved_name(by_name.kind, &by_name.name))
            }
            prelude::Resolved::Ambiguous(teams) => {
                Err(prelude::ambiguous_level(&by_name.name, &teams))
            }
        }
    }

    /// `ReadAgentPrompt` by id: the current row, or the version asked for.
    async fn read_by_id(
        &self,
        deadline: Deadline,
        scope: Option<common::Scope>,
        id: String,
        version: u64,
    ) -> Result<Option<db::AgentPrompt>, Status> {
        bounds::check_id(&id)?;
        if version == 0 {
            let request = db::GetAgentPromptRequest { scope, id };
            return deadline
                .call(self.ceiling, tonic::Request::new(request), |r| {
                    let mut db = self.db.clone();
                    async move { db.get_agent_prompt(r).await }
                })
                .await
                .map(|r| r.into_inner().prompt)
                .map_err(|e| passthrough(e, "read"));
        }
        let request = db::GetAgentPromptVersionRequest { scope, id, version };
        deadline
            .call(self.ceiling, tonic::Request::new(request), |r| {
                let mut db = self.db.clone();
                async move { db.get_agent_prompt_version(r).await }
            })
            .await
            .map(|r| r.into_inner().prompt)
            .map_err(|e| passthrough(e, "read-version"))
    }

    /// `ComposePrelude` (plan, steps 1-6): the request checks, the pattern,
    /// then the contract and the composed disciplines in one call, then the
    /// text. No write happens on this path.
    async fn compose(
        &self,
        req: api::ComposePreludeRequest,
        deadline: Deadline,
    ) -> Result<api::ComposePreludeResponse, Status> {
        if req.pattern.is_empty() {
            return Err(Status::invalid_argument(
                "pattern is required; the contract alone is ReadAgentPrompt(by_name \
                 {DISCIPLINE, \"contract\"})",
            ));
        }
        bounds::check_name("pattern", &req.pattern)?;
        prelude::check_topic(&req.task_topic)?;

        let first = self
            .resolve(
                deadline,
                &req.scope,
                db::Kind::Pattern,
                vec![req.pattern.clone()],
            )
            .await?;
        let pattern = prelude::pattern_of(&first, &req.pattern)?;

        let names = prelude::discipline_names(&pattern.composes);
        let second = self
            .resolve(deadline, &req.scope, db::Kind::Discipline, names.clone())
            .await?;
        let disciplines = prelude::disciplines_of(&second, &names, &req.pattern)?;
        Ok(prelude::render(&disciplines, &pattern, &req.task_topic))
    }
}

/// A `-db` failure is passed through with its CODE intact but not its
/// message, as task's `passthrough` does: the code is the caller's contract,
/// and the store's words are not. The message is logged, under `db_message`.
///
/// ONE EXCEPTION: `ALREADY_EXISTS` keeps the store's text, which names the URN
/// that holds the name. That naming is D48's deliberate exception, and the
/// plan's failure table promises it to the caller.
fn passthrough(status: Status, op: &str) -> Status {
    tracing::warn!(
        op,
        code = ?status.code(),
        db_message = status.message(),
        "agent-prompt-db returned an error"
    );
    match status.code() {
        tonic::Code::NotFound => Status::not_found("no such agent prompt in this scope"),
        tonic::Code::AlreadyExists => Status::already_exists(status.message().to_string()),
        // As task's: the advice is conditional on what the caller can observe.
        tonic::Code::FailedPrecondition => Status::failed_precondition(
            "a version mismatch, no such agent prompt in this scope, or a prompt you may read \
             but not modify. Re-read: if the version has moved, retry with the new one. If the \
             read returns the same version, or returns nothing, retrying will fail identically.",
        ),
        tonic::Code::InvalidArgument => Status::invalid_argument(
            "the agent-prompt store refused the request: an idempotency key reused for another \
             request or another write, or a field outside its bound",
        ),
        tonic::Code::Aborted => Status::aborted("the write raced another one — retry"),
        tonic::Code::Unavailable => {
            Status::unavailable("the agent-prompt store could not be reached in time — retry")
        }
        // ADR-1019: the caller's own deadline ran out on the `-db` hop.
        tonic::Code::DeadlineExceeded => {
            Status::deadline_exceeded("the agent-prompt store did not answer in time")
        }
        _ => Status::internal("the agent-prompt store is unavailable"),
    }
}

/// A write the store refused, mapped as [`passthrough`] maps it, with one
/// exception: VERSION_MISMATCH (ADR-1042 rule 10, as task's
/// `version_refused`).
///
/// **THE TOKEN FOLLOWS THE STORE'S REFUSAL, NEVER PRECEDES IT.** It is added
/// only when the store refused with FAILED_PRECONDITION AND this service's own
/// read showed a version other than `expect_version`. A check ahead of the
/// store would refuse a same-key retry the store replays (D9). With no read to
/// compare (`read_version` is `None`), the refusal stays untokened.
fn version_refused(
    status: Status,
    op: &str,
    noun: &str,
    read_version: Option<u64>,
    expect_version: u64,
) -> Status {
    let mapped = passthrough(status, op);
    let Some(read_version) = read_version else {
        return mapped;
    };
    if mapped.code() != tonic::Code::FailedPrecondition || read_version == expect_version {
        return mapped;
    }
    Status::failed_precondition(format!(
        "VERSION_MISMATCH: the agent prompt was at version {read_version} when read, not the \
         expect_version {expect_version} this {noun} names; nothing was written. Re-read the \
         agent prompt and retry with the version you then see"
    ))
}
