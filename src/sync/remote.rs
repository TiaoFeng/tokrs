//! 遠端佈局與讀寫
//!
//! 伺服器上的結構(全部是密文):
//!
//! ```text
//! tokrs/
//!   <device-id>/
//!     device.enc              # 裝置顯示名等中介資料
//!     usage-YYYY-MM-DD.enc    # 該 UTC 日的用量紀錄(JSONL -> zstd -> 加密)
//! ```
//!
//! 每台裝置只寫自己的目錄, 因此不存在共享可變檔案, 也就沒有寫入衝突。
//! 日檔案由擁有者重寫, 內容只增不減(見 `sync::run`)。

use std::collections::BTreeMap;
use std::io::Read;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::crypto::{self, FileKind, KeyCache, Salt};
use super::merge::SyncRecord;
use super::webdav::{Precondition, RemoteMeta, WebDav};
use crate::error::{AppError, crypto_err};

/// 遠端根目錄
pub const ROOT: &str = "tokrs";
/// 裝置中介資料檔名
pub const DEVICE_META_FILE: &str = "device.enc";
/// 日檔案前綴
pub const USAGE_PREFIX: &str = "usage-";
/// 日檔案後綴
pub const USAGE_SUFFIX: &str = ".enc";

/// 解壓後內容上限, 防止異常檔案耗盡記憶體
const MAX_PLAINTEXT: u64 = 256 * 1024 * 1024;

/// 裝置中介資料
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceMeta {
    pub v: u32,
    pub name: String,
    #[serde(default)]
    pub created_at: i64,
}

/// 遠端某裝置目錄的內容
#[derive(Debug, Clone, Default)]
pub struct DeviceFiles {
    pub device: String,
    /// `device.enc` 的版本資訊
    pub meta: Option<RemoteMeta>,
    /// 日 → 版本資訊
    pub days: BTreeMap<NaiveDate, RemoteMeta>,
}

/// 遠端讀寫(持有口令與金鑰快取)
pub struct Remote {
    dav: WebDav,
    passphrase: Zeroizing<String>,
    keys: KeyCache,
    salt: Salt,
}

impl Remote {
    pub fn new(dav: WebDav, passphrase: Zeroizing<String>, salt: Salt) -> Self {
        Self {
            dav,
            passphrase,
            keys: KeyCache::new(),
            salt,
        }
    }

    /// 建立遠端根目錄
    pub fn ensure_root(&self) -> Result<(), AppError> {
        self.dav.mkcol(&format!("{ROOT}/"))
    }

    /// 建立裝置目錄
    pub fn ensure_device_dir(&self, device: &str) -> Result<(), AppError> {
        self.dav.mkcol(&device_path(device))
    }

    /// 列出所有裝置與其檔案
    pub fn list(&self) -> Result<Vec<DeviceFiles>, AppError> {
        let mut devices = Vec::new();
        for entry in self.dav.propfind(&format!("{ROOT}/"))? {
            if !entry.is_dir {
                continue;
            }
            // 目錄名來自伺服器(不信任輸入), 不可原樣帶進本機路徑或 URL
            if !valid_device_name(&entry.name) {
                eprintln!(
                    ">_: ignoring remote directory with an unexpected name {:?}",
                    entry.name
                );
                continue;
            }
            let mut files = DeviceFiles {
                device: entry.name.clone(),
                ..DeviceFiles::default()
            };
            for file in self.dav.propfind(&device_path(&entry.name))? {
                if file.is_dir {
                    continue;
                }
                if file.name == DEVICE_META_FILE {
                    files.meta = Some(file.meta);
                } else if let Some(day) = day_from_name(&file.name) {
                    files.days.insert(day, file.meta);
                }
            }
            devices.push(files);
        }
        devices.sort_by(|a, b| a.device.cmp(&b.device));
        Ok(devices)
    }

