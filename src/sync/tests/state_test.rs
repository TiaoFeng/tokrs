use super::*;

/// 測試用暫存目錄, 離開作用域時刪除
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("tokrs-test-{}-{tag}-{unique}", std::process::id()));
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

fn record(ts: i64) -> SyncRecord {
    SyncRecord {
        v: 1,
        app: "claude".to_string(),
        key: "0123456789abcdef".to_string(),
        model: "m".to_string(),
        ts,
        input: 1,
        output: 2,
        cache_read: 0,
        cache_creation: 0,
        self_cost: None,
    }
}

fn day() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 12, 12).unwrap()
}

#[test]
fn cache_roundtrip_and_prune() {
    let temp = TempDir::new("cache");
    let cache = Cache::at(&temp.path);
    cache.write_day("dev", day(), &[record(100)]).unwrap();
    let got = cache.read_day("dev", day()).unwrap().unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(cache.list_devices().unwrap(), vec!["dev".to_string()]);
    cache.prune(&BTreeSet::new()).unwrap();
    assert!(cache.read_day("dev", day()).unwrap().is_none());
}

#[test]
fn corrupt_cache_is_an_error() {
    let temp = TempDir::new("corrupt");
    let cache = Cache::at(&temp.path);
    let path = cache.day_path("dev", day());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"{not json}\n").unwrap();
    assert!(cache.read_day("dev", day()).is_err());
}

#[test]
fn cache_without_digest_is_rejected() {
    // 舊格式沒有檔尾摘要: 讀取失敗 → 呼叫端重新下載(一次性遷移)
    let temp = TempDir::new("nodigest");
    let cache = Cache::at(&temp.path);
    let path = cache.day_path("dev", day());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut bytes = serde_json::to_vec(&record(100)).unwrap();
    bytes.push(b'\n');
    std::fs::write(&path, bytes).unwrap();
    assert!(cache.read_day("dev", day()).is_err());
}

#[test]
fn truncated_cache_is_rejected() {
    let temp = TempDir::new("truncated");
    let cache = Cache::at(&temp.path);
    cache
        .write_day("dev", day(), &[record(100), record(200)])
        .unwrap();
    let path = cache.day_path("dev", day());
    let bytes = std::fs::read(&path).unwrap();
    let first_line = bytes.iter().position(|byte| *byte == b'\n').unwrap() + 1;
    std::fs::write(&path, &bytes[..first_line]).unwrap();
    assert!(cache.read_day("dev", day()).is_err());
}

#[test]
fn tampered_cache_is_rejected() {
    let temp = TempDir::new("tampered");
    let cache = Cache::at(&temp.path);
    cache.write_day("dev", day(), &[record(100)]).unwrap();
    let path = cache.day_path("dev", day());
    let mut bytes = std::fs::read(&path).unwrap();
    // 仍是合法 JSON, 但內容與摘要不符
    let position = bytes
        .windows(3)
        .position(|window| window == b"\"m\"")
        .unwrap();
    bytes[position + 1] = b'n';
    std::fs::write(&path, bytes).unwrap();
    assert!(cache.read_day("dev", day()).is_err());
}

#[test]
fn state_roundtrip_and_idempotent_ids() {
    let mut state = SyncState::default();
    let id = state.ensure_device_id().unwrap();
    assert!(!id.is_empty());
    assert_eq!(state.ensure_device_id().unwrap(), id);
    let salt = state.ensure_salt().unwrap();
    assert_eq!(state.ensure_salt().unwrap(), salt);
    let json = serde_json::to_string(&state).unwrap();
    let back: SyncState = serde_json::from_str(&json).unwrap();
    assert_eq!(back.device_id, id);
}

#[test]
fn existing_parent_permissions_are_preserved() {
    let temp = TempDir::new("perms");
    let dir = temp.path.join("existing");
    std::fs::create_dir_all(&dir).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        write_private_atomic(&dir.join("file.json"), b"data").unwrap();
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
    }
    #[cfg(not(unix))]
    write_private_atomic(&dir.join("file.json"), b"data").unwrap();
}

#[test]
fn new_directories_are_private() {
    let temp = TempDir::new("newdir");
    let path = temp.path.join("a").join("b").join("file.json");
    write_private_atomic(&path, b"x").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(path.parent().unwrap())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
    }
}

#[test]
fn atomic_write_replaces_content() {
    let temp = TempDir::new("atomic");
    let path = temp.path.join("nested").join("file.json");
    write_private_atomic(&path, b"first").unwrap();
    write_private_atomic(&path, b"second").unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"second");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}
