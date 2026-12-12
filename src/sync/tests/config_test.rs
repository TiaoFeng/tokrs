use std::path::PathBuf;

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
    // userinfo 會讓實際連線目標變成外部主機, 不可被當成本機
    assert!(normalize_url("http://127.0.0.1:80@evil.com/", false).is_err());
    assert!(normalize_url("http://localhost@evil.com/", false).is_err());
    assert!(normalize_url("http://[::1]@evil.com/", false).is_err());
}

#[test]
fn invalid_urls_are_rejected() {
    assert!(normalize_url("", false).is_err());
    assert!(normalize_url("ftp://example.com/", false).is_err());
    assert!(normalize_url("dav.example.com", false).is_err());
}

/// 測試用暫存目錄, 離開作用域時刪除
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!("tokrs-config-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn options() -> InitOptions {
    InitOptions {
        url: Some("https://dav.example.com/dav".to_string()),
        account: Some("user@example.com".to_string()),
        device_name: Some("laptop".to_string()),
        insecure: false,
        force: false,
    }
}

#[test]
fn init_writes_config() {
    let temp = TempDir::new("init");
    let path = temp.path.join("tokrs").join("sync.json");
    let created = init_at(&path, options(), false).unwrap();
    assert_eq!(created.as_deref(), Some(path.as_path()));

    let config: SyncConfig = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(config.url, "https://dav.example.com/dav/");
    assert_eq!(config.account, "user@example.com");
    assert_eq!(config.device_name.as_deref(), Some("laptop"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[test]
fn init_refuses_overwrite_without_force_in_non_tty() {
    let temp = TempDir::new("overwrite");
    let path = temp.path.join("sync.json");
    init_at(&path, options(), false).unwrap();

    let mut changed = options();
    changed.url = Some("https://other.example.com/".to_string());
    assert!(init_at(&path, changed.clone(), false).is_err());

    changed.force = true;
    assert!(init_at(&path, changed, false).unwrap().is_some());
    let config: SyncConfig = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(config.url, "https://other.example.com/");
}

#[test]
fn init_requires_values_in_non_tty() {
    let temp = TempDir::new("missing");
    let path = temp.path.join("sync.json");
    let mut missing_url = options();
    missing_url.url = None;
    assert!(init_at(&path, missing_url, false).is_err());

    let mut missing_account = options();
    missing_account.account = None;
    assert!(init_at(&path, missing_account, false).is_err());

    let mut empty_account = options();
    empty_account.account = Some("   ".to_string());
    assert!(init_at(&path, empty_account, false).is_err());
}

#[test]
fn init_rejects_plain_http_unless_insecure() {
    let temp = TempDir::new("http");
    let path = temp.path.join("sync.json");
    let mut insecure_url = options();
    insecure_url.url = Some("http://dav.example.com/".to_string());
    assert!(init_at(&path, insecure_url.clone(), false).is_err());

    insecure_url.insecure = true;
    assert!(init_at(&path, insecure_url, false).unwrap().is_some());
}

#[cfg(windows)]
#[test]
fn echo_guard_returns_none_when_stdin_is_not_a_console() {
    use std::io::IsTerminal;
    // 在真實終端跑測試時跳過, 避免暫時關閉開發者終端的回顯;
    // 一般測試環境的 stdin 不是 console, 此時必須安全回 None 而非 panic。
    if std::io::stdin().is_terminal() {
        return;
    }
    assert!(EchoGuard::disable().is_none());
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