    /// 讀取並解密裝置中介資料
    pub fn read_device_meta(&mut self, device: &str) -> Result<Option<DeviceMeta>, AppError> {
        let path = format!("{}{DEVICE_META_FILE}", device_path(device));
        let Some((blob, _)) = self.dav.get(&path)? else {
            return Ok(None);
        };
        let aad = crypto::aad(FileKind::Device, device, None);
        let plain = crypto::open(&blob, &self.passphrase, &aad, &mut self.keys)?;
        match serde_json::from_slice(&plain) {
            Ok(meta) => Ok(Some(meta)),
            Err(err) => {
                eprintln!(">_: ignoring malformed device metadata '{path}': {err}");
                Ok(None)
            }
        }
    }

    /// 讀取並解密某日的用量紀錄
    ///
    /// 回傳 `None` 代表檔案不存在: 呼叫端不可把它當成「空檔案」,
    /// 否則會把讀不到誤記為已同步。
    pub fn read_day(
        &mut self,
        device: &str,
        day: NaiveDate,
        _meta: &RemoteMeta,
    ) -> Result<Option<Vec<SyncRecord>>, AppError> {
        let path = day_path(device, day);
        let Some((blob, _)) = self.dav.get(&path)? else {
            return Ok(None);
        };
        let aad = crypto::aad(FileKind::Usage, device, Some(day));
        let plain = crypto::open(&blob, &self.passphrase, &aad, &mut self.keys)?;
        let mut decoder = zstd::stream::read::Decoder::new(plain.as_slice())
            .map_err(|err| crypto_err(&path, format!("zstd: {err}")))?;
        let mut decompressed = Vec::new();
        decoder
            .by_ref()
            .take(MAX_PLAINTEXT + 1)
            .read_to_end(&mut decompressed)
            .map_err(|err| crypto_err(&path, format!("zstd: {err}")))?;
        if decompressed.len() as u64 > MAX_PLAINTEXT {
            return Err(crypto_err(&path, "decompressed content exceeds the limit"));
        }
        let mut records = Vec::new();
        for line in decompressed.split(|byte| *byte == b'\n') {
            if line.is_empty() {
                continue;
            }
            match serde_json::from_slice(line) {
                Ok(record) => records.push(record),
                Err(err) => eprintln!(">_: skipping malformed record in '{path}': {err}"),
            }
        }
        Ok(Some(records))
    }

    /// 加密並上傳某日的用量紀錄; 前置條件失敗回 `None`
    pub fn write_day(
        &mut self,
        device: &str,
        day: NaiveDate,
        records: &[SyncRecord],
        precondition: Precondition,
    ) -> Result<Option<RemoteMeta>, AppError> {
        let path = day_path(device, day);
        let mut serialized = Vec::new();
        for record in records {
            serde_json::to_writer(&mut serialized, record)
                .map_err(|err| crypto_err(&path, err.to_string()))?;
            serialized.push(b'\n');
        }
        let compressed = zstd::stream::encode_all(serialized.as_slice(), 3)
            .map_err(|err| crypto_err(&path, format!("zstd: {err}")))?;
        let aad = crypto::aad(FileKind::Usage, device, Some(day));
        let blob = crypto::seal(
            &compressed,
            &self.passphrase,
            &self.salt,
            &aad,
            &mut self.keys,
        )?;
        self.dav.put(&path, &blob, precondition)
    }

    /// 加密並上傳裝置中介資料; 前置條件失敗回 `None`
    pub fn write_device_meta(
        &mut self,
        device: &str,
        meta: &DeviceMeta,
        precondition: Precondition,
    ) -> Result<Option<RemoteMeta>, AppError> {
        let path = format!("{}{DEVICE_META_FILE}", device_path(device));
        let plain = serde_json::to_vec(meta).map_err(|err| crypto_err(&path, err.to_string()))?;
        let aad = crypto::aad(FileKind::Device, device, None);
        let blob = crypto::seal(&plain, &self.passphrase, &self.salt, &aad, &mut self.keys)?;
        self.dav.put(&path, &blob, precondition)
    }
}

