//! 端到端測試: 記憶體中的迷你 WebDAV 伺服器 + 兩台模擬裝置
//!
//! 不需要網路、憑證或使用者的真實目錄; 每台裝置有自己的快取與狀態。

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use zeroize::Zeroizing;

use super::*;
use crate::model::AppKind;
use crate::sync::crypto;
use crate::sync::webdav::{HttpRequest, HttpResponse, Precondition, Transport, WebDav};

const BASE: &str = "https://dav.example.com/dav/";
const PASS: &str = "test passphrase";
const TS: i64 = 1_796_500_000;
const NOW: i64 = TS + 3_600;

// ─── 迷你 WebDAV 伺服器 ──────────────────────────────────────

#[derive(Default)]
struct FakeDav {
    dirs: BTreeSet<String>,
    files: BTreeMap<String, Vec<u8>>,
    etags: BTreeMap<String, String>,
    /// 模擬「清單看得到、GET 卻 404」的不一致伺服器
    hidden: BTreeSet<String>,
    /// 模擬 GET 暫時失敗(500)的檔案
    failing: BTreeSet<String>,
    /// 模擬 PUT 暫時失敗(500)的檔案
    reject_puts: BTreeSet<String>,
    counter: u64,
    /// GET 次數(用來確認沒有新用量時不連網)
    gets: u64,
}

impl FakeDav {
    fn handle(&mut self, request: HttpRequest) -> HttpResponse {
        let path = request
            .url
            .strip_prefix(BASE)
            .unwrap_or("")
            .trim_end_matches('/')
            .to_string();
        match request.method.as_str() {
            "MKCOL" => self.mkcol(&path),
            "PROPFIND" => self.propfind(&path),
            "GET" => self.get(&path),
            "PUT" => self.put(&path, &request),
            _ => response(405),
        }
    }

    fn mkcol(&mut self, path: &str) -> HttpResponse {
        if self.dirs.contains(path) {
            return response(405);
        }
        if let Some(parent) = path.rsplit_once('/').map(|(parent, _)| parent)
            && !self.dirs.contains(parent)
        {
            return response(409);
        }
        self.dirs.insert(path.to_string());
        response(201)
    }

    fn children(&self, path: &str) -> (Vec<String>, Vec<String>) {
        let prefix = if path.is_empty() {
            String::new()
        } else {
            format!("{path}/")
        };
        let direct = |candidate: &str| {
            candidate != path
                && candidate.starts_with(&prefix)
                && !candidate[prefix.len()..].contains('/')
        };
        let dirs = self
            .dirs
            .iter()
            .filter(|dir| direct(dir))
            .cloned()
            .collect();
        let files = self
            .files
            .keys()
            .filter(|file| direct(file))
            .cloned()
            .collect();
        (dirs, files)
    }

