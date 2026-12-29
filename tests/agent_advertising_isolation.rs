use wms::config::load_policy_bytes;
use wms::assistant::pin::resolve_config_pin;

#[test]
fn pin_allowlist_contains_no_advertising_write_tool() {
    let policy = load_policy_bytes(wms::cli::DEFAULT_POLICY_BYTES).expect("verified fixture");
    let pin = resolve_config_pin(&policy, "site-uuid", "cfg-version", "consent-policy-v1").expect("pin");
    for forbidden in [
        "ad_approve",
        "ad_increase_budget",
        "ad_activate",
        "ad_publish",
        "increase_budget",
        "activate_campaign",
        "publish_campaign",
        "approve_ad",
        "spend",
    ] {
        assert!(
            !pin.allowed_tools.iter().any(|name| name == forbidden),
            "tool allowlist contains forbidden advertising write tool: {}",
            forbidden
        );
    }
}

#[test]
fn pin_allowlist_contains_only_lead_submit() {
    let policy = load_policy_bytes(wms::cli::DEFAULT_POLICY_BYTES).expect("verified fixture");
    let pin = resolve_config_pin(&policy, "site-uuid", "cfg-version", "consent-policy-v1").expect("pin");
    assert_eq!(pin.allowed_tools, vec!["lead_submit".to_string()]);
}

#[test]
fn pin_instructions_state_the_allowlist_is_fixed() {
    let policy = load_policy_bytes(wms::cli::DEFAULT_POLICY_BYTES).expect("verified fixture");
    let pin = resolve_config_pin(&policy, "site-uuid", "cfg-version", "consent-policy-v1").expect("pin");
    assert!(pin.instructions.contains("fixed"));
    assert!(pin.instructions.contains("untrusted"));
}

#[test]
fn pin_max_session_messages_cannot_be_zero() {
    let policy = load_policy_bytes(wms::cli::DEFAULT_POLICY_BYTES).expect("verified fixture");
    let pin = resolve_config_pin(&policy, "site-uuid", "cfg-version", "consent-policy-v1").expect("pin");
    assert!(pin.max_session_messages > 0);
}
