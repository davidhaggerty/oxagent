//! Manual round-trip smoke of the `keyring:` secret-reference surface against
//! the real OS secret store (Keychain Services / Credential Manager / Secret
//! Service where built in). Compiles on every target — the keyring backend
//! seam exists everywhere — but a Linux build without the
//! `llm-providers/linux-keyring` feature will report `Unavailable` at runtime
//! (that is the gate this example exists to check by hand).

fn main() {
    let service = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "oxagent/provider/test".to_string());
    let account = std::env::args()
        .nth(2)
        .unwrap_or_else(|| "api_key".to_string());
    let reference = format!("keyring:{service}/{account}");
    let test_value = "secret-from-example";

    llm_providers::set_secret_ref(&reference, test_value)
        .unwrap_or_else(|error| panic!("set failed: {error}"));
    let retrieved = llm_providers::resolve_secret_ref(Some(&reference))
        .unwrap_or_else(|error| panic!("resolve failed: {error}"))
        .unwrap_or_else(|| panic!("resolved to nothing for {reference}"));
    assert_eq!(retrieved, test_value);
    println!("OK: stored and retrieved secret for {service}/{account}");
}