    fn propfind(&self, path: &str) -> HttpResponse {
        if !path.is_empty() && !self.dirs.contains(path) {
            return response(404);
        }
        let (dirs, files) = self.children(path);
        let mut xml =
            String::from(r#"<?xml version="1.0" encoding="utf-8"?><d:multistatus xmlns:d="DAV:">"#);
        for dir in dirs {
            xml.push_str(&format!(
                r#"<d:response><d:href>{BASE}{dir}/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop></d:propstat></d:response>"#
            ));
        }
        for file in files {
            let etag = self.etags.get(&file).cloned().unwrap_or_default();
            xml.push_str(&format!(
                r#"<d:response><d:href>{BASE}{file}</d:href><d:propstat><d:prop><d:resourcetype/><d:getetag>{etag}</d:getetag></d:prop></d:propstat></d:response>"#
            ));
        }
        xml.push_str("</d:multistatus>");
        HttpResponse {
            status: 207,
            headers: Vec::new(),
            body: xml.into_bytes(),
        }
    }

    fn get(&mut self, path: &str) -> HttpResponse {
        self.gets += 1;
        if self.failing.contains(path) {
            return response(500);
        }
        if self.hidden.contains(path) {
            return response(404);
        }
        match self.files.get(path) {
            Some(body) => HttpResponse {
                status: 200,
                headers: vec![(
                    "ETag".to_string(),
                    self.etags.get(path).cloned().unwrap_or_default(),
                )],
                body: body.clone(),
            },
            None => response(404),
        }
    }

    fn put(&mut self, path: &str, request: &HttpRequest) -> HttpResponse {
        if self.reject_puts.contains(path) {
            return response(500);
        }
        if let Some(parent) = path.rsplit_once('/').map(|(parent, _)| parent)
            && !self.dirs.contains(parent)
        {
            return response(409);
        }
        let header = |name: &str| {
            request
                .headers
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.clone())
        };
        let current = self.etags.get(path).cloned();
        if header("If-None-Match").as_deref() == Some("*") && current.is_some() {
            return response(412);
        }
        if let Some(expected) = header("If-Match")
            && current.as_deref() != Some(expected.as_str())
        {
            return response(412);
        }
        self.counter += 1;
        // 刻意模仿不帶引號的非標準伺服器(如堅果雲)
        let etag = self.counter.to_string();
        self.files.insert(path.to_string(), request.body.clone());
        self.etags.insert(path.to_string(), etag.clone());
        HttpResponse {
            status: 201,
            headers: vec![("ETag".to_string(), etag)],
            body: Vec::new(),
        }
    }
}

fn response(status: u16) -> HttpResponse {
    HttpResponse {
        status,
        headers: Vec::new(),
        body: Vec::new(),
    }
}

struct FakeTransport {
    dav: Arc<Mutex<FakeDav>>,
}

impl Transport for FakeTransport {
    fn send(&self, request: HttpRequest) -> Result<HttpResponse, AppError> {
        Ok(self.dav.lock().unwrap().handle(request))
    }
}

// ─── 模擬裝置 ───────────────────────────────────────────────

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("tokrs-e2e-{}-{tag}-{unique}", std::process::id()));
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

struct Device {
    remote: remote::Remote,
    state: SyncState,
    cache: state::Cache,
    _temp: TempDir,
}

fn device(shared: &Arc<Mutex<FakeDav>>, id: &str) -> Device {
    let temp = TempDir::new(id);
    let dav = WebDav::with_transport(
        Arc::new(FakeTransport {
            dav: Arc::clone(shared),
        }),
        BASE,
        "user",
        "password",
    );
    let salt = crypto::random_salt().unwrap();
    let remote = remote::Remote::new(dav, Zeroizing::new(PASS.to_string()), salt);
    let state = SyncState {
        device_id: id.to_string(),
        ..SyncState::default()
    };
    Device {
        remote,
        state,
        cache: state::Cache::at(temp.path.join("cache")),
        _temp: temp,
    }
}

impl Device {
    fn sync(&mut self, local: Vec<UsageEntry>, name: &str) -> SyncOutcome {
        sync_with(
            &mut self.remote,
            &mut self.state,
            &self.cache,
            local,
            name,
            NOW,
        )
        .unwrap()
    }
}

fn entry(input: u64) -> UsageEntry {
    entry_at(TS, input)
}

fn entry_at(ts: i64, input: u64) -> UsageEntry {
    UsageEntry::new(
        AppKind::Claude,
        "claude-sonnet-4-5".to_string(),
        Some("session-1".to_string()),
        ts,
        input,
        10,
        0,
        0,
        None,
    )
}

/// 合併某裝置快取中的全部紀錄後, 輸入 token 總數
fn merged_input_tokens(device: &Device) -> u64 {
    merged_input_tokens_with_local(device, Vec::new())
}

/// 合併快取與指定本機條目後的輸入 token 總數(模擬 `--merged`)
fn merged_input_tokens_with_local(device: &Device, local: Vec<UsageEntry>) -> u64 {
    let cached = device.cache.read_all().unwrap();
    merge::merge_with_local(local, cached, &device.state.devices)
        .iter()
        .map(|item| item.entry.input_tokens)
        .sum()
}

