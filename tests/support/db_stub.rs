//! `DbStub`: an in-process `AgentPromptDbService` on loopback that records
//! every call (plan, AP5). `agent-prompt-db`'s own suite tests the SQL and the
//! ladder. What `agent-prompt` is held to is what it SENDS and what it does
//! with the ANSWER, so the stub records every request and answers as scripted.
//!
//! `ResolveAgentPrompts` answers from `library` and `ambiguous`: a name the
//! script holds for that kind is its winner or its `ambiguous_teams`, and any
//! other name is `missing`. Every other RPC answers its scripted outcome, or
//! its default response when the script holds none.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use sha2::{Digest, Sha256};
use tonic::{Code, Request, Response, Status};
use yadgar_agent_prompt::pb::yadgar::agentprompt::v1 as db;
use yadgar_agent_prompt::pb::yadgar::agentprompt::v1::agent_prompt_db_service_server::{
    AgentPromptDbService, AgentPromptDbServiceServer,
};
use yadgar_agent_prompt::pb::yadgar::agentpromptapi::v1::agent_prompt_service_client::AgentPromptServiceClient;
use yadgar_agent_prompt::pb::yadgar::agentpromptapi::v1::agent_prompt_service_server::AgentPromptServiceServer;
use yadgar_agent_prompt::pb::yadgar::common::v1 as common;
use yadgar_agent_prompt::service::AgentPrompt;

/// A scripted outcome: an answer, or a status with its code and message.
pub type Canned<T> = Result<T, (Code, String)>;

/// Every request the stub received, per RPC, in arrival order.
#[derive(Default)]
pub struct Seen {
    pub create: Vec<db::CreateAgentPromptRequest>,
    pub get: Vec<db::GetAgentPromptRequest>,
    pub resolve: Vec<db::ResolveAgentPromptsRequest>,
    pub list: Vec<db::ListAgentPromptsRequest>,
    pub update: Vec<db::UpdateAgentPromptRequest>,
    pub delete: Vec<db::DeleteAgentPromptRequest>,
    pub versions: Vec<db::ListAgentPromptVersionsRequest>,
    pub get_version: Vec<db::GetAgentPromptVersionRequest>,
    pub lookup: Vec<db::LookupWriteRequest>,
    pub sync: Vec<db::SyncAgentPromptsRequest>,
    /// The RPC name of every call, in arrival order.
    pub order: Vec<&'static str>,
}

impl Seen {
    /// How many calls reached the stub, over every RPC.
    pub fn calls(&self) -> usize {
        self.order.len()
    }

    /// How many write RPCs (create, update, delete) reached the stub.
    pub fn writes(&self) -> usize {
        self.create.len() + self.update.len() + self.delete.len()
    }
}

#[derive(Default, Clone)]
pub struct Script {
    /// The rows `ResolveAgentPrompts` finds: each wins for its kind and name.
    pub library: Vec<db::AgentPrompt>,
    /// `(kind, name, team_ids)`: the name resolves to `ambiguous_teams`.
    pub ambiguous: Vec<(db::Kind, String, Vec<String>)>,
    pub create: Option<Canned<db::CreateAgentPromptResponse>>,
    pub get: Option<Canned<db::GetAgentPromptResponse>>,
    pub list: Option<Canned<db::ListAgentPromptsResponse>>,
    pub update: Option<Canned<db::UpdateAgentPromptResponse>>,
    pub delete: Option<Canned<db::DeleteAgentPromptResponse>>,
    pub versions: Option<Canned<db::ListAgentPromptVersionsResponse>>,
    pub get_version: Option<Canned<db::GetAgentPromptVersionResponse>>,
    pub lookup: Option<Canned<db::LookupWriteResponse>>,
    pub sync: Option<Canned<db::SyncAgentPromptsResponse>>,
    /// Wait this long before answering any call.
    pub delay: Option<Duration>,
}

pub struct DbStub {
    script: Script,
    seen: Arc<Mutex<Seen>>,
}

impl DbStub {
    async fn arrive(&self, rpc: &'static str) {
        self.seen.lock().unwrap().order.push(rpc);
        if let Some(delay) = self.script.delay {
            tokio::time::sleep(delay).await;
        }
    }

    fn resolution(&self, kind: i32, name: &str) -> db::Resolution {
        use db::resolution::Outcome;
        let winner = self
            .script
            .library
            .iter()
            .find(|p| p.kind == kind && p.name == name);
        let ambiguous = self
            .script
            .ambiguous
            .iter()
            .find(|(k, n, _)| *k as i32 == kind && n == name);
        let outcome = match (winner, ambiguous) {
            (_, Some((_, _, teams))) => Outcome::AmbiguousTeams(db::AmbiguousTeams {
                team_ids: teams.clone(),
            }),
            (Some(p), None) => Outcome::Winner(p.clone()),
            (None, None) => Outcome::Missing(true),
        };
        db::Resolution {
            name: name.to_string(),
            outcome: Some(outcome),
        }
    }
}

