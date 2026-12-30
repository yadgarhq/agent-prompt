//! Who may call `SyncAgentPrompts` (seeds SD-AP3, ADR-1888).
//!
//! mTLS proves "one of ours"; this proves "which one", and "as whom". The
//! client certificate's common name must be the seeder's leaf, and the
//! `Scope.user_id` it sends must be U0, the system user that owns every seeded
//! row (ADR-1623). The certificate binds the verb to the seeder workload; the
//! scope check stops a `seeder-caller` client from writing as a real user.
//!
//! The name is read with `yadgar_lifecycle::serve_tls::caller_common_name`, the
//! same parser `agent-prompt-db` uses for its own sync gate (SD-AP2), so the
//! two tiers read a client leaf one way. Every other RPC here keeps
//! `networkPolicy.clients` as its only admission rule.
//!
//! **U0 IS ADMITTED AS A CALLER SCOPE HERE, AND ONLY HERE** (ADR-1888). No
//! other RPC of this service special-cases it.

use tonic::Status;

use crate::pb::yadgar::common::v1::Scope;

/// The ONE certificate `SyncAgentPrompts` admits: the common name on the
/// seeder's client leaf, as `platform` issues it.
pub const SYNC_CALLER: &str = "seeder-caller";

/// U0, the system user that owns every seeded row (ADR-1623).
///
/// ADR-1623 asks for one shared constant. Its home is `yadgar_store::
/// SYSTEM_USER_ID`, and this crate may not depend on `yadgar-store` (D4: no
/// store SDK in a logic service). Proto declares no such constant. So the
/// literal is spelled here once, and `tests/sync.rs` pins it against its own
/// literal.
pub const SYSTEM_USER_ID: &str = "yadgar:user:01938a6e-2c00-7000-8000-000000000001";

/// `PERMISSION_DENIED` unless `caller` is exactly [`SYNC_CALLER`] AND the
/// scope's user is exactly [`SYSTEM_USER_ID`]. Checked before any upstream
/// call.
pub fn admit(caller: Option<&str>, scope: Option<&Scope>) -> Result<(), Status> {
    if caller != Some(SYNC_CALLER) {
        return Err(Status::permission_denied(format!(
            "SyncAgentPrompts is callable by the seeder only: the client certificate must \
             name {SYNC_CALLER:?}, and this one names {}. Every module's leaf verifies against \
             the same authority, so verification alone admits nobody here",
            caller.map_or_else(|| "no caller".to_string(), |c| format!("{c:?}"))
        )));
    }
    if scope.map(|s| s.user_id.as_str()) != Some(SYSTEM_USER_ID) {
        // The claimed user is not echoed: it is a claim nobody verified.
        return Err(Status::permission_denied(format!(
            "SyncAgentPrompts runs as the system user only: scope.user_id must be \
             {SYSTEM_USER_ID} (ADR-1888)"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn as_user(user: &str) -> Scope {
        Scope {
            user_id: user.into(),
            ..Default::default()
        }
    }

    #[test]
    fn only_the_seeder_as_u0_is_admitted() {
        let u0 = as_user(SYSTEM_USER_ID);
        assert!(admit(Some(SYNC_CALLER), Some(&u0)).is_ok());
        let u1 = as_user("yadgar:user:u1");
        for (caller, scope) in [
            (None, Some(&u0)),
            (Some(""), Some(&u0)),
            (Some("gateway-caller"), Some(&u0)),
            (Some("Seeder-Caller"), Some(&u0)),
            (Some(SYNC_CALLER), Some(&u1)),
            (Some(SYNC_CALLER), None),
        ] {
            let err = admit(caller, scope).expect_err("refused");
            assert_eq!(err.code(), tonic::Code::PermissionDenied, "{caller:?}");
        }
    }
}