// ─── 測試 ───────────────────────────────────────────────────

#[test]
fn two_devices_accumulate() {
    let shared = Arc::new(Mutex::new(FakeDav::default()));
    let mut alpha = device(&shared, "device-alpha");
    let mut beta = device(&shared, "device-beta");

    alpha.sync(vec![entry(1_000_000_000)], "alpha");
    beta.sync(vec![entry(2_000_000_000)], "beta");
    alpha.sync(Vec::new(), "alpha");

    // 兩台裝置的快取都含對方的紀錄, 合計一致
    assert_eq!(merged_input_tokens(&alpha), 3_000_000_000);
    assert_eq!(merged_input_tokens(&beta), 3_000_000_000);
}

#[test]
fn overlapping_records_count_once() {
    let shared = Arc::new(Mutex::new(FakeDav::default()));
    let mut alpha = device(&shared, "device-alpha");
    let mut beta = device(&shared, "device-beta");

    let same = entry(1_000_000_000);
    alpha.sync(vec![same.clone()], "alpha");
    beta.sync(vec![same], "beta");
    alpha.sync(Vec::new(), "alpha");

    assert_eq!(merged_input_tokens(&alpha), 1_000_000_000);
}

#[test]
fn parser_change_does_not_double_count() {
    let shared = Arc::new(Mutex::new(FakeDav::default()));
    let mut alpha = device(&shared, "device-alpha");

    let first = entry(1_000_000_000).with_entry_id("message-1");
    alpha.sync(vec![first], "alpha");
    // parser 改版: 同一則訊息得出不同 model 與 token, 但上游穩定 id 不變
    let second = UsageEntry::new(
        AppKind::Claude,
        "claude-opus-4".to_string(),
        Some("session-1".to_string()),
        TS,
        2_000_000_000,
        20,
        0,
        0,
        None,
    )
    .with_entry_id("message-1");
    alpha.sync(vec![second], "alpha");

    // 同一鍵逐欄 max 合併: 只算一次, 不會新舊兩筆相加
    assert_eq!(merged_input_tokens(&alpha), 2_000_000_000);
}

#[test]
fn remote_history_survives_local_log_cleanup() {
    let shared = Arc::new(Mutex::new(FakeDav::default()));
    let mut alpha = device(&shared, "device-alpha");
    let mut beta = device(&shared, "device-beta");

    alpha.sync(vec![entry(1_000_000_000)], "alpha");
    // 本機日誌被清空後再同步: 遠端日檔案必須保持原樣
    alpha.sync(Vec::new(), "alpha");
    beta.sync(Vec::new(), "beta");

    assert_eq!(merged_input_tokens(&beta), 1_000_000_000);
}

#[test]
fn repeated_sync_is_idempotent() {
    let shared = Arc::new(Mutex::new(FakeDav::default()));
    let mut alpha = device(&shared, "device-alpha");
    let local = vec![entry(1_000_000_000)];

    let first = alpha.sync(local.clone(), "alpha");
    let second = alpha.sync(local, "alpha");

    assert_eq!(first.pushed, 1);
    assert_eq!(second.pushed, 0);
    assert_eq!(merged_input_tokens(&alpha), 1_000_000_000);
}

#[test]
fn same_day_second_push_after_pull_merges() {
    let shared = Arc::new(Mutex::new(FakeDav::default()));
    let mut alpha = device(&shared, "device-alpha");

    alpha.sync(vec![entry(1_000_000_000)], "alpha");
    // 第二次同步會先拉取自己的日檔(ETag 表示不同), 再推送新紀錄:
    // 這裡曾因 If-Match 送出無引號的 ETag 而永久 412。
    alpha.sync(vec![entry(2_000_000_000)], "alpha");

    assert_eq!(merged_input_tokens(&alpha), 3_000_000_000);

    let mut beta = device(&shared, "device-beta");
    beta.sync(Vec::new(), "beta");
    assert_eq!(merged_input_tokens(&beta), 3_000_000_000);
}

