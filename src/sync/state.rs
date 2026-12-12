//! 本機同步狀態與解密快取
//!
//! `state.json`(0600)保存裝置 id、上傳用鹽值、遠端 ETag 索引與裝置顯示名。
//! 解密後的遠端紀錄放在快取目錄, 讓 `--merged` 不必每次重新輸入口令:
//! 快取只有 token 中介資料, 而同一台機器上的原始日誌本來就是明文,
//! 不因此增加新的暴露面。遠端檔案始終只有密文。

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use super::crypto::{self, Salt};
use super::merge::{SyncRecord, fnv1a};
use crate::error::{AppError, io_err, webdav_err};

const STATE_VERSION: u32 = 1;

/// 快取檔尾摘要標記的欄位名
const CACHE_DIGEST_FIELD: &str = "tokrs-cache-digest";

/// 快取檔尾的摘要標記
///
/// 只防意外截斷/損壞, 不對抗能改寫快取目錄的攻擊者(那本來就有本機權限)。
#[derive(Deserialize)]
struct CacheDigest {
    #[serde(rename = "tokrs-cache-digest")]
    digest: String,
}

/// 遠端檔案上次看到的版本資訊
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub etag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_modified: Option<String>,
}

/// 本機同步狀態
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncState {
    #[serde(default)]
    pub version: u32,
    /// 本機裝置 id(隨機產生, 只作為遠端目錄名)
    #[serde(default)]
    pub device_id: String,
    /// 本機上傳檔案使用的鹽值(base64)
    #[serde(default)]
    pub kdf_salt: Option<String>,
    /// 遠端路徑(`<device>/<file>`) → 上次看到的版本
    #[serde(default)]
    pub remote: BTreeMap<String, RemoteRecord>,
    /// 裝置 id → 顯示名
    #[serde(default)]
    pub devices: BTreeMap<String, String>,
    /// 上次同步時間(epoch 秒)
    #[serde(default)]
    pub last_sync: Option<i64>,
}

impl Default for SyncState {
    fn default() -> Self {
        Self {
            version: STATE_VERSION,
            device_id: String::new(),
            kdf_salt: None,
            remote: BTreeMap::new(),
            devices: BTreeMap::new(),
            last_sync: None,
        }
    }
}

impl SyncState {
    /// 讀取狀態; 不存在時視為全新
    pub fn load() -> Result<Self, AppError> {
        let path = state_path()?;
        match std::fs::read(&path) {
            Ok(bytes) => {
                serde_json::from_slice(&bytes).map_err(|err| crate::error::json_err(&path, err))
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(io_err("read sync state", &path, err)),
        }
    }

    /// 原子寫入狀態(0600)
    pub fn save(&self) -> Result<(), AppError> {
        let path = state_path()?;
        let bytes = serde_json::to_vec_pretty(self).map_err(|err| {
            webdav_err(
                "serialize sync state",
                path.display().to_string(),
                err.to_string(),
            )
        })?;
        write_private_atomic(&path, &bytes)
    }

    /// 取得(必要時產生)本機裝置 id
    pub fn ensure_device_id(&mut self) -> Result<String, AppError> {
        if self.device_id.is_empty() {
            let mut raw = [0u8; 12];
            getrandom::fill(&mut raw)
                .map_err(|err| webdav_err("generate device id", "state", err.to_string()))?;
            self.device_id = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw);
        }
        Ok(self.device_id.clone())
    }

    /// 取得(必要時產生)本機上傳用的鹽值
    pub fn ensure_salt(&mut self) -> Result<Salt, AppError> {
        if let Some(encoded) = &self.kdf_salt
            && let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(encoded)
            && let Ok(salt) = <[u8; crypto::SALT_LEN]>::try_from(bytes)
        {
            return Ok(salt);
        }
        let salt = crypto::random_salt()?;
        self.kdf_salt = Some(base64::engine::general_purpose::STANDARD.encode(salt));
        Ok(salt)
    }
}

/// 狀態檔路徑
pub fn state_path() -> Result<PathBuf, AppError> {
    Ok(super::config::state_dir()?.join("state.json"))
}

