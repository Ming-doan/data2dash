use data2dash_protocol::agents::AgentState;

use super::*;

fn status(printed: &str) -> AuthStatus {
    serde_json::from_str(printed).unwrap()
}

#[test]
fn reads_the_version() {
    assert_eq!(parse_version("2.1.355 (Claude Code)\n"), Some([2, 1, 355]));
    assert_eq!(parse_version("2.2.0-beta.1"), Some([2, 2, 0]));
    for unreadable in ["", "2.1", "2.1.355.1", "Claude Code"] {
        assert_eq!(parse_version(unreadable), None, "{unreadable}");
    }
    assert!(parse_version("2.10.0") > parse_version("2.9.999"));
}

#[test]
fn each_sign_in_is_ready_only_for_its_own_method() {
    use AuthMethod::{AnthropicApiKey, AnthropicConsole, ClaudePlan};
    let key = status(include_str!(
        "../../../../tests/claude/recorded/status_key.jsonl"
    ));
    let plan = status(include_str!(
        "../../../../tests/claude/recorded/status_plan.jsonl"
    ));
    let console = status(include_str!(
        "../../../../tests/claude/from_docs/console_status.jsonl"
    ));
    for (reported, own) in [
        (key, AnthropicApiKey),
        (plan, ClaudePlan),
        (console, AnthropicConsole),
    ] {
        for method in [AnthropicApiKey, ClaudePlan, AnthropicConsole] {
            let expected = if method == own {
                AgentState::Ready
            } else {
                AgentState::OtherLogin
            };
            assert_eq!(reported.state(method), expected, "{own:?} as {method:?}");
        }
    }

    let none = status(include_str!(
        "../../../../tests/claude/recorded/status_none.jsonl"
    ));
    assert_eq!(none.state(ClaudePlan), AgentState::NotLoggedIn);
    assert_eq!(
        none.state(AuthMethod::ChatGptDevice),
        AgentState::NotSupported
    );
}

#[test]
fn a_plan_login_can_end_three_days_before_its_date() {
    let plan = status(include_str!(
        "../../../../tests/claude/recorded/status_plan.jsonl"
    ));

    let ends = plan.login_ends_at(AuthMethod::ClaudePlan);

    assert_eq!(ends.as_deref(), Some("2027-12-29T00:00:00Z"));
    assert_eq!(plan.login_ends_at(AuthMethod::AnthropicConsole), None);
}