#[test]
fn unexpected_device_directory_names_are_ignored() {
    let shared = Arc::new(Mutex::new(FakeDav::default()));
    let mut alpha = device(&shared, "device-alpha");
    alpha.sync(vec![entry(1_000_000_000)], "alpha");

    // 伺服器可回傳任意目錄名; 非裝置 id 格式者一律忽略
    shared
        .lock()
        .unwrap()
        .dirs
        .insert("tokrs/evil dir".to_string());
    let mut beta = device(&shared, "device-beta");
    let outcome = beta.sync(Vec::new(), "beta");
    assert_eq!(outcome.devices, 1);
}

#[test]
fn failed_device_meta_upload_is_retried() {
    let shared = Arc::new(Mutex::new(FakeDav::default()));
    let mut alpha = device(&shared, "device-alpha");
    alpha.sync(Vec::new(), "alpha");

    // 改名上傳失敗一次: 不可把新名字記成已同步
    shared
        .lock()
        .unwrap()
        .reject_puts
        .insert("tokrs/device-alpha/device.enc".to_string());
    alpha.sync(Vec::new(), "renamed");
    assert_eq!(
        alpha.state.devices.get("device-alpha").map(String::as_str),
        Some("alpha")
    );

    // 恢復後下一次同步必須重試並成功
    shared.lock().unwrap().reject_puts.clear();
    alpha.sync(Vec::new(), "renamed");
    let meta = alpha
        .remote
        .read_device_meta("device-alpha")
        .unwrap()
        .unwrap();
    assert_eq!(meta.name, "renamed");
}

#[test]
fn failed_pull_does_not_overwrite_remote_with_stale_cache() {
    let shared = Arc::new(Mutex::new(FakeDav::default()));
    let mut alpha = device(&shared, "device-alpha");
    alpha.sync(vec![entry(1_000_000_000)], "alpha");

    let day = utc_day(TS).unwrap();
    let path = format!("tokrs/device-alpha/usage-{day}.enc");
    // 模擬「上次 PUT 成功, 但 state 與快取在被保存前中斷」:
    // 遠端已有第二筆紀錄, 本機快取仍只有第一筆。
    alpha
        .remote
        .write_day(
            "device-alpha",
            day,
            &[
                merge::SyncRecord::from_entry(&entry(1_000_000_000)),
                merge::SyncRecord::from_entry(&entry_at(TS, 2_000_000_000)),
            ],
            Precondition::Any,
        )
        .unwrap();
    let remote_before = shared.lock().unwrap().files.get(&path).cloned().unwrap();

    shared.lock().unwrap().failing.insert(path.clone());
    alpha.sync(vec![entry_at(TS + 1, 3_000_000_000)], "alpha");

    // 拉取失敗時不得用較舊的快取回寫, 否則遠端獨有的紀錄會消失
    assert_eq!(
        shared.lock().unwrap().files.get(&path).cloned().unwrap(),
        remote_before
    );
}

#[test]
fn listed_file_missing_on_get_is_not_marked_synced() {
    let shared = Arc::new(Mutex::new(FakeDav::default()));
    let mut alpha = device(&shared, "device-alpha");
    alpha.sync(vec![entry(1_000_000_000)], "alpha");

    // 清單仍列出用量檔, 但 GET 回 404(device.enc 仍可讀, 口令驗證會通過)
    {
        let mut dav = shared.lock().unwrap();
        for path in dav
            .files
            .keys()
            .filter(|path| path.contains("usage-"))
            .cloned()
            .collect::<Vec<_>>()
        {
            dav.hidden.insert(path);
        }
    }

    let mut beta = device(&shared, "device-beta");
    beta.sync(Vec::new(), "beta");

    assert!(beta.state.remote.keys().all(|key| !key.contains("usage-")));
    assert!(beta.cache.read_all().unwrap().is_empty());
}

