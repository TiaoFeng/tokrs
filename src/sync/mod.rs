//! WebDAV 多裝置同步
//!
//! 設計要點:
//!
//! - 伺服器只保管密文, 合併永遠在客戶端做;
//! - 每台裝置只寫自己的目錄, 沒有共享可變檔案, 天生無寫入衝突;
//! - 用量是事實集合, 合併是冪等的聯集, 重傳與亂序都安全;
//! - 日檔案只增不減: 本機日誌被清理後, 遠端歷史不會跟著消失。
//!
//! 同步的是原始用量紀錄(app、模型、時間、token 計數、自報成本), 不含
//! session id、路徑或提示詞; 價格在本機用 `pricing.json` 即時計算。

pub mod config;
pub mod crypto;
pub mod merge;
pub mod remote;
pub mod state;
pub mod webdav;

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::PathBuf;

use chrono::NaiveDate;

use crate::apps;
use crate::error::{AppError, io_err, webdav_err};
use crate::io::progress::Progress;
use crate::model::{AppKind, UsageEntry};
use merge::SyncRecord;
use remote::DeviceMeta;
use state::SyncState;
use webdav::RemoteMeta;

/// 一次同步的結果
#[derive(Debug, Clone, Copy, Default)]
pub struct SyncOutcome {
    /// 重新下載的遠端檔案數
    pub pulled: usize,
    /// 上傳的日檔案數
    pub pushed: usize,
    /// 推送失敗(前置條件衝突或其他錯誤)的檔案數
    pub failed: usize,
    /// 遠端看到的裝置數
    pub devices: usize,
}

/// pull 階段的一個工作項
enum PullWork {
    /// 某裝置某日的用量檔
    Day {
        device: String,
        day: NaiveDate,
        meta: RemoteMeta,
        key: String,
    },
    /// 某裝置的中介資料
    Meta {
        device: String,
        meta: RemoteMeta,
        key: String,
    },
}

/// 確保進度條在提前返回(含 `?`)時也收尾
struct FinishOnDrop<'a>(Option<&'a Progress>);

impl Drop for FinishOnDrop<'_> {
    fn drop(&mut self) {
        if let Some(progress) = self.0 {
            progress.finish();
        }
    }
}

/// 有進度條時透過它印警告(避免被重繪覆蓋), 否則直接輸出
fn sync_warn(progress: Option<&Progress>, message: &str) {
    match progress {
        Some(progress) => progress.warn(message),
        None => eprintln!("{message}"),
    }
}

/// 執行一次同步: 先拉後推
pub fn run(insecure: bool) -> Result<SyncOutcome, AppError> {
    let config = config::SyncConfig::load()?;
    let url = config::normalize_url(&config.url, insecure)?;
    let password = config::webdav_password()?;
    let (passphrase, passphrase_source) = config::passphrase_with_source()?;
    let _lock = SyncLock::acquire()?;

    let mut state = SyncState::load()?;
    let cache = state::Cache::open()?;
    let previous_id = state.device_id.clone();
    let previous_salt = state.kdf_salt.clone();
    state.ensure_device_id()?;
    let salt = state.ensure_salt()?;
    // 裝置 id 與鹽值必須在任何遠端寫入前落盤: 同步中途失敗時, 這次上傳的
    // 檔案才不會變成下次執行(新 id)無法再更新的孤兒目錄。
    if state.device_id != previous_id || state.kdf_salt != previous_salt {
        state.save()?;
    }
    let dav = webdav::WebDav::new(&url, &config.account, &password);
    let mut remote = remote::Remote::new(dav, passphrase.clone(), salt);
    // 首次建立 vault(遠端完全沒有任何檔案): 口令將成為唯一口令, 日後無法更換。
    // 這裡在任何寫入之前把關; 遠端已有資料時改用 verify_passphrase 驗證。
    if remote.list()?.is_empty() {
        match passphrase_source {
            config::SecretSource::Tty => {
                let again = config::confirm_passphrase()?;
                if *again != *passphrase {
                    return Err(crate::error::crypto_err(
                        "sync",
                        "passphrases do not match; nothing was written",
                    ));
                }
            }
            config::SecretSource::Env => {
                eprintln!(
                    ">_: warning: this first sync creates the remote vault with the passphrase from ${}; it becomes the only passphrase and cannot be changed later. If it is mistyped, delete the remote 'tokrs/' directory and start over",
                    config::SYNC_PASSPHRASE_ENV
                );
            }
        }
    }
    let local = apps::collect(&AppKind::ALL, None)?;
    let device_name = config
        .device_name
        .clone()
        .unwrap_or_else(config::default_device_name);
    let now = state::now_epoch();
    let outcome = sync_with(&mut remote, &mut state, &cache, local, &device_name, now)?;
    state.last_sync = Some(now);
    state.save()?;
    Ok(outcome)
}