fn answer<T: Clone + Default>(canned: &Option<Canned<T>>) -> Result<Response<T>, Status> {
    match canned {
        Some(Ok(value)) => Ok(Response::new(value.clone())),
        Some(Err((code, message))) => Err(Status::new(*code, message.clone())),
        None => Ok(Response::new(T::default())),
    }
}

#[tonic::async_trait]
impl AgentPromptDbService for DbStub {
    async fn create_agent_prompt(
        &self,
        request: Request<db::CreateAgentPromptRequest>,
    ) -> Result<Response<db::CreateAgentPromptResponse>, Status> {
        self.arrive("CreateAgentPrompt").await;
        self.seen.lock().unwrap().create.push(request.into_inner());
        answer(&self.script.create)
    }

    async fn get_agent_prompt(
        &self,
        request: Request<db::GetAgentPromptRequest>,
    ) -> Result<Response<db::GetAgentPromptResponse>, Status> {
        self.arrive("GetAgentPrompt").await;
        self.seen.lock().unwrap().get.push(request.into_inner());
        answer(&self.script.get)
    }

    async fn resolve_agent_prompts(
        &self,
        request: Request<db::ResolveAgentPromptsRequest>,
    ) -> Result<Response<db::ResolveAgentPromptsResponse>, Status> {
        self.arrive("ResolveAgentPrompts").await;
        let req = request.into_inner();
        let resolutions = req
            .names
            .iter()
            .map(|n| self.resolution(req.kind, n))
            .collect();
        self.seen.lock().unwrap().resolve.push(req);
        Ok(Response::new(db::ResolveAgentPromptsResponse {
            resolutions,
        }))
    }

    async fn list_agent_prompts(
        &self,
        request: Request<db::ListAgentPromptsRequest>,
    ) -> Result<Response<db::ListAgentPromptsResponse>, Status> {
        self.arrive("ListAgentPrompts").await;
        self.seen.lock().unwrap().list.push(request.into_inner());
        answer(&self.script.list)
    }

    async fn update_agent_prompt(
        &self,
        request: Request<db::UpdateAgentPromptRequest>,
    ) -> Result<Response<db::UpdateAgentPromptResponse>, Status> {
        self.arrive("UpdateAgentPrompt").await;
        self.seen.lock().unwrap().update.push(request.into_inner());
        answer(&self.script.update)
    }

    async fn delete_agent_prompt(
        &self,
        request: Request<db::DeleteAgentPromptRequest>,
    ) -> Result<Response<db::DeleteAgentPromptResponse>, Status> {
        self.arrive("DeleteAgentPrompt").await;
        self.seen.lock().unwrap().delete.push(request.into_inner());
        answer(&self.script.delete)
    }

    async fn list_agent_prompt_versions(
        &self,
        request: Request<db::ListAgentPromptVersionsRequest>,
    ) -> Result<Response<db::ListAgentPromptVersionsResponse>, Status> {
        self.arrive("ListAgentPromptVersions").await;
        self.seen
            .lock()
            .unwrap()
            .versions
            .push(request.into_inner());
        answer(&self.script.versions)
    }

    async fn get_agent_prompt_version(
        &self,
        request: Request<db::GetAgentPromptVersionRequest>,
    ) -> Result<Response<db::GetAgentPromptVersionResponse>, Status> {
        self.arrive("GetAgentPromptVersion").await;
        self.seen
            .lock()
            .unwrap()
            .get_version
            .push(request.into_inner());
        answer(&self.script.get_version)
    }

    async fn lookup_write(
        &self,
        request: Request<db::LookupWriteRequest>,
    ) -> Result<Response<db::LookupWriteResponse>, Status> {
        self.arrive("LookupWrite").await;
        self.seen.lock().unwrap().lookup.push(request.into_inner());
        answer(&self.script.lookup)
    }

    async fn sync_agent_prompts(
        &self,
        request: Request<db::SyncAgentPromptsRequest>,
    ) -> Result<Response<db::SyncAgentPromptsResponse>, Status> {
        self.arrive("SyncAgentPrompts").await;
        self.seen.lock().unwrap().sync.push(request.into_inner());
        answer(&self.script.sync)
    }
}