/// 同步鎖路徑
pub fn lock_path() -> Result<PathBuf, AppError> {
    Ok(super::config::state_dir()?.join("sync.lock"))
}

/// 日檔案在狀態索引中的鍵
pub fn day_key(device: &str, day: NaiveDate) -> String {
    format!("{device}/usage-{day}.enc")
}

/// 裝置中介資料在狀態索引中的鍵
pub fn meta_key(device: &str) -> String {
    format!("{device}/device.enc")
}

/// 解密後的遠端快取
///
/// 根目錄可注入, 單元測試因此不需要碰使用者的真實快取目錄。
#[derive(Debug, Clone)]
pub struct Cache {
    root: PathBuf,
}

impl Cache {
    /// 使用 XDG 快取目錄
    pub fn open() -> Result<Self, AppError> {
        Ok(Self {
            root: super::config::cache_dir()?,
        })
    }

    /// 指定根目錄(測試用)
    #[cfg(test)]
    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn device_dir(&self, device: &str) -> PathBuf {
        self.root.join(device)
    }

    /// 某裝置某日快取檔路徑
    pub fn day_path(&self, device: &str, day: NaiveDate) -> PathBuf {
        self.device_dir(device).join(format!("usage-{day}.jsonl"))
    }

    /// 寫入單日快取(原子替換)
    ///
    /// 檔尾附加內容摘要: 讀取時可偵測截斷或損壞, 而不是默默少算。
    pub fn write_day(
        &self,
        device: &str,
        day: NaiveDate,
        records: &[SyncRecord],
    ) -> Result<(), AppError> {
        let path = self.day_path(device, day);
        let mut bytes = Vec::new();
        for record in records {
            serde_json::to_writer(&mut bytes, record).map_err(|err| {
                webdav_err(
                    "serialize cache",
                    path.display().to_string(),
                    err.to_string(),
                )
            })?;
            bytes.push(b'\n');
        }
        let digest = fnv1a(&bytes);
        bytes.extend_from_slice(
            format!("{{\"{CACHE_DIGEST_FIELD}\":\"{digest:016x}\"}}\n").as_bytes(),
        );
        write_private_atomic(&path, &bytes)
    }