/// 同步核心: 拉取遠端 → 合併本機 → 推送差異
///
/// 遠端與快取都可注入, 端到端測試因此不需要網路或真實憑證。
fn sync_with(
    remote: &mut remote::Remote,
    state: &mut SyncState,
    cache: &state::Cache,
    local: Vec<UsageEntry>,
    device_name: &str,
    now: i64,
) -> Result<SyncOutcome, AppError> {
    let device = state.ensure_device_id()?;
    remote.ensure_root()?;
    crate::io::progress::stderr_note("sync: listing remote files");
    let devices = remote.list()?;
    // 先確認口令能解開遠端資料, 再進行任何寫入
    verify_passphrase(remote, &devices)?;

    // ---- pull ----
    // 先算出需要下載的檔案, 進度條才有總數
    let mut work: Vec<PullWork> = Vec::new();
    let mut live: BTreeSet<String> = BTreeSet::new();
    for dev in &devices {
        for (day, meta) in &dev.days {
            let key = state::day_key(&dev.device, *day);
            live.insert(key.clone());
            // 快取檔遺失或內容無效(含舊格式、截斷)時, 即使 ETag 沒變也必須
            // 重抓: 否則推送階段只有殘缺的快取可用, 合併檢視也會漏計。
            let cache_valid = matches!(cache.read_day(&dev.device, *day), Ok(Some(_)));
            if !cache_valid || remote::remote_changed(state.remote.get(&key), meta) {
                work.push(PullWork::Day {
                    device: dev.device.clone(),
                    day: *day,
                    meta: meta.clone(),
                    key,
                });
            }
        }
        if let Some(meta) = &dev.meta {
            let key = state::meta_key(&dev.device);
            live.insert(key.clone());
            // 顯示名缺失時一併重抓, 讓裝置清單能自我修復。
            if remote::remote_changed(state.remote.get(&key), meta)
                || !state.devices.contains_key(&dev.device)
            {
                work.push(PullWork::Meta {
                    device: dev.device.clone(),
                    meta: meta.clone(),
                    key,
                });
            }
        }
    }

    let mut pulled = 0;
    // 本輪拉取失敗(或清單有、內容卻拿不到)的日檔案: 快取可能落後於遠端,
    // 推送階段必須跳過, 否則會用較舊的內容覆蓋遠端歷史。
    let mut unavailable: BTreeSet<String> = BTreeSet::new();
    // 失敗的檔案鍵(去重): 同一檔案在拉取與推送各失敗一次也只算一個。
    let mut failed: BTreeSet<String> = BTreeSet::new();
    let pull_progress = (!work.is_empty()).then(|| Progress::start_items("sync pull", work.len()));
    {
        let _finish = FinishOnDrop(pull_progress.as_ref());
        for item in work {
            match item {
                PullWork::Day {
                    device,
                    day,
                    meta,
                    key,
                } => match remote.read_day(&device, day, &meta) {
                    Ok(Some(records)) => {
                        pull_into_cache(cache, &device, day, &records, &key)?;
                        // 只有全部紀錄都通過時間範圍檢查才記下 ETag; 否則下次
                        // 重新拉取並提示, 避免把被裁掉的資料當成已同步。
                        if records.iter().all(|record| record.validate(now).is_ok()) {
                            state.remote.insert(key, remote::state_record(&meta));
                        } else {
                            sync_warn(
                                pull_progress.as_ref(),
                                &format!(
                                    ">_: '{key}' has out-of-range records; it will be re-checked next sync"
                                ),
                            );
                        }
                        pulled += 1;
                    }
                    Ok(None) => {
                        unavailable.insert(key.clone());
                        failed.insert(key.clone());
                        sync_warn(
                            pull_progress.as_ref(),
                            &format!(">_: listed file '{key}' is missing; retrying next sync"),
                        );
                    }
                    Err(err) => {
                        unavailable.insert(key.clone());
                        failed.insert(key.clone());
                        sync_warn(
                            pull_progress.as_ref(),
                            &format!(">_: failed to pull '{key}': {err}"),
                        );
                    }
                },
                PullWork::Meta { device, meta, key } => match remote.read_device_meta(&device) {
                    Ok(Some(device_meta)) => {
                        state.devices.insert(device, device_meta.name);
                        state.remote.insert(key, remote::state_record(&meta));
                    }
                    Ok(None) => {}
                    Err(err) => sync_warn(
                        pull_progress.as_ref(),
                        &format!(">_: failed to read '{key}': {err}"),
                    ),
                },
            }
            if let Some(progress) = &pull_progress {
                progress.item_done();
            }
        }
    }

    // 遠端已刪除的檔案不留在本機快取, 否則會復活已刪除的資料
    state.remote.retain(|key, _| live.contains(key));
    cache.prune(&live)?;

    // ---- push ----
    // 只有遠端 meta 仍存在時才沿用已記住的顯示名; 遠端被刪除時要重新建立。
    let own_meta_exists = devices
        .iter()
        .any(|dev| dev.device == device && dev.meta.is_some());
    let remote_own_name = if own_meta_exists {
        state.devices.get(&device).cloned()
    } else {
        None
    };
    let mut pushed = 0;

    let mut by_day: BTreeMap<NaiveDate, Vec<SyncRecord>> = BTreeMap::new();
    let mut skipped = 0usize;
    for entry in &local {
        let record = SyncRecord::from_entry(entry);
        if record.validate(now).is_err() {
            skipped += 1;
            continue;
        }
        if let Some(day) = utc_day(record.ts) {
            by_day.entry(day).or_default().push(record);
        }
    }
    if skipped > 0 {
        eprintln!(
            ">_: skipped {skipped} local record(s) outside the valid range (check the clock)"
        );
    }

    let push_total = by_day.len();
    let push_progress = (push_total > 0).then(|| Progress::start_items("sync push", push_total));
    {
        let _finish = FinishOnDrop(push_progress.as_ref());
        for (day, records) in by_day {
            // 以標籤區塊取代 continue, 確保每一輪都推進進度
            'day: {
                let key = state::day_key(&device, day);
                if unavailable.contains(&key) {
                    // 本輪拉取失敗: 快取可能落後於遠端, 寧可下次再推也不可覆蓋。
                    // 仍計為失敗, 否則退出碼會回報成功(集合去重, 不重複計算)。
                    failed.insert(key.clone());
                    sync_warn(
                        push_progress.as_ref(),
                        &format!(
                            ">_: skipped '{key}' because this sync could not refresh it from the remote"
                        ),
                    );
                    break 'day;
                }

                // 1) 先用快取算: 沒有新紀錄就不必碰遠端(沒有新用量時零下載)。
                let cached = match cache.read_day(&device, day) {
                    Ok(Some(cached)) => cached,
                    Ok(None) => Vec::new(),
                    Err(err) => {
                        sync_warn(
                            push_progress.as_ref(),
                            &format!(">_: discarding corrupted cache for '{key}': {err}"),
                        );
                        let _ = std::fs::remove_file(cache.day_path(&device, day));
                        Vec::new()
                    }
                };
                let tentative = merge::union_by_key(&cached, &records);
                if tentative == cached {
                    break 'day;
                }

                // 2) 真的要覆寫遠端 → 基準必須是遠端(快取可能落後/被截斷/被刪)。
                let Some(existing) = remote_baseline(
                    cache,
                    remote,
                    state,
                    &devices,
                    &device,
                    day,
                    &key,
                    &cached,
                    push_progress.as_ref(),
                )?
                else {
                    // 遠端有檔案但拉不下來: 寧可跳過, 也不能用本機內容覆蓋歷史
                    failed.insert(key.clone());
                    sync_warn(
                        push_progress.as_ref(),
                        &format!(">_: skipped '{key}' because the remote copy could not be read"),
                    );
                    break 'day;
                };
                let merged = merge::union_by_key(&existing, &records);
                if merged == existing {
                    break 'day;
                }
                remote.ensure_device_dir(&device)?;
                let fresh = devices
                    .iter()
                    .find(|dev| dev.device == device)
                    .and_then(|dev| dev.days.get(&day));
                let exists = fresh.is_some() || state.remote.contains_key(&key);
                let precondition = remote::precondition_for(fresh, state.remote.get(&key), exists);
                let hint = remote::precondition_hint(&precondition);
                match remote.write_day(&device, day, &merged, precondition) {
                    Ok(Some(meta)) => {
                        cache.write_day(&device, day, &merged)?;
                        state.remote.insert(key, remote::state_record(&meta));
                        pushed += 1;
                    }
                    Ok(None) => {
                        failed.insert(key.clone());
                        sync_warn(
                            push_progress.as_ref(),
                            &format!(">_: '{key}' changed concurrently; skipped{hint}"),
                        );
                    }
                    Err(err) => {
                        failed.insert(key.clone());
                        sync_warn(
                            push_progress.as_ref(),
                            &format!(">_: failed to push '{key}': {err}"),
                        );
                    }
                }
            }
            if let Some(progress) = &push_progress {
                progress.item_done();
            }
        }
    }

    // 本機裝置中介資料(顯示名有變或首次同步時上傳)
    //
    // 顯示名只在遠端確認一致或寫入成功後才記錄: 上傳失敗時保留舊名,
    // 下次同步才會重試改名, 而不是誤以為已同步。
    let mut name_synced = remote_own_name.as_deref() == Some(device_name);
    if !name_synced {
        remote.ensure_device_dir(&device)?;
        let meta_key = state::meta_key(&device);
        let created_at = match remote.read_device_meta(&device) {
            Ok(Some(meta)) => meta.created_at,
            _ => now,
        };
        let meta = DeviceMeta {
            v: 1,
            name: device_name.to_string(),
            created_at,
        };
        let fresh = devices
            .iter()
            .find(|dev| dev.device == device)
            .and_then(|dev| dev.meta.as_ref());
        let exists = fresh.is_some() || state.remote.contains_key(&meta_key);
        let precondition = remote::precondition_for(fresh, state.remote.get(&meta_key), exists);
        let hint = remote::precondition_hint(&precondition);
        match remote.write_device_meta(&device, &meta, precondition) {
            Ok(Some(meta)) => {
                state.remote.insert(meta_key, remote::state_record(&meta));
                name_synced = true;
            }
            Ok(None) => {
                failed.insert(meta_key);
                eprintln!(">_: device metadata changed concurrently; skipped{hint}");
            }
            Err(err) => {
                failed.insert(meta_key);
                eprintln!(">_: failed to write device metadata: {err}");
            }
        }
    }
    if name_synced {
        state.devices.insert(device, device_name.to_string());
    }

    Ok(SyncOutcome {
        pulled,
        pushed,
        failed: failed.len(),
        devices: devices.len(),
    })
}