#[test]
fn missing_cache_is_refetched_even_when_remote_is_unchanged() {
    let shared = Arc::new(Mutex::new(FakeDav::default()));
    let mut alpha = device(&shared, "device-alpha");
    alpha.sync(vec![entry(1_000_000_000)], "alpha");

    // 快取被外部刪除, 但 state.remote 仍記著 ETag: 舊行為會跳過下載,
    // 合併檢視從此少一筆, 直到遠端剛好變更。
    let day = utc_day(TS).unwrap();
    std::fs::remove_file(alpha.cache.day_path("device-alpha", day)).unwrap();
    alpha.sync(Vec::new(), "alpha");

    assert_eq!(merged_input_tokens(&alpha), 1_000_000_000);
}

#[test]
fn stale_cache_cannot_overwrite_remote_history() {
    let shared = Arc::new(Mutex::new(FakeDav::default()));
    let mut alpha = device(&shared, "device-alpha");
    let first = entry(1_000_000_000);
    alpha.sync(vec![first.clone(), entry_at(TS, 2_000_000_000)], "alpha");

    // 模擬快取被外部截斷成只剩第一筆, 而 state.remote 仍與遠端一致。
    let day = utc_day(TS).unwrap();
    alpha
        .cache
        .write_day(
            "device-alpha",
            day,
            &[merge::SyncRecord::from_entry(&first)],
        )
        .unwrap();
    alpha.sync(vec![entry_at(TS + 1, 3_000_000_000)], "alpha");

    // 推送前必須先取遠端為基準: 遠端獨有的第二筆不可被較舊的快取覆蓋。
    let mut beta = device(&shared, "device-beta");
    beta.sync(Vec::new(), "beta");
    assert_eq!(merged_input_tokens(&beta), 6_000_000_000);
}

#[test]
fn truncated_cache_is_repaired_by_next_sync() {
    let shared = Arc::new(Mutex::new(FakeDav::default()));
    let mut alpha = device(&shared, "device-alpha");
    alpha.sync(
        vec![entry(1_000_000_000), entry_at(TS, 2_000_000_000)],
        "alpha",
    );

    // 快取「存在但無效」(截斷且缺摘要): 沒有新用量也必須重抓,
    // 否則 --merged 會持續漏計。
    let day = utc_day(TS).unwrap();
    let path = alpha.cache.day_path("device-alpha", day);
    let bytes = std::fs::read(&path).unwrap();
    let first_line = bytes.iter().position(|byte| *byte == b'\n').unwrap() + 1;
    std::fs::write(&path, &bytes[..first_line]).unwrap();

    alpha.sync(Vec::new(), "alpha");
    assert_eq!(merged_input_tokens(&alpha), 3_000_000_000);
}

#[test]
fn sync_without_new_usage_does_not_download_history() {
    let shared = Arc::new(Mutex::new(FakeDav::default()));
    let mut alpha = device(&shared, "device-alpha");
    // 三天的歷史: 舊行為每次同步會逐日 GET, 即使完全沒有新用量。
    let history = vec![
        entry_at(TS, 1_000_000_000),
        entry_at(TS - 86_400, 2_000_000_000),
        entry_at(TS - 2 * 86_400, 3_000_000_000),
    ];
    alpha.sync(history.clone(), "alpha");

    let before = shared.lock().unwrap().gets;
    alpha.sync(history, "alpha");
    let after = shared.lock().unwrap().gets;

    // 只剩口令驗證的一次 GET; 歷史日檔不再逐一重下載。
    assert_eq!(after - before, 1);
}

