use super::*;

#[test]
fn https_url_gets_trailing_slash() {
    assert_eq!(
        normalize_url("https://dav.example.com/dav", false).unwrap(),
        "https://dav.example.com/dav/"
    );
    assert_eq!(
        normalize_url("https://dav.example.com/dav/", false).unwrap(),
        "https://dav.example.com/dav/"
    );
}

#[test]
fn plain_http_is_rejected_unless_insecure_or_local() {
    assert!(normalize_url("http://dav.example.com/", false).is_err());
    assert!(normalize_url("http://dav.example.com/", true).is_ok());
    assert!(normalize_url("http://localhost:8080/dav", false).is_ok());
    assert!(normalize_url("http://127.0.0.1/dav", false).is_ok());
}

#[test]
fn invalid_urls_are_rejected() {
    assert!(normalize_url("", false).is_err());
    assert!(normalize_url("ftp://example.com/", false).is_err());
    assert!(normalize_url("dav.example.com", false).is_err());
}

#[test]
fn config_debug_redacts_account() {
    let config = SyncConfig {
        version: 1,
        url: "https://dav.example.com/".to_string(),
        account: "someone@example.com".to_string(),
        device_name: None,
    };
    let debug = format!("{config:?}");
    assert!(!debug.contains("someone@example.com"));
    assert!(debug.contains("<redacted>"));
}