/// 口令驗證: 遠端有任何檔案時, 至少要成功解開一個
///
/// 少了這道守衛, 錯誤口令會讓所有檔案因「版本沒變」而被跳過, 接著用
/// 錯口令新建 `device.enc` 與日檔案, 同一裝置的資料從此分裂成兩套。
/// 最多嘗試三個檔案, 避免全部損壞時一次下載整個 vault。
fn verify_passphrase(
    remote: &mut remote::Remote,
    devices: &[remote::DeviceFiles],
) -> Result<(), AppError> {
    const MAX_ATTEMPTS: usize = 3;
    let mut attempts = 0;
    let mut last_error = None;
    for dev in devices {
        for (day, meta) in &dev.days {
            if attempts >= MAX_ATTEMPTS {
                break;
            }
            attempts += 1;
            match remote.read_day(&dev.device, *day, meta) {
                Ok(Some(_)) => return Ok(()),
                // 404 不算解開: 否則錯誤口令可以繞過驗證
                Ok(None) => {}
                Err(err) => last_error = Some(err),
            }
        }
        if attempts >= MAX_ATTEMPTS {
            break;
        }
        if dev.meta.is_some() {
            attempts += 1;
            match remote.read_device_meta(&dev.device) {
                Ok(Some(_)) => return Ok(()),
                Ok(None) => {}
                Err(err) => last_error = Some(err),
            }
        }
    }
    if attempts > 0 {
        // 有檔案卻一個都沒解開(全部 404 或全部失敗): 不可繼續寫入
        return Err(last_error.unwrap_or_else(|| {
            crate::error::crypto_err(
                "remote",
                "could not verify the passphrase: no remote file could be read",
            )
        }));
    }
    Ok(())
}