/// 裝置目錄路徑(結尾 `/`)
pub fn device_path(device: &str) -> String {
    format!("{ROOT}/{device}/")
}

/// 日檔案路徑
pub fn day_path(device: &str, day: NaiveDate) -> String {
    format!("{}{USAGE_PREFIX}{day}{USAGE_SUFFIX}", device_path(device))
}

/// 遠端裝置目錄名是否合法
///
/// 本程式產生的裝置 id 是 base64url(英數、`-`、`_`)。目錄名由伺服器提供,
/// 屬於不信任輸入: 只接受同一字元集, 避免 `..`(快取路徑上移一層)、`?`/`#`
/// (注入 URL)或控制字元被帶進後續請求與本機檔案路徑。
fn valid_device_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

/// 從檔名解析日期
pub fn day_from_name(name: &str) -> Option<NaiveDate> {
    name.strip_prefix(USAGE_PREFIX)?
        .strip_suffix(USAGE_SUFFIX)?
        .parse()
        .ok()
}

/// 檢查遠端檔案是否需要重新下載
///
/// ETag 以正規化形式比較: 同一個標籤在 `PROPFIND` 與 `PUT` 回應中可能
/// 帶或不帶引號。
pub fn remote_changed(known: Option<&super::state::RemoteRecord>, meta: &RemoteMeta) -> bool {
    let Some(known) = known else {
        return true;
    };
    if known.etag.is_some() && meta.etag.is_some() {
        return !super::webdav::etag_eq(known.etag.as_deref(), meta.etag.as_deref());
    }
    match (&known.last_modified, &meta.last_modified) {
        (Some(a), Some(b)) => a != b,
        // 伺服器不提供版本資訊: 保守地重新下載(內容不變時只是白做一次)
        _ => true,
    }
}

/// 把遠端中介資料轉成狀態記錄
pub fn state_record(meta: &RemoteMeta) -> super::state::RemoteRecord {
    super::state::RemoteRecord {
        etag: meta.etag.clone(),
        last_modified: meta.last_modified.clone(),
    }
}

/// 由上傳時的中介資料(可能缺 ETag)補齊版本
///
/// `fresh` 是本輪 `PROPFIND` 看到的值, 優先於上次同步記錄 `known`:
/// 前置條件應該反映「我剛才看到的版本」, 而不是可能是 `PUT` 回應留下的
/// 另一種表示。ETag 原樣回送(見 [`super::webdav::strong_etag`]); 只有
/// 弱標籤或沒有 ETag 時退回 `If-Unmodified-Since`, 兩者都沒有才無條件覆寫。
pub fn precondition_for(
    fresh: Option<&RemoteMeta>,
    known: Option<&super::state::RemoteRecord>,
    exists: bool,
) -> Precondition {
    if !exists {
        return Precondition::MustNotExist;
    }
    let etag = fresh
        .and_then(|meta| meta.etag.as_deref())
        .or_else(|| known.and_then(|record| record.etag.as_deref()));
    if let Some(etag) = etag.and_then(super::webdav::strong_etag) {
        return Precondition::Match(etag);
    }
    let last_modified = fresh
        .and_then(|meta| meta.last_modified.as_deref())
        .or_else(|| known.and_then(|record| record.last_modified.as_deref()));
    match last_modified {
        Some(when) => Precondition::UnmodifiedSince(when.to_string()),
        None => Precondition::Any,
    }
}

/// 前置條件的簡短描述(僅用於警告, 不含任何秘密)
pub fn precondition_hint(precondition: &Precondition) -> String {
    match precondition {
        Precondition::Match(etag) => format!(" (If-Match {etag})"),
        Precondition::UnmodifiedSince(when) => format!(" (If-Unmodified-Since {when})"),
        Precondition::MustNotExist => " (If-None-Match *)".to_string(),
        Precondition::Any => String::new(),
    }
}

#[cfg(test)]
#[path = "tests/remote_test.rs"]
mod tests;
