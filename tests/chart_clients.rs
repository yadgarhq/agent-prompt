//! Who may call `agent-prompt` (plan, AP5 criterion 24): `networkPolicy.clients`
//! is exactly `[gateway]`, the policy is ingress-only, and the chart renders no
//! egress rule. `agent-prompt-db` admits `agent-prompt` through its own list
//! (AP2), so nothing here names the store.

use std::path::PathBuf;

fn read(relative: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(relative);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|why| panic!("{} must be readable: {why}", path.display()))
}

/// The value of `clients:` inside the top-level `networkPolicy:` block of
/// the shipped defaults.
fn clients() -> String {
    clients_in("chart/values.yaml")
}

/// The value of `clients:` inside the top-level `networkPolicy:` block of
/// the values file at `relative`.
fn clients_in(relative: &str) -> String {
    let values = read(relative);
    let mut in_block = false;
    let mut found = Vec::new();
    for line in values.lines() {
        if !line.starts_with(' ') && !line.starts_with('#') && !line.is_empty() {
            in_block = line.starts_with("networkPolicy:");
        }
        if in_block {
            if let Some(rest) = line.strip_prefix("  clients:") {
                found.push(
                    rest.split('#')
                        .next()
                        .unwrap_or_default()
                        .trim()
                        .to_string(),
                );
            }
        }
    }
    assert_eq!(
        found.len(),
        1,
        "expected one `networkPolicy.clients`, got {found:?}"
    );
    found.remove(0)
}

#[test]
fn the_only_client_is_the_gateway() {
    assert_eq!(clients(), "[gateway]");
}

/// Seeds SD-AP3: the seeder calls `SyncAgentPrompts`, so the CI override
/// names it beside the gateway. The shipped default above stays `[gateway]`.
#[test]
fn the_ci_override_names_the_seeder_beside_the_gateway() {
    assert_eq!(clients_in("chart/ci/values.yaml"), "[gateway, seeder]");
}

#[test]
fn the_policy_is_ingress_only_and_renders_no_egress_rule() {
    let template = read("chart/templates/networkpolicy.yaml");
    let rendered: Vec<&str> = template
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .collect();
    let rendered = rendered.join("\n");
    assert!(
        rendered.contains("kind: NetworkPolicy"),
        "the template declares a NetworkPolicy"
    );
    assert!(
        rendered.contains("policyTypes:") && rendered.contains("- Ingress"),
        "policyTypes is written out as Ingress"
    );
    assert!(
        !rendered.contains("- Egress") && !rendered.contains("egress:"),
        "the chart renders no egress rule"
    );
    assert!(
        rendered.contains(".Values.networkPolicy.clients"),
        "the callers come from networkPolicy.clients"
    );
}