/// 取得推送基準: 遠端內容與快取的聯集(必要時補拉)
///
/// 快取只作聯集, 推送基準一律取遠端: 快取可能被外部截斷、刪除或上次寫入
/// 中斷, 直接以它為基準會用較舊內容覆蓋遠端歷史。呼叫端只在確定要改寫
/// 遠端時才呼叫此函式, 因此沒有新用量的日子完全不連網。
///
/// 回傳 `None` 代表遠端有這個檔案但讀不到: 呼叫端必須跳過, 不可視為空集合,
/// 否則會用本機內容重寫並抹掉其他歷史。
#[allow(clippy::too_many_arguments)]
fn remote_baseline(
    cache: &state::Cache,
    remote: &mut remote::Remote,
    state: &mut SyncState,
    devices: &[remote::DeviceFiles],
    device: &str,
    day: NaiveDate,
    key: &str,
    cached: &[SyncRecord],
    progress: Option<&Progress>,
) -> Result<Option<Vec<SyncRecord>>, AppError> {
    let remote_meta = devices
        .iter()
        .find(|dev| dev.device == device)
        .and_then(|dev| dev.days.get(&day));
    match remote_meta {
        Some(meta) => match remote.read_day(device, day, meta) {
            Ok(Some(remote_records)) => {
                // 遠端為基準, 快取只補回被回滾/截斷掉的紀錄
                let merged = merge::union_by_key(cached, &remote_records);
                cache.write_day(device, day, &merged)?;
                state
                    .remote
                    .insert(key.to_string(), remote::state_record(meta));
                Ok(Some(merged))
            }
            // 清單說有、GET 卻 404: 不可當成空檔案, 否則會覆蓋遠端歷史
            Ok(None) => {
                sync_warn(
                    progress,
                    &format!(">_: listed file '{key}' is missing; skipping push"),
                );
                Ok(None)
            }
            Err(err) => {
                sync_warn(progress, &format!(">_: failed to pull '{key}': {err}"));
                Ok(None)
            }
        },
        // 遠端確實沒有這個檔案: 快取(若有殘留)就是可用內容
        None => Ok(Some(cached.to_vec())),
    }
}