/// Serve a `DbStub` on loopback and return its port and its record.
///
/// Bind FIRST, then serve the bound listener: picking a port and reopening it
/// leaves a window in which something else takes it.
pub async fn serve(script: Script) -> (u16, Arc<Mutex<Seen>>) {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let stub = DbStub {
        script,
        seen: seen.clone(),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a loopback port");
    let port = listener.local_addr().expect("the bound address").port();
    tokio::spawn(async move {
        let _ = tonic::transport::Server::builder()
            .add_service(AgentPromptDbServiceServer::new(stub))
            .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener))
            .await;
    });
    (port, seen)
}

/// An `AgentPrompt` wired to a `DbStub` through the same `upstream::connect`
/// the binary dials with, cleartext, with the chart's default 14 s ceiling.
pub async fn wire(script: Script) -> (AgentPrompt, Arc<Mutex<Seen>>) {
    let (port, seen) = serve(script).await;
    let ceiling = Duration::from_secs(14);
    let channel = yadgar_agent_prompt::upstream::connect("127.0.0.1", port, None, ceiling)
        .await
        .expect("a cleartext loopback dial is a valid configuration");
    (AgentPrompt::new(channel, ceiling), seen)
}

/// Serve `agent-prompt` itself on loopback, wired to a `DbStub`, and dial it,
/// so a caller's `grpc-timeout` reaches the handler as a real header.
pub async fn client(
    script: Script,
) -> (
    AgentPromptServiceClient<tonic::transport::Channel>,
    Arc<Mutex<Seen>>,
) {
    let (service, seen) = wire(script).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a loopback port");
    let addr = listener.local_addr().expect("the bound address");
    tokio::spawn(async move {
        let _ = tonic::transport::Server::builder()
            .add_service(AgentPromptServiceServer::new(service))
            .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener))
            .await;
    });
    let client = AgentPromptServiceClient::connect(format!("http://{addr}"))
        .await
        .expect("agent-prompt accepted the connection");
    (client, seen)
}

/// The scope every test call carries.
pub fn scope() -> Option<common::Scope> {
    Some(common::Scope {
        user_id: "yadgar:user:u1".into(),
        project_id: "yadgar:project:p1".into(),
        ..Default::default()
    })
}

/// An idempotency key.
pub fn key(k: &str) -> Option<common::Idempotency> {
    Some(common::Idempotency { key: k.into() })
}

/// A stored row as `agent-prompt-db` returns it: id `yadgar:agent-prompt:<name>`,
/// the SHA-256 of `content`, and its byte count. Its `origin` follows its
/// level as a store would write it: USER for a USER row, SYSTEM for a SYSTEM
/// row, GOVERNED for an ORG or TEAM row. A STARTER row also sits at
/// `LEVEL_SYSTEM`; build one with [`starter`].
pub fn row(
    kind: db::Kind,
    name: &str,
    level: common::Level,
    version: u64,
    content: &str,
    composes: &[&str],
) -> db::AgentPrompt {
    db::AgentPrompt {
        meta: Some(common::Meta {
            id: format!("yadgar:agent-prompt:{name}"),
            version,
            ..Default::default()
        }),
        level: level as i32,
        kind: kind as i32,
        name: name.to_string(),
        purpose: format!("the {name} prompt"),
        content: content.to_string(),
        composes: composes.iter().map(|s| s.to_string()).collect(),
        content_bytes: content.len() as u32,
        content_sha256: Sha256::digest(content.as_bytes()).to_vec(),
        origin: origin_of(level) as i32,
        shadowed_by: common::Level::Unspecified as i32,
    }
}

/// The origin a store writes at `level` for a non-STARTER row.
fn origin_of(level: common::Level) -> common::Origin {
    match level {
        common::Level::User => common::Origin::User,
        common::Level::System => common::Origin::System,
        common::Level::Org | common::Level::Team => common::Origin::Governed,
        common::Level::Unspecified => common::Origin::Unspecified,
    }
}

/// A STARTER row: `LEVEL_SYSTEM`, as the store keeps it, and `ORIGIN_STARTER`.
/// Only the origin tells it from a SYSTEM row (ADR-1618, ADR-1623).
pub fn starter(kind: db::Kind, name: &str, version: u64, content: &str) -> db::AgentPrompt {
    db::AgentPrompt {
        origin: common::Origin::Starter as i32,
        ..row(kind, name, common::Level::System, version, content, &[])
    }
}

/// The seeder's principal, U0 (ADR-1623), spelled as a literal here so the
/// suites pin the string and not the constant they test.
pub const U0: &str = "yadgar:user:01938a6e-2c00-7000-8000-000000000001";

/// The scope of a caller whose user id is `user`.
pub fn scope_of(user: &str) -> Option<common::Scope> {
    Some(common::Scope {
        user_id: user.into(),
        project_id: "yadgar:project:p1".into(),
        request_id: "r-1".into(),
        ..Default::default()
    })
}
