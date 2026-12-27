//! The prelude: which disciplines `ComposePrelude` asks for, how a resolve
//! answer becomes a part or a refusal, and the text (plan, "ComposePrelude").
//!
//! **PURE.** Nothing here calls the store. `service` makes the two
//! `ResolveAgentPrompts` calls and hands the answers here, so every rule about
//! the text is testable without a network.
//!
//! **THE TEXT FORMAT.** The plan fixes the order and the headers and leaves
//! the joins open, so this module states them once: a discipline or the
//! pattern is its header line, one `\n`, then its body; the recall hint is
//! `## Recall hint`, one `\n`, then the suggestion; the contract has no header;
//! parts are joined by one blank line (`\n\n`). Every body is whole: no
//! truncation and no budget (ADR-1678).

use tonic::Status;

use crate::pb::yadgar::agentprompt::v1::resolution::Outcome;
use crate::pb::yadgar::agentprompt::v1::{AgentPrompt, Kind, Resolution};
use crate::pb::yadgar::agentpromptapi::v1::{ComposePreludeResponse, PreludePart};
use crate::pb::yadgar::common::v1::Level;

/// The discipline every prelude starts with (ADR-1682).
pub const CONTRACT: &str = "contract";

/// The line that stands for the contract while no level defines one
/// (ADR-1682: "a missing contract does not refuse the prelude").
pub const NO_CONTRACT: &str = "No contract is defined at any level.";

/// The longest `task_topic`, in code points (agentpromptapi.proto).
pub const TOPIC_MAX: usize = 256; // ADR-0569-EXCEPTION(CB): contract bound, agentpromptapi.proto.

/// The names of the second resolve call: `contract`, then the pattern's
/// `composes` in order. A `composes` that names `contract` does not repeat it,
/// and no name is sent twice, because `ResolveAgentPrompts` refuses a repeat.
pub fn discipline_names(composes: &[String]) -> Vec<String> {
    let mut names = vec![CONTRACT.to_string()];
    for name in composes {
        if !names.contains(name) {
            names.push(name.clone());
        }
    }
    names
}

/// A `task_topic` is spliced into the text, so it is one line of at most
/// [`TOPIC_MAX`] code points. Empty means no recall hint.
pub fn check_topic(topic: &str) -> Result<(), Status> {
    let points = topic.chars().count();
    if points > TOPIC_MAX {
        return Err(Status::invalid_argument(format!(
            "task_topic holds {points} code points; it takes at most {TOPIC_MAX}"
        )));
    }
    if topic.contains('\n') {
        return Err(Status::invalid_argument(
            "task_topic is one line: it holds a \\n",
        ));
    }
    Ok(())
}

/// The kind as the reason-token messages name it: `PATTERN` or `DISCIPLINE`.
pub fn kind_word(kind: i32) -> &'static str {
    match Kind::try_from(kind) {
        Ok(Kind::Pattern) => "PATTERN",
        Ok(Kind::Discipline) => "DISCIPLINE",
        _ => "UNSPECIFIED",
    }
}

/// The level as a header names it. Matched on the generated variant, never on
/// the number: `Level` was renumbered (SYSTEM 1 .. USER 4, AO5 (c)).
pub fn level_word(level: i32) -> &'static str {
    match Level::try_from(level) {
        Ok(Level::System) => "system",
        Ok(Level::Org) => "org",
        Ok(Level::Team) => "team",
        Ok(Level::User) => "user",
        _ => "unspecified",
    }
}

/// `NOT_FOUND` `UNRESOLVED_NAME:` for a name no level defines in reach.
pub fn unresolved_name(kind: i32, name: &str) -> Status {
    Status::not_found(format!(
        "UNRESOLVED_NAME: {} {name}: no prompt of this kind and name is defined at any level \
         in your reach",
        kind_word(kind)
    ))
}

/// `FAILED_PRECONDITION` `AMBIGUOUS_LEVEL:` (The ladder, 6): every team, in
/// byte order of its id, joined by `, `.
pub fn ambiguous_level(name: &str, teams: &[String]) -> Status {
    let mut teams = teams.to_vec();
    teams.sort();
    Status::failed_precondition(format!(
        "AMBIGUOUS_LEVEL: {name} is defined by teams {}",
        teams.join(", ")
    ))
}

/// `FAILED_PRECONDITION` `UNRESOLVED_DISCIPLINE:` (ADR-1682).
pub fn unresolved_discipline(name: &str, pattern: &str) -> Status {
    Status::failed_precondition(format!(
        "UNRESOLVED_DISCIPLINE: {name}: pattern {pattern} composes it, and no discipline of \
         this name is defined at any level in your reach"
    ))
}

/// What one name resolved to.
pub enum Resolved {
    Winner(Box<AgentPrompt>),
    Missing,
    Ambiguous(Vec<String>),
}

