//! The request checks this service makes before any upstream call (plan,
//! "Fields", "Idempotency", "Failure semantics"). Every refusal here is
//! `INVALID_ARGUMENT` and costs no store call. `agent-prompt-db` holds the same
//! bounds as a backstop (its `src/bounds.rs`).

use std::collections::HashSet;

use tonic::Status;

use crate::pb::yadgar::agentprompt::v1::Kind;
use crate::pb::yadgar::common::v1::Idempotency;

/// The longest name: the engine's `VARCHAR(128)` (F2).
pub const NAME_MAX: usize = 128; // ADR-0569-EXCEPTION(CB): contract bound, the plan's "Fields".
/// The longest purpose, in code points (F2: `VARCHAR(512)`).
pub const PURPOSE_MAX: usize = 512; // ADR-0569-EXCEPTION(CB): contract bound, the plan's "Fields".
/// The largest content, in UTF-8 bytes (ADR-1678).
pub const CONTENT_MAX: usize = 65_536; // ADR-0569-EXCEPTION(CB): contract bound, ADR-1678.
/// The most disciplines a pattern composes.
pub const COMPOSES_MAX: usize = 8; // ADR-0569-EXCEPTION(CB): contract bound, the plan's "Fields".
/// The longest idempotency key, in characters: `agent-prompt-db`'s column.
pub const KEY_MAX: usize = 255; // ADR-0569-EXCEPTION(CB): the AP2 column width.

/// The paths an edit may write.
pub const EDIT_PATHS: [&str; 3] = ["purpose", "content", "composes"];

fn invalid(what: String) -> Status {
    Status::invalid_argument(what)
}

/// Every write carries a key of 1 to 255 characters (plan, "Idempotency"):
/// `agent-prompt` refuses an empty key, which `agent-prompt-db` would accept
/// and record no claim for.
pub fn check_key(idempotency: &Option<Idempotency>) -> Result<(), Status> {
    let key = idempotency.as_ref().map_or("", |i| i.key.as_str());
    let chars = key.chars().count();
    if chars == 0 {
        return Err(invalid(
            "idempotency.key is required on every write; it takes 1 to 255 characters".into(),
        ));
    }
    if chars > KEY_MAX {
        return Err(invalid(format!(
            "the idempotency key holds {chars} characters; it takes at most {KEY_MAX}"
        )));
    }
    Ok(())
}

/// `^[a-z0-9][a-z0-9_-]{0,127}$` (the plan, "Fields").
pub fn valid_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= NAME_MAX
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
}

/// Refuse a name that breaks the rule, naming the field.
pub fn check_name(field: &str, name: &str) -> Result<(), Status> {
    if valid_name(name) {
        return Ok(());
    }
    Err(invalid(format!(
        "{field} {name:?} must match ^[a-z0-9][a-z0-9_-]{{0,127}}$"
    )))
}

/// PATTERN or DISCIPLINE. UNSPECIFIED and any undeclared number are refused.
pub fn check_kind(kind: i32) -> Result<Kind, Status> {
    match Kind::try_from(kind) {
        Ok(k @ (Kind::Pattern | Kind::Discipline)) => Ok(k),
        _ => Err(invalid(format!(
            "kind {kind} is not KIND_PATTERN (1) or KIND_DISCIPLINE (2)"
        ))),
    }
}

/// One line of 1 to 512 code points.
pub fn check_purpose(purpose: &str) -> Result<(), Status> {
    let points = purpose.chars().count();
    if points == 0 || points > PURPOSE_MAX {
        return Err(invalid(format!(
            "purpose holds {points} code points; it takes 1 to {PURPOSE_MAX}"
        )));
    }
    if purpose.contains('\n') {
        return Err(invalid("purpose is one line: it holds a \\n".into()));
    }
    Ok(())
}

/// 1 to 65,536 UTF-8 bytes, never truncated (ADR-1678).
pub fn check_content(content: &str) -> Result<(), Status> {
    let bytes = content.len();
    if bytes == 0 || bytes > CONTENT_MAX {
        return Err(invalid(format!(
            "content holds {bytes} bytes; it takes 1 to {CONTENT_MAX}"
        )));
    }
    Ok(())
}

/// At most 8 distinct names, each under the name rule; a DISCIPLINE composes
/// none.
pub fn check_composes(kind: Kind, composes: &[String]) -> Result<(), Status> {
    if kind == Kind::Discipline && !composes.is_empty() {
        return Err(invalid(
            "a KIND_DISCIPLINE prompt composes nothing; only a KIND_PATTERN carries composes"
                .into(),
        ));
    }
    if composes.len() > COMPOSES_MAX {
        return Err(invalid(format!(
            "composes holds {} names; it takes at most {COMPOSES_MAX}",
            composes.len()
        )));
    }
    let mut seen = HashSet::new();
    for name in composes {
        check_name("composes entry", name)?;
        if !seen.insert(name.as_str()) {
            return Err(invalid(format!("composes repeats {name:?}")));
        }
    }
    Ok(())
}

/// The id of a write to an existing prompt.
pub fn check_id(id: &str) -> Result<(), Status> {
    if id.is_empty() {
        return Err(invalid("an id is required".into()));
    }
    Ok(())
}

/// An edit's mask: at least one path, each one of [`EDIT_PATHS`]. Returns the
/// paths sorted and deduplicated, as the fingerprint encodes them.
pub fn edit_paths(mask: Option<&prost_types::FieldMask>) -> Result<Vec<String>, Status> {
    let mut paths: Vec<String> = mask.map(|m| m.paths.clone()).unwrap_or_default();
    if paths.is_empty() {
        return Err(invalid(
            "the mask is empty; name one or more of purpose, content, composes".into(),
        ));
    }
    if let Some(other) = paths.iter().find(|p| !EDIT_PATHS.contains(&p.as_str())) {
        return Err(invalid(format!(
            "the mask names {other:?}; an edit writes only purpose, content and composes"
        )));
    }
    paths.sort();
    paths.dedup();
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_rule() {
        for ok in ["a", "0", "plan-audit", "a_b-c9", &"a".repeat(128)] {
            assert!(valid_name(ok), "{ok:?}");
        }
        for bad in [
            "",
            "-x",
            "_x",
            "Plan_Audit",
            "a b",
            "é",
            "a.b",
            &"a".repeat(129),
        ] {
            assert!(!valid_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn purpose_counts_code_points_and_content_counts_bytes() {
        assert!(check_purpose(&"é".repeat(512)).is_ok());
        assert!(check_purpose(&"é".repeat(513)).is_err());
        assert!(check_content(&"é".repeat(32_768)).is_ok());
        assert!(check_content(&"é".repeat(32_769)).is_err());
    }

    #[test]
    fn the_key_takes_1_to_255_characters() {
        let key = |k: &str| Some(Idempotency { key: k.into() });
        assert!(check_key(&None).is_err());
        assert!(check_key(&key("")).is_err());
        assert!(check_key(&key(&"é".repeat(255))).is_ok());
        assert!(check_key(&key(&"k".repeat(256))).is_err());
    }
}
