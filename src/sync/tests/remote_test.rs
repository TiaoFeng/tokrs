use super::*;
use crate::sync::state::RemoteRecord;
use crate::sync::webdav::{Precondition, RemoteMeta};

fn meta(etag: Option<&str>, last_modified: Option<&str>) -> RemoteMeta {
    RemoteMeta {
        etag: etag.map(str::to_string),
        last_modified: last_modified.map(str::to_string),
    }
}

fn record(etag: Option<&str>, last_modified: Option<&str>) -> RemoteRecord {
    RemoteRecord {
        etag: etag.map(str::to_string),
        last_modified: last_modified.map(str::to_string),
    }
}

#[test]
fn device_directory_names_are_restricted() {
    assert!(valid_device_name("abcDEF0123456789-_"));
    assert!(!valid_device_name(""));
    assert!(!valid_device_name(".."));
    assert!(!valid_device_name("a/b"));
    assert!(!valid_device_name("a?b"));
    assert!(!valid_device_name("a b"));
    assert!(!valid_device_name(&"a".repeat(65)));
}

#[test]
fn fresh_listing_wins_over_state() {
    let fresh = meta(Some("fresh-token"), None);
    let known = record(Some("old-token"), None);
    assert_eq!(
        precondition_for(Some(&fresh), Some(&known), true),
        Precondition::Match("fresh-token".to_string())
    );
}

#[test]
fn known_etag_is_sent_verbatim() {
    // 不帶引號的伺服器值不可被改寫
    let known = record(Some("XDUI9qe1_pPxI81XK4LeYQ"), None);
    assert_eq!(
        precondition_for(None, Some(&known), true),
        Precondition::Match("XDUI9qe1_pPxI81XK4LeYQ".to_string())
    );
}

#[test]
fn weak_etag_falls_back_to_last_modified() {
    let fresh = meta(Some("W/\"weak\""), Some("Sat, 12 Dec 2026 00:00:00 GMT"));
    assert_eq!(
        precondition_for(Some(&fresh), None, true),
        Precondition::UnmodifiedSince("Sat, 12 Dec 2026 00:00:00 GMT".to_string())
    );
}

#[test]
fn missing_validators_fall_back_to_any_or_must_not_exist() {
    assert_eq!(precondition_for(None, None, true), Precondition::Any);
    assert_eq!(
        precondition_for(None, None, false),
        Precondition::MustNotExist
    );
}

#[test]
fn hint_mentions_the_validator() {
    assert!(precondition_hint(&Precondition::Match("abc".to_string())).contains("abc"));
    assert!(precondition_hint(&Precondition::Any).is_empty());
}
