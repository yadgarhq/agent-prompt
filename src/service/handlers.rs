//! The seven `AgentPromptService` handlers. Each runs under one telemetry
//! `Call` (D67), so every call, success or failure, emits exactly one record.
//! What they call is in the parent module and in `keyed`.

use tonic::{Request, Response, Status};
use yadgar_dial::Deadline;
use yadgar_telemetry::estimator::Class;
use yadgar_telemetry::grpc::status_name;
use yadgar_telemetry::observe::{Call, Outcome};
use yadgar_telemetry::pb::yadgar::telemetry::v1::Kind;

use super::{bounds, passthrough, tel_scope, AgentPrompt};
use crate::pb::yadgar::agentprompt::v1 as db;
use crate::pb::yadgar::agentpromptapi::v1 as api;
use crate::pb::yadgar::agentpromptapi::v1::agent_prompt_service_server::AgentPromptService;
use crate::prelude::level_word;

/// The service name every record carries.
const SERVICE: &str = "agent-prompt";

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
