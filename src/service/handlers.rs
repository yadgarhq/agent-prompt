//! The eight `AgentPromptService` handlers. Each runs under one telemetry
//! `Call` (D67), so every call, success or failure, emits exactly one record.
//! What they call is in the parent module and in `keyed`.

use tonic::{Request, Response, Status};
use yadgar_dial::Deadline;
use yadgar_telemetry::estimator::Class;
use yadgar_telemetry::grpc::status_name;
use yadgar_telemetry::observe::{Call, Outcome};
use yadgar_telemetry::pb::yadgar::telemetry::v1::Kind;

use yadgar_lifecycle::serve_tls::caller_common_name;

use super::{bounds, passthrough, tel_scope, AgentPrompt};
use crate::pb::yadgar::agentprompt::v1 as db;
use crate::pb::yadgar::agentpromptapi::v1 as api;
use crate::pb::yadgar::agentpromptapi::v1::agent_prompt_service_server::AgentPromptService;
use crate::pb::yadgar::common::v1 as common;
use crate::prelude::{self, kind_word, level_word};

/// The service name every record carries.
const SERVICE: &str = "agent-prompt";

/// The scope D67 records for a `SyncAgentPrompts` call, as `agent-prompt-db`
/// records its own.
///
/// The `Call` starts before [`crate::caller::admit`] runs, so a refused call
/// is recorded too. On a refused call every identity field of the `Scope` is
/// a claim nobody verified, and a record carrying it would attribute the
/// refusal to the principal the caller named. So a refused call records
/// `request_id` only: D67's join key, which is not an identity claim.
///
/// ONE FUNCTION DECIDES BOTH: it calls `admit`, which `sync_as` refuses on.
fn recorded_scope(
    caller: Option<&str>,
    scope: Option<&common::Scope>,
) -> yadgar_telemetry::observe::Scope {
    let claimed = tel_scope(scope);
    if crate::caller::admit(caller, scope).is_ok() {
        return claimed;
    }
    yadgar_telemetry::observe::Scope {
        request_id: claimed.request_id,
        ..Default::default()
    }
}

/// The outcome of a call that answers one message.
fn one<T: prost::Message + std::fmt::Debug>(r: &T, rows: u32) -> Outcome {
    Outcome {
        status: "OK",
        payload: format!("{r:?}"),
        encoded_bytes: Some(r.encoded_len() as u64),
        class: Class::Envelope,
        rows,
        ..Default::default()
    }
}

impl AgentPrompt {
    /// The name claim under OR4 (c) (seeds SD-AP3; ADR-1618): a SYSTEM, ORG
    /// or caller-TEAM row owns its kind and name, so a USER create of it is
    /// `ALREADY_EXISTS` naming the governed row, and no create is sent.
    ///
    /// One resolve, as the caller: the store's ladder decides reach, so a
    /// TEAM row of a team the caller is not in never answers here.
    ///
    /// **CLASSIFIED BY `origin`, NEVER BY `level`.** The winner claims the
    /// name only when it is SYSTEM or GOVERNED. A STARTER row sits at
    /// `LEVEL_SYSTEM` too and claims nothing: a create of its name is an
    /// overlay. The caller's own USER row is left to the store's unique key.
    /// Two of the caller's teams holding the name both claim it.
    async fn check_claim(
        &self,
        deadline: Deadline,
        scope: &Option<common::Scope>,
        kind: db::Kind,
        name: &str,
    ) -> Result<(), Status> {
        let resolutions = self
            .resolve(deadline, scope, kind, vec![name.to_string()])
            .await?;
        let kind = kind_word(kind as i32);
        match prelude::answer_for(&resolutions, name)? {
            prelude::Resolved::Winner(w) => {
                let held_by = match common::Origin::try_from(w.origin) {
                    Ok(common::Origin::System) => "system",
                    Ok(common::Origin::Governed) => level_word(w.level),
                    _ => return Ok(()),
                };
                let urn = w.meta.as_ref().map_or("", |m| m.id.as_str());
                Err(Status::already_exists(format!(
                    "{kind} {name} is held by {urn}, a {held_by} prompt, and you may not \
                     create your own under its name; copy it under a new name instead"
                )))
            }
            prelude::Resolved::Ambiguous(mut teams) => {
                teams.sort();
                Err(Status::already_exists(format!(
                    "{kind} {name} is held by teams {}, and you may not create your own \
                     under its name; copy one under a new name instead",
                    teams.join(", ")
                )))
            }
            prelude::Resolved::Missing => Ok(()),
        }
    }
}