/// 把下載的紀錄併入快取(聯集, 不覆寫)
///
/// 日檔案只增不減, 因此與既有快取取聯集是正確語意: 伺服器回滾或某次
/// 下載不完整時, 已看過的紀錄不會被抹掉。
fn pull_into_cache(
    cache: &state::Cache,
    device: &str,
    day: NaiveDate,
    records: &[SyncRecord],
    key: &str,
) -> Result<(), AppError> {
    let existing = match cache.read_day(device, day) {
        Ok(Some(existing)) => existing,
        Ok(None) => Vec::new(),
        Err(err) => {
            eprintln!(">_: discarding corrupted cache for '{key}': {err}");
            Vec::new()
        }
    };
    let merged = merge::union_by_key(&existing, records);
    cache.write_day(device, day, &merged)
}

/// 時間戳所屬的 UTC 日(遠端檔案切分維度)
fn utc_day(ts: i64) -> Option<NaiveDate> {
    chrono::DateTime::from_timestamp(ts, 0).map(|dt| dt.date_naive())
}

/// 遠端紀錄與裝置顯示名
pub type RemoteSnapshot = (Vec<(String, SyncRecord)>, BTreeMap<String, String>);

/// 讀取快取中的遠端紀錄(供 `--merged`)
pub fn merged_data() -> Result<RemoteSnapshot, AppError> {
    let state = SyncState::load()?;
    let records = state::Cache::open()?.read_all()?;
    Ok((records, state.devices))
}