    /// 讀取單日快取; 檔案不存在回 `None`, 內容無效(含舊格式)回錯誤
    pub fn read_day(
        &self,
        device: &str,
        day: NaiveDate,
    ) -> Result<Option<Vec<SyncRecord>>, AppError> {
        let path = self.day_path(device, day);
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(io_err("read cache", &path, err)),
        };
        let body = verified_cache_body(&path, &bytes)?;
        let mut records = Vec::new();
        for line in body.split(|byte| *byte == b'\n') {
            if line.is_empty() {
                continue;
            }
            let record: SyncRecord =
                serde_json::from_slice(line).map_err(|err| crate::error::json_err(&path, err))?;
            records.push(record);
        }
        Ok(Some(records))
    }

    /// 列出快取中的裝置
    pub fn list_devices(&self) -> Result<Vec<String>, AppError> {
        let entries = match std::fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(io_err("read cache dir", &self.root, err)),
        };
        let mut devices = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|err| io_err("read cache dir", &self.root, err))?;
            if entry
                .file_type()
                .map_err(|err| io_err("read cache dir", &self.root, err))?
                .is_dir()
            {
                devices.push(entry.file_name().to_string_lossy().to_string());
            }
        }
        devices.sort();
        Ok(devices)
    }

    /// 讀出全部遠端快取, 每筆標記來源裝置
    pub fn read_all(&self) -> Result<Vec<(String, SyncRecord)>, AppError> {
        let mut all = Vec::new();
        for device in self.list_devices()? {
            let dir = self.device_dir(&device);
            let entries = match std::fs::read_dir(&dir) {
                Ok(entries) => entries,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                Err(err) => return Err(io_err("read cache dir", &dir, err)),
            };
            let mut days = Vec::new();
            for entry in entries {
                let entry = entry.map_err(|err| io_err("read cache dir", &dir, err))?;
                let name = entry.file_name().to_string_lossy().to_string();
                if let Some(day) = name
                    .strip_prefix("usage-")
                    .and_then(|rest| rest.strip_suffix(".jsonl"))
                    .and_then(|day| day.parse::<NaiveDate>().ok())
                {
                    days.push(day);
                }
            }
            days.sort();
            for day in days {
                match self.read_day(&device, day) {
                    Ok(Some(records)) => {
                        all.extend(records.into_iter().map(|record| (device.clone(), record)));
                    }
                    Ok(None) => {}
                    // 單一快取檔損壞不影響其他裝置; 下次 sync 會重新下載
                    Err(err) => eprintln!(">_: skipping corrupted cache file: {err}"),
                }
            }
        }
        Ok(all)
    }

    /// 刪除遠端已不存在的快取(留下空目錄沒有意義)
    pub fn prune(&self, live: &BTreeSet<String>) -> Result<(), AppError> {
        for device in self.list_devices()? {
            let dir = self.device_dir(&device);
            let entries = match std::fs::read_dir(&dir) {
                Ok(entries) => entries,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                Err(err) => return Err(io_err("read cache dir", &dir, err)),
            };
            for entry in entries {
                let entry = entry.map_err(|err| io_err("read cache dir", &dir, err))?;
                let name = entry.file_name().to_string_lossy().to_string();
                let Some(day) = name
                    .strip_prefix("usage-")
                    .and_then(|rest| rest.strip_suffix(".jsonl"))
                    .and_then(|day| day.parse::<NaiveDate>().ok())
                else {
                    continue;
                };
                if !live.contains(&day_key(&device, day)) {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
            let _ = std::fs::remove_dir(&dir);
        }
        Ok(())
    }
}

/// 驗證快取檔尾摘要, 回傳不含摘要標記的內容
///
/// 舊格式(沒有標記)或任何截斷/損壞都回錯誤: 呼叫端會丟棄並重新下載,
/// 因此升級後第一次同步會自動完成一次性遷移。
fn verified_cache_body<'a>(path: &Path, bytes: &'a [u8]) -> Result<&'a [u8], AppError> {
    let last_newline = bytes
        .iter()
        .rposition(|byte| *byte == b'\n')
        .ok_or_else(|| {
            webdav_err(
                "read cache",
                path.display().to_string(),
                "missing cache digest; the file will be re-downloaded",
            )
        })?;
    let digest_start = bytes[..last_newline]
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |position| position + 1);
    let body = &bytes[..digest_start];
    let digest: CacheDigest =
        serde_json::from_slice(&bytes[digest_start..last_newline]).map_err(|_| {
            webdav_err(
                "read cache",
                path.display().to_string(),
                "invalid cache digest; the file will be re-downloaded",
            )
        })?;
    if digest.digest != format!("{:016x}", fnv1a(body)) {
        return Err(webdav_err(
            "read cache",
            path.display().to_string(),
            "cache digest mismatch; the file will be re-downloaded",
        ));
    }
    Ok(body)
}

/// 原子寫入私有檔案(0600): 同目錄暫存檔 + rename
pub fn write_private_atomic(path: &Path, bytes: &[u8]) -> Result<(), AppError> {
    if let Some(parent) = path.parent() {
        // 只在這次新建目錄時設 0700, 不改動使用者既有目錄(如 ~/.config/tokrs)的權限
        let _existed = parent.exists();
        std::fs::create_dir_all(parent).map_err(|err| io_err("create dir", parent, err))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if !_existed {
                // 目錄權限失敗不致命, 僅影響可讀性
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            }
        }
    }
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&tmp)
            .map_err(|err| io_err("create temp file", &tmp, err))?;
        file.write_all(bytes)
            .map_err(|err| io_err("write temp file", &tmp, err))?;
        file.sync_all()
            .map_err(|err| io_err("flush temp file", &tmp, err))?;
    }
    std::fs::rename(&tmp, path).map_err(|err| {
        let _ = std::fs::remove_file(&tmp);
        io_err("rename temp file", path, err)
    })
}

/// 目前時間(epoch 秒)
pub fn now_epoch() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
#[path = "tests/state_test.rs"]
mod tests;