#[tonic::async_trait]
impl AgentPromptService for AgentPrompt {
    async fn create_agent_prompt(
        &self,
        request: Request<api::CreateAgentPromptRequest>,
    ) -> Result<Response<api::CreateAgentPromptResponse>, Status> {
        let deadline = Deadline::of(&request);
        let req = request.into_inner();
        let call = Call::start(
            SERVICE,
            "CreateAgentPrompt",
            Kind::Write,
            tel_scope(req.scope.as_ref()),
        );
        call.run(
            async move {
                // Every bound before any upstream call (plan, "Fields").
                bounds::check_key(&req.idempotency)?;
                let kind = bounds::check_kind(req.kind)?;
                bounds::check_name("name", &req.name)?;
                bounds::check_purpose(&req.purpose)?;
                bounds::check_content(&req.content)?;
                bounds::check_composes(kind, &req.composes)?;
                self.check_claim(deadline, &req.scope, kind, &req.name)
                    .await?;
                let request = db::CreateAgentPromptRequest {
                    idempotency: req.idempotency,
                    scope: req.scope,
                    kind: req.kind,
                    name: req.name,
                    purpose: req.purpose,
                    content: req.content,
                    composes: req.composes,
                };
                let created = deadline
                    .call(self.ceiling, tonic::Request::new(request), |r| {
                        let mut db = self.db.clone();
                        async move { db.create_agent_prompt(r).await }
                    })
                    .await
                    .map_err(|e| passthrough(e, "create"))?
                    .into_inner();
                Ok(api::CreateAgentPromptResponse { meta: created.meta })
            },
            |r| one(r, 1),
            status_name,
        )
        .await
        .map(Response::new)
    }

    async fn read_agent_prompt(
        &self,
        request: Request<api::ReadAgentPromptRequest>,
    ) -> Result<Response<api::ReadAgentPromptResponse>, Status> {
        let deadline = Deadline::of(&request);
        let req = request.into_inner();
        let call = Call::start(
            SERVICE,
            "ReadAgentPrompt",
            Kind::Read,
            tel_scope(req.scope.as_ref()),
        );
        call.run(
            async move {
                let prompt = match req.key {
                    Some(api::read_agent_prompt_request::Key::Id(id)) => {
                        self.read_by_id(deadline, req.scope, id, req.version)
                            .await?
                    }
                    Some(api::read_agent_prompt_request::Key::ByName(by_name)) => {
                        if req.version != 0 {
                            return Err(Status::invalid_argument(
                                "version is read with an id only; a read by name resolves the \
                                 current winner",
                            ));
                        }
                        Some(self.read_by_name(deadline, &req.scope, by_name).await?)
                    }
                    None => {
                        return Err(Status::invalid_argument("one of id or by_name is required"))
                    }
                };
                Ok(api::ReadAgentPromptResponse { prompt })
            },
            |r| one(r, 1),
            status_name,
        )
        .await
        .map(Response::new)
    }

    async fn find_agent_prompts(
        &self,
        request: Request<api::FindAgentPromptsRequest>,
    ) -> Result<Response<api::FindAgentPromptsResponse>, Status> {
        let deadline = Deadline::of(&request);
        let req = request.into_inner();
        let call = Call::start(
            SERVICE,
            "FindAgentPrompts",
            Kind::Read,
            tel_scope(req.scope.as_ref()),
        );
        call.run(
            async move {
                // The public API names no level: a listing shows every level
                // in reach (ADR-1681).
                let request = db::ListAgentPromptsRequest {
                    scope: req.scope,
                    kind: req.kind,
                    level: 0,
                    name_prefix: req.name_prefix,
                    page_size: req.page_size,
                    page_token: req.page_token,
                };
                let found = deadline
                    .call(self.ceiling, tonic::Request::new(request), |r| {
                        let mut db = self.db.clone();
                        async move { db.list_agent_prompts(r).await }
                    })
                    .await
                    .map_err(|e| passthrough(e, "find"))?
                    .into_inner();
                Ok(api::FindAgentPromptsResponse {
                    prompts: found.prompts,
                    next_page_token: found.next_page_token,
                })
            },
            |r| one(r, r.prompts.len() as u32),
            status_name,
        )
        .await
        .map(Response::new)
    }

