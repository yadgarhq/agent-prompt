//! `agent-prompt` served over REAL mTLS, wired to a `DbStub` (seeds SD-AP3).
//!
//! `SyncAgentPrompts` reads the caller's common name off the client leaf the
//! listener verified. A cleartext rig never carries one, so every admitted
//! sync in the suites goes through here: the listener is built by
//! `serve::builder`, the one function `main` builds its server with, under
//! `clientAuth: required`. Every leaf comes from ONE authority and verifies;
//! only the common name differs. The shape is `agent-prompt-db`'s
//! `tests/sync_caller.rs`. Certificates are minted per run.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rcgen::{
    BasicConstraints, CertificateParams, CertifiedIssuer, DnType, ExtendedKeyUsagePurpose, IsCa,
    KeyPair, KeyUsagePurpose,
};
use tokio::net::TcpListener;
use tokio_stream::wrappers::TcpListenerStream;
use tonic::transport::{Certificate, Channel, ClientTlsConfig, Endpoint, Identity};
use yadgar_agent_prompt::pb::yadgar::agentpromptapi::v1::agent_prompt_service_client::AgentPromptServiceClient;
use yadgar_agent_prompt::pb::yadgar::agentpromptapi::v1::agent_prompt_service_server::AgentPromptServiceServer;
use yadgar_agent_prompt::serve;

use super::db_stub::{wire, Script, Seen};

const SERVED_NAME: &str = "localhost";

/// One authority, its serving leaf, and named client leaves.
pub struct Pki {
    issuer: CertifiedIssuer<'static, KeyPair>,
    cert_pem: String,
    key_pem: String,
}

impl Pki {
    pub fn new() -> Self {
        let key = KeyPair::generate().unwrap();
        let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        params
            .distinguished_name
            .push(DnType::CommonName, "sync test authority");
        let issuer = CertifiedIssuer::self_signed(params, key).unwrap();

        let key = KeyPair::generate().unwrap();
        let mut params = CertificateParams::new(vec![SERVED_NAME.to_string()]).unwrap();
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        let cert = params.signed_by(&key, &issuer).unwrap();
        Self {
            issuer,
            cert_pem: cert.pem(),
            key_pem: key.serialize_pem(),
        }
    }

    /// A client leaf as `platform` issues one: `commonName: <module>-caller`.
    pub fn client(&self, common_name: &str) -> Identity {
        let key = KeyPair::generate().unwrap();
        let mut params = CertificateParams::new(vec![common_name.to_string()]).unwrap();
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
        params
            .distinguished_name
            .push(DnType::CommonName, common_name);
        let cert = params.signed_by(&key, &self.issuer).unwrap();
        Identity::from_pem(cert.pem(), key.serialize_pem())
    }
}

/// A PEM file removed on drop, named per process and per call.
pub struct TempPem(PathBuf);

impl TempPem {
    fn new(what: &str, body: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "agent-prompt-sync-{}-{}-{what}.pem",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&path, body).unwrap();
        Self(path)
    }
}

impl Drop for TempPem {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// The chart's shipped `server.limits`.
fn limits() -> serve::ServerLimits {
    serve::limits_from_lookup(|key| {
        match key {
            "LISTEN_MAX_CONCURRENT_STREAMS" => Some("256"),
            "LISTEN_KEEPALIVE_INTERVAL_SECS" => Some("30"),
            "LISTEN_KEEPALIVE_TIMEOUT_SECS" => Some("10"),
            "LISTEN_MAX_HEADER_LIST_BYTES" => Some("16384"),
            "LISTEN_MAX_CONNECTION_AGE_SECS" => Some("1800"),
            _ => None,
        }
        .map(str::to_string)
    })
    .expect("the chart's shipped limits are in range")
}

/// Serve `agent-prompt` over mTLS (`required`), wired to a `DbStub`, and dial
/// it presenting a leaf named `common_name`.
pub async fn tls_client(
    script: Script,
    common_name: &str,
) -> (
    AgentPromptServiceClient<Channel>,
    Arc<Mutex<Seen>>,
    [TempPem; 3],
) {
    let pki = Pki::new();
    let cert = TempPem::new("cert", &pki.cert_pem);
    let key = TempPem::new("key", &pki.key_pem);
    let ca = TempPem::new("ca", &pki.issuer.pem());
    let (c, k, a) = (
        cert.0.display().to_string(),
        key.0.display().to_string(),
        ca.0.display().to_string(),
    );
    let tls = serve::from_lookup(|name| match name {
        "LISTEN_TLS_ENABLED" => Some("1".to_string()),
        "LISTEN_TLS_CERT_FILE" => Some(c.clone()),
        "LISTEN_TLS_KEY_FILE" => Some(k.clone()),
        "LISTEN_TLS_CLIENT_AUTH" => Some("required".to_string()),
        "LISTEN_TLS_CLIENT_CA_FILE" => Some(a.clone()),
        _ => None,
    })
    .unwrap()
    .unwrap();

    let (service, seen) = wire(script).await;
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    let router = serve::builder(Some(&tls), &limits())
        .unwrap()
        .add_service(AgentPromptServiceServer::new(service));
    tokio::spawn(async move {
        let _ = router
            .serve_with_incoming(TcpListenerStream::new(listener))
            .await;
    });

    let channel = Endpoint::from_shared(format!("https://127.0.0.1:{port}"))
        .unwrap()
        .connect_timeout(Duration::from_secs(10))
        .tls_config(
            ClientTlsConfig::new()
                .ca_certificate(Certificate::from_pem(pki.issuer.pem()))
                .domain_name(SERVED_NAME)
                .identity(pki.client(common_name)),
        )
        .unwrap()
        .connect()
        .await
        .expect("the handshake completes");
    (
        AgentPromptServiceClient::new(channel),
        seen,
        [cert, key, ca],
    )
}
