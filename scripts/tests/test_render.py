"""WHO MAY REACH agent-prompt, as the chart renders it (seeds SD-AP3).

The seeder calls `SyncAgentPrompts`, so the CI override names it beside the
gateway. The shipped default in `chart/values.yaml` stays `[gateway]`: the
parent chart states the deployed list, and `tests/chart_clients.rs` pins the
default.

The template refuses an EMPTY list only when the policy is ENABLED: an empty
`from` matches every source, and a policy that admits everyone while listing
as a control is worse than none. With the policy off, the list is not read.

Run: python3 -m pytest scripts/tests/ -q
"""

from __future__ import annotations

from test_render_checks import CHART, objects, render


def network_policies(stdout: str) -> list[dict]:
    return [o for o in objects(stdout) if o["kind"] == "NetworkPolicy"]


def test_the_ci_override_admits_the_seeder_beside_the_gateway():
    result = render(CHART, "--set", "networkPolicy.enabled=true")
    assert result.returncode == 0, result.stderr
    (policy,) = network_policies(result.stdout)
    sources = [
        peer["podSelector"]["matchLabels"]["app"]
        for rule in policy["spec"]["ingress"]
        if any(port["port"] == 50052 for port in rule["ports"])
        for peer in rule["from"]
    ]
    assert sources == ["gateway", "seeder"]


def test_an_empty_client_list_refuses_the_render_when_enabled():
    result = render(
        CHART,
        "--set",
        "networkPolicy.enabled=true",
        "--set-json",
        "networkPolicy.clients=[]",
    )
    assert result.returncode != 0
    assert "networkPolicy.clients names no workload" in result.stderr


def test_an_empty_client_list_renders_no_policy_when_disabled():
    result = render(
        CHART,
        "--set",
        "networkPolicy.enabled=false",
        "--set-json",
        "networkPolicy.clients=[]",
    )
    assert result.returncode == 0, result.stderr
    assert network_policies(result.stdout) == []