#[test]
fn missing_device_name_is_refreshed() {
    let shared = Arc::new(Mutex::new(FakeDav::default()));
    let mut alpha = device(&shared, "device-alpha");
    alpha.sync(vec![entry(1_000_000_000)], "alpha");

    let mut beta = device(&shared, "device-beta");
    beta.sync(Vec::new(), "beta");
    assert_eq!(
        beta.state.devices.get("device-alpha").map(String::as_str),
        Some("alpha")
    );

    // 顯示名快取遺失時, 即使 device.enc 沒變也要重抓。
    beta.state.devices.clear();
    beta.sync(Vec::new(), "beta");
    assert_eq!(
        beta.state.devices.get("device-alpha").map(String::as_str),
        Some("alpha")
    );
}

#[test]
fn merged_view_is_consistent_across_devices() {
    let shared = Arc::new(Mutex::new(FakeDav::default()));
    let mut alpha = device(&shared, "device-alpha");
    let mut beta = device(&shared, "device-beta");
    // 同一上游訊息在兩台裝置上解析出不同 token 數
    let a = entry(100).with_entry_id("msg-1");
    let b = entry(150).with_entry_id("msg-1");

    alpha.sync(vec![a.clone()], "alpha");
    beta.sync(vec![b.clone()], "beta");
    alpha.sync(vec![a.clone()], "alpha");
    beta.sync(vec![b.clone()], "beta");

    // 兩邊的合併檢視都應收斂到同一鍵的逐欄 max
    assert_eq!(merged_input_tokens_with_local(&alpha, vec![a]), 150);
    assert_eq!(merged_input_tokens_with_local(&beta, vec![b]), 150);
}

#[test]
fn unreadable_remote_day_is_counted_as_failed() {
    let shared = Arc::new(Mutex::new(FakeDav::default()));
    let mut alpha = device(&shared, "device-alpha");
    alpha.sync(vec![entry(1_000_000_000)], "alpha");
    let path = {
        let dav = shared.lock().unwrap();
        dav.files
            .keys()
            .find(|path| path.contains("usage-"))
            .cloned()
            .unwrap()
    };
    shared.lock().unwrap().hidden.insert(path);

    // 本機沒有該日的紀錄可推, 但拉取失敗本身也要讓退出碼非零。
    let mut beta = device(&shared, "device-beta");
    let outcome = beta.sync(Vec::new(), "beta");
    assert_eq!(outcome.failed, 1);
}

#[test]
fn out_of_range_local_records_are_not_pushed() {
    let shared = Arc::new(Mutex::new(FakeDav::default()));
    let mut alpha = device(&shared, "device-alpha");

    // 未來時間戳(時鐘偏差)的紀錄會被 validate 拒絕, 不可上傳
    let outcome = alpha.sync(vec![entry_at(NOW + 30 * 86_400, 1_000_000_000)], "alpha");

    assert_eq!(outcome.pushed, 0);
    assert!(
        shared
            .lock()
            .unwrap()
            .files
            .keys()
            .all(|path| !path.contains("usage-"))
    );
}

#[test]
fn skipped_push_is_counted_as_failed() {
    let shared = Arc::new(Mutex::new(FakeDav::default()));
    let mut alpha = device(&shared, "device-alpha");
    alpha.sync(vec![entry(1_000_000_000)], "alpha");

    // 讓遠端檔案看起來有變更, 但 GET 一律 404:
    // 本輪拉不到, 推送必須跳過且計為失敗。
    let path = {
        let dav = shared.lock().unwrap();
        dav.files
            .keys()
            .find(|path| path.contains("usage-"))
            .cloned()
            .unwrap()
    };
    {
        let mut dav = shared.lock().unwrap();
        dav.etags.insert(path.clone(), "changed".to_string());
        dav.hidden.insert(path);
    }

    let outcome = alpha.sync(vec![entry(2_000_000_000)], "alpha");
    assert_eq!(outcome.failed, 1);
    assert_eq!(outcome.pushed, 0);
}