    async fn list_agent_prompt_versions(
        &self,
        request: Request<api::ListAgentPromptVersionsRequest>,
    ) -> Result<Response<api::ListAgentPromptVersionsResponse>, Status> {
        let deadline = Deadline::of(&request);
        let req = request.into_inner();
        let call = Call::start(
            SERVICE,
            "ListAgentPromptVersions",
            Kind::Read,
            tel_scope(req.scope.as_ref()),
        );
        call.run(
            async move {
                let request = db::ListAgentPromptVersionsRequest {
                    scope: req.scope,
                    id: req.id,
                    page_size: req.page_size,
                    page_token: req.page_token,
                };
                let found = deadline
                    .call(self.ceiling, tonic::Request::new(request), |r| {
                        let mut db = self.db.clone();
                        async move { db.list_agent_prompt_versions(r).await }
                    })
                    .await
                    .map_err(|e| passthrough(e, "versions"))?
                    .into_inner();
                Ok(api::ListAgentPromptVersionsResponse {
                    versions: found.versions,
                    next_page_token: found.next_page_token,
                })
            },
            |r| one(r, r.versions.len() as u32),
            status_name,
        )
        .await
        .map(Response::new)
    }

    async fn edit_agent_prompt(
        &self,
        request: Request<api::EditAgentPromptRequest>,
    ) -> Result<Response<api::EditAgentPromptResponse>, Status> {
        let deadline = Deadline::of(&request);
        let req = request.into_inner();
        let call = Call::start(
            SERVICE,
            "EditAgentPrompt",
            Kind::Write,
            tel_scope(req.scope.as_ref()),
        );
        call.run(self.edit(req, deadline), |r| one(r, 1), status_name)
            .await
            .map(Response::new)
    }

    async fn remove_agent_prompt(
        &self,
        request: Request<api::RemoveAgentPromptRequest>,
    ) -> Result<Response<api::RemoveAgentPromptResponse>, Status> {
        let deadline = Deadline::of(&request);
        let req = request.into_inner();
        let call = Call::start(
            SERVICE,
            "RemoveAgentPrompt",
            Kind::Write,
            tel_scope(req.scope.as_ref()),
        );
        call.run(
            self.remove(req, deadline),
            // The response is empty; the call still costs time and is counted.
            |_| Outcome {
                status: "OK",
                rows: 1,
                ..Default::default()
            },
            status_name,
        )
        .await
        .map(Response::new)
    }

    async fn sync_agent_prompts(
        &self,
        request: Request<api::SyncAgentPromptsRequest>,
    ) -> Result<Response<api::SyncAgentPromptsResponse>, Status> {
        // READ BEFORE THE REQUEST IS CONSUMED: the peer chain lives on the
        // request's extensions, and `into_inner` drops them.
        let caller = caller_common_name(&request);
        let deadline = Deadline::of(&request);
        let req = request.into_inner();
        let call = Call::start(
            SERVICE,
            "SyncAgentPrompts",
            Kind::Write,
            recorded_scope(caller.as_deref(), req.scope.as_ref()),
        );
        call.run(
            async move { self.sync_as(caller.as_deref(), req, deadline).await },
            |r| one(r, r.declared),
            status_name,
        )
        .await
        .map(Response::new)
    }

    /// The D67 record of a prelude (ADR-1681): this call's one record, kind
    /// READ. Under AO6 (a) (#1237) it names the requested pattern in
    /// `subject` on every exit, and on success the winner's level word in
    /// `subject_level`. A failure names no level. `Call::run` takes the
    /// `Call` by value, so this handler finishes the call itself, with the
    /// same outcome `run` would give.
    async fn compose_prelude(
        &self,
        request: Request<api::ComposePreludeRequest>,
    ) -> Result<Response<api::ComposePreludeResponse>, Status> {
        let deadline = Deadline::of(&request);
        let req = request.into_inner();
        let mut call = Call::start(
            SERVICE,
            "ComposePrelude",
            Kind::Read,
            tel_scope(req.scope.as_ref()),
        )
        .subject(&req.pattern);
        match self.compose(req, deadline).await {
            Ok(r) => {
                // The pattern is the last part (the proto's order: the
                // contract, the disciplines, then the pattern).
                if let Some(pattern) = r.parts.last() {
                    call.subject_level(level_word(pattern.level));
                }
                call.finish(one(&r, r.parts.len() as u32));
                Ok(Response::new(r))
            }
            Err(e) => {
                call.fail(status_name(&e));
                Err(e)
            }
        }
    }
}