/// `tokrs sync status`
pub fn status() -> Result<(), AppError> {
    let state = SyncState::load()?;
    let device = if state.device_id.is_empty() {
        "-".to_string()
    } else {
        format!("{} ({})", short_id(&state.device_id), state.device_id)
    };
    println!("device id:  {device}");
    match state.last_sync {
        Some(ts) => match chrono::DateTime::from_timestamp(ts, 0) {
            Some(dt) => println!("last sync:  {}", dt.format("%Y-%m-%d %H:%M:%S UTC")),
            None => println!("last sync:  {ts}"),
        },
        None => println!("last sync:  never"),
    }
    let cached = state::Cache::open()?.list_devices()?;
    println!("cached devices: {}", cached.len());
    for device in cached {
        println!("  {}  {}", short_id(&device), device_label(&state, &device));
    }
    Ok(())
}

/// `tokrs sync devices`
pub fn list_devices() -> Result<(), AppError> {
    let state = SyncState::load()?;
    let mut ids: BTreeSet<String> = state.devices.keys().cloned().collect();
    ids.extend(state::Cache::open()?.list_devices()?);
    if ids.is_empty() {
        println!("no devices synced yet");
        return Ok(());
    }
    for id in ids {
        println!("{}  {}", short_id(&id), device_label(&state, &id));
    }
    Ok(())
}

/// `tokrs sync rename <name>`
pub fn rename(name: &str) -> Result<(), AppError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(webdav_err(
            "rename device",
            "device",
            "name must not be empty",
        ));
    }
    let mut config = config::SyncConfig::load()?;
    config.device_name = Some(name.to_string());
    config.save()?;
    println!("device name will be updated on the next 'tokrs sync'");
    Ok(())
}

/// 裝置顯示名(未知名稱時用短 id)
fn device_label(state: &SyncState, device: &str) -> String {
    state
        .devices
        .get(device)
        .cloned()
        .unwrap_or_else(|| short_id(device))
}

fn short_id(id: &str) -> String {
    id.chars().take(8).collect()
}

/// 同步互斥鎖
///
/// 以「獨佔建立」實現; 行程異常結束時留下鎖檔, 錯誤訊息會提示手動移除。
struct SyncLock {
    path: PathBuf,
}

impl SyncLock {
    fn acquire() -> Result<Self, AppError> {
        let path = state::lock_path()?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|err| io_err("create state dir", parent, err))?;
        }
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                let _ = writeln!(file, "{}", std::process::id());
                Ok(Self { path })
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Err(webdav_err(
                "lock",
                path.display().to_string(),
                "another tokrs sync is running; remove the lock file if it is stale",
            )),
            Err(err) => Err(io_err("create lock file", &path, err)),
        }
    }
}

impl Drop for SyncLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
#[path = "tests/e2e_test.rs"]
mod e2e_tests;