#[test]
fn missing_listed_file_does_not_bypass_passphrase_check() {
    let shared = Arc::new(Mutex::new(FakeDav::default()));
    let mut alpha = device(&shared, "device-alpha");
    alpha.sync(vec![entry(1_000_000_000)], "alpha");

    // 只藏用量檔: 舊行為會在 404 時直接判定口令正確。
    {
        let mut dav = shared.lock().unwrap();
        for path in dav
            .files
            .keys()
            .filter(|path| path.contains("usage-"))
            .cloned()
            .collect::<Vec<_>>()
        {
            dav.hidden.insert(path);
        }
    }

    let temp = TempDir::new("verify");
    let dav = WebDav::with_transport(
        Arc::new(FakeTransport {
            dav: Arc::clone(&shared),
        }),
        BASE,
        "user",
        "password",
    );
    let salt = crypto::random_salt().unwrap();
    let mut intruder = remote::Remote::new(dav, Zeroizing::new("wrong".to_string()), salt);
    let devices = intruder.list().unwrap();
    assert!(verify_passphrase(&mut intruder, &devices).is_err());
    drop(temp);
}

#[test]
fn future_records_are_kept_in_cache() {
    let shared = Arc::new(Mutex::new(FakeDav::default()));
    let mut alpha = device(&shared, "device-alpha");
    let future_ts = NOW + 5 * 86_400;
    // alpha 的時鐘快了十天, 推送一筆對 beta 而言「未來」的紀錄
    sync_with(
        &mut alpha.remote,
        &mut alpha.state,
        &alpha.cache,
        vec![entry_at(future_ts, 1_000_000_000)],
        "alpha",
        NOW + 10 * 86_400,
    )
    .unwrap();

    let mut beta = device(&shared, "device-beta");
    beta.sync(Vec::new(), "beta");

    // 紀錄不可因時間戳越界而被丟棄; ETag 也不可被標記為已同步
    let cached = beta.cache.read_all().unwrap();
    assert!(
        cached
            .iter()
            .any(|(_, record)| record.input == 1_000_000_000)
    );
    assert!(beta.state.remote.keys().all(|key| !key.contains("usage-")));
}

#[test]
fn wrong_passphrase_sync_is_refused_before_writing() {
    let shared = Arc::new(Mutex::new(FakeDav::default()));
    let mut alpha = device(&shared, "device-alpha");
    alpha.sync(vec![entry(1_000_000_000)], "alpha");

    let temp = TempDir::new("intruder-sync");
    let dav = WebDav::with_transport(
        Arc::new(FakeTransport {
            dav: Arc::clone(&shared),
        }),
        BASE,
        "user",
        "password",
    );
    let salt = crypto::random_salt().unwrap();
    let mut intruder_remote = remote::Remote::new(dav, Zeroizing::new("wrong".to_string()), salt);
    let mut intruder_state = SyncState {
        device_id: "device-intruder".to_string(),
        ..SyncState::default()
    };
    let cache = state::Cache::at(temp.path.join("cache"));
    let result = sync_with(
        &mut intruder_remote,
        &mut intruder_state,
        &cache,
        vec![entry(5)],
        "intruder",
        NOW,
    );
    assert!(result.is_err());
    assert!(
        !shared
            .lock()
            .unwrap()
            .dirs
            .iter()
            .any(|dir| dir.contains("device-intruder"))
    );
}

#[test]
fn wrong_passphrase_cannot_read_remote() {
    let shared = Arc::new(Mutex::new(FakeDav::default()));
    let mut alpha = device(&shared, "device-alpha");
    alpha.sync(vec![entry(1_000_000_000)], "alpha");

    let temp = TempDir::new("intruder");
    let dav = WebDav::with_transport(
        Arc::new(FakeTransport {
            dav: Arc::clone(&shared),
        }),
        BASE,
        "user",
        "password",
    );
    let salt = crypto::random_salt().unwrap();
    let mut intruder = remote::Remote::new(dav, Zeroizing::new("wrong".to_string()), salt);
    let devices = intruder.list().unwrap();
    let (day, meta) = devices[0].days.iter().next().unwrap();
    assert!(intruder.read_day(&devices[0].device, *day, meta).is_err());
    drop(temp);
}