/// The answer for `name`, found by name, not by position. An answer that does
/// not hold the name is a store fault.
pub fn answer_for(resolutions: &[Resolution], name: &str) -> Result<Resolved, Status> {
    let found = resolutions
        .iter()
        .find(|r| r.name == name)
        .and_then(|r| r.outcome.clone());
    match found {
        Some(Outcome::Winner(prompt)) => Ok(Resolved::Winner(Box::new(prompt))),
        Some(Outcome::Missing(_)) => Ok(Resolved::Missing),
        Some(Outcome::AmbiguousTeams(t)) => Ok(Resolved::Ambiguous(t.team_ids)),
        None => {
            tracing::error!(name, "agent-prompt-db answered a resolve without this name");
            Err(Status::internal(
                "the agent-prompt store answered a resolve without a name it was asked",
            ))
        }
    }
}

/// The pattern from the first call's answer.
pub fn pattern_of(resolutions: &[Resolution], pattern: &str) -> Result<AgentPrompt, Status> {
    match answer_for(resolutions, pattern)? {
        Resolved::Winner(p) => Ok(*p),
        Resolved::Missing => Err(unresolved_name(Kind::Pattern as i32, pattern)),
        Resolved::Ambiguous(teams) => Err(ambiguous_level(pattern, &teams)),
    }
}

/// The contract and the composed disciplines of one prelude.
pub struct Disciplines {
    /// `None` while no level defines a contract.
    pub contract: Option<AgentPrompt>,
    /// In `composes` order.
    pub composed: Vec<AgentPrompt>,
}

/// The second call's answer, in `names` order. An ambiguous name refuses
/// first, in call order; a missing composed discipline refuses; a missing
/// contract is `None`.
pub fn disciplines_of(
    resolutions: &[Resolution],
    names: &[String],
    pattern: &str,
) -> Result<Disciplines, Status> {
    let mut found = Disciplines {
        contract: None,
        composed: Vec::new(),
    };
    for name in names {
        match answer_for(resolutions, name)? {
            Resolved::Ambiguous(teams) => return Err(ambiguous_level(name, &teams)),
            Resolved::Missing if name == CONTRACT => {}
            Resolved::Missing => return Err(unresolved_discipline(name, pattern)),
            Resolved::Winner(p) if name == CONTRACT => found.contract = Some(*p),
            Resolved::Winner(p) => found.composed.push(*p),
        }
    }
    Ok(found)
}

fn part(prompt: &AgentPrompt) -> PreludePart {
    let meta = prompt.meta.clone().unwrap_or_default();
    PreludePart {
        id: meta.id,
        level: prompt.level,
        version: meta.version,
        content_sha256: prompt.content_sha256.clone(),
        name: prompt.name.clone(),
        kind: prompt.kind,
    }
}

fn section(title: &str, prompt: &AgentPrompt) -> String {
    let version = prompt.meta.as_ref().map_or(0, |m| m.version);
    format!(
        "## {title} [{} {} v{version}]\n{}",
        prompt.name,
        level_word(prompt.level),
        prompt.content
    )
}

/// The text and the parts, in this order: the contract body (or
/// [`NO_CONTRACT`]), each discipline, the pattern, then the recall hint when
/// `task_topic` is non-empty. `parts` follows the text and holds no contract
/// entry when there is no contract.
pub fn render(
    disciplines: &Disciplines,
    pattern: &AgentPrompt,
    task_topic: &str,
) -> ComposePreludeResponse {
    let mut sections = Vec::with_capacity(disciplines.composed.len() + 3);
    let mut parts = Vec::with_capacity(disciplines.composed.len() + 2);
    match &disciplines.contract {
        Some(c) => {
            sections.push(c.content.clone());
            parts.push(part(c));
        }
        None => sections.push(NO_CONTRACT.to_string()),
    }
    for d in &disciplines.composed {
        sections.push(section("Discipline", d));
        parts.push(part(d));
    }
    sections.push(section("Agent-prompt", pattern));
    parts.push(part(pattern));
    if !task_topic.is_empty() {
        sections.push(format!(
            "## Recall hint\nSuggest: `recall(\"{task_topic}\")` before starting."
        ));
    }
    ComposePreludeResponse {
        text: sections.join("\n\n"),
        parts,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_contract_is_first_and_never_repeated() {
        let composes = vec!["d1".to_string(), "contract".to_string(), "d1".to_string()];
        assert_eq!(discipline_names(&composes), vec!["contract", "d1"]);
        assert_eq!(discipline_names(&[]), vec!["contract"]);
    }

    #[test]
    fn the_level_words_follow_the_variants_not_the_numbers() {
        assert_eq!(level_word(Level::System as i32), "system");
        assert_eq!(level_word(Level::User as i32), "user");
        assert_eq!(level_word(99), "unspecified");
    }

    #[test]
    fn the_teams_are_sorted_in_the_refusal() {
        let refused = ambiguous_level("x", &["t2".into(), "t1".into()]);
        assert_eq!(
            refused.message(),
            "AMBIGUOUS_LEVEL: x is defined by teams t1, t2"
        );
    }
}
