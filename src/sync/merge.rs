//! 跨裝置用量紀錄的合併
//!
//! 用量紀錄是只增不減的事實集合, 因此合併語意是集合聯集: 交換律、
//! 結合律、冪等。重複上傳或重複下載都不會多算, 也不需要任何鎖。
//!
//! 去重鍵 `key` 的語意:
//!
//! - 有上游穩定 id(`UsageEntry::entry_id`)時, 鍵只依賴 app 與該 id, 完全不含
//!   model 或 token 計數: parser 改版只會讓同一鍵的紀錄逐欄 max 合併, 不會
//!   追加新紀錄(日檔案只增不減, 舊鍵永遠留著, 否則同一則訊息會被算兩次)。
//! - 沒有 id 時退回內容鍵(向後相容): session id 只作為雜湊輸入, 鍵中不直接
//!   包含它。同一則訊息在兩台裝置上(例如同步過的家目錄)得到相同鍵, 只計一次;
//!   鍵本身也不洩漏任何原始識別碼。
//!
//! 兩種鍵都以 FNV-1a 64 計算, `SyncRecord` 仍只存 16 位十六進位的鍵, 上游 id
//! 本身不外傳。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::model::{AppKind, TokenTotals, UsageEntry};

/// 目前支援的紀錄版本
pub const RECORD_VERSION: u8 = 1;

/// 同步用的用量紀錄(不含 session id、路徑或任何提示詞)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncRecord {
    pub v: u8,
    pub app: String,
    /// 去重鍵(16 位十六進位)
    pub key: String,
    pub model: String,
    /// Unix 時間戳(秒)
    pub ts: i64,
    #[serde(rename = "in")]
    pub input: u64,
    #[serde(rename = "out")]
    pub output: u64,
    #[serde(rename = "cr")]
    pub cache_read: u64,
    #[serde(rename = "cw")]
    pub cache_creation: u64,
    #[serde(rename = "self_cost", default, skip_serializing_if = "Option::is_none")]
    pub self_cost: Option<f64>,
}

impl SyncRecord {
    /// 由本機用量條目建立同步紀錄
    pub fn from_entry(entry: &UsageEntry) -> Self {
        Self {
            v: RECORD_VERSION,
            app: entry.app.as_str().to_string(),
            key: sync_key(entry),
            model: entry.model.clone(),
            ts: entry.created_at,
            input: entry.input_tokens,
            output: entry.output_tokens,
            cache_read: entry.cache_read_tokens,
            cache_creation: entry.cache_creation_tokens,
            self_cost: entry.self_cost_usd,
        }
    }

    /// 還原成用量條目(session id 不在同步資料中); app 非法時回 `None`
    pub fn to_entry(&self) -> Option<UsageEntry> {
        let app = app_from_str(&self.app)?;
        Some(UsageEntry::new(
            app,
            self.model.clone(),
            None,
            self.ts,
            self.input,
            self.output,
            self.cache_read,
            self.cache_creation,
            self.self_cost,
        ))
    }

    /// 驗證從遠端或快取讀入的紀錄; 失敗訊息供警告使用
    pub fn validate(&self, now: i64) -> Result<(), String> {
        if self.v != RECORD_VERSION {
            return Err(format!("unsupported record version {}", self.v));
        }
        if app_from_str(&self.app).is_none() {
            return Err(format!("unknown app '{}'", self.app));
        }
        if self.key.len() != 16 || !self.key.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("malformed dedup key".to_string());
        }
        if self.model.is_empty() || self.model.len() > 200 {
            return Err("malformed model name".to_string());
        }
        if self.ts < 946_684_800 || self.ts > now + 86_400 {
            return Err(format!("timestamp out of range: {}", self.ts));
        }
        let counters = [
            self.input,
            self.output,
            self.cache_read,
            self.cache_creation,
        ];
        if counters.iter().any(|&count| count > 1_000_000_000_000) {
            return Err("token counter out of range".to_string());
        }
        if let Some(cost) = self.self_cost
            && (!cost.is_finite() || cost < 0.0)
        {
            return Err("invalid self-reported cost".to_string());
        }
        Ok(())
    }
}

/// app 字串轉回枚舉
fn app_from_str(raw: &str) -> Option<AppKind> {
    AppKind::ALL.into_iter().find(|app| app.as_str() == raw)
}

/// 穩定的去重鍵
///
/// 有上游穩定 id 時只雜湊 app 與 id(v2): parser 改版(模型名/token 數變動)
/// 不會換鍵, 同一則訊息永遠落在同一鍵上並逐欄 max 合併。
/// 沒有 id 時退回內容鍵(v1, 向後相容), 欄位以長度前綴串接, 不會因分隔字元
/// 出現在內容中而混淆。
/// 自己實作 FNV-1a: `DefaultHasher` 不保證跨版本穩定, 而鍵要跨裝置比對。
pub fn sync_key(entry: &UsageEntry) -> String {
    let mut buf = Vec::with_capacity(128);
    match &entry.entry_id {
        Some(id) => {
            buf.extend_from_slice(b"tokrs-key-v2");
            push_field(&mut buf, entry.app.as_str().as_bytes());
            push_field(&mut buf, id.as_bytes());
        }
        None => {
            buf.extend_from_slice(b"tokrs-key-v1");
            push_field(&mut buf, entry.app.as_str().as_bytes());
            push_field(&mut buf, entry.model.as_bytes());
            push_field(
                &mut buf,
                entry.session_id.as_deref().unwrap_or("").as_bytes(),
            );
            buf.extend_from_slice(&entry.created_at.to_le_bytes());
            buf.extend_from_slice(&entry.input_tokens.to_le_bytes());
            buf.extend_from_slice(&entry.output_tokens.to_le_bytes());
            buf.extend_from_slice(&entry.cache_read_tokens.to_le_bytes());
            buf.extend_from_slice(&entry.cache_creation_tokens.to_le_bytes());
        }
    }
    format!("{:016x}", fnv1a(&buf))
}

fn push_field(buf: &mut Vec<u8>, field: &[u8]) {
    buf.extend_from_slice(&(field.len() as u64).to_le_bytes());
    buf.extend_from_slice(field);
}

pub(crate) fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// 同鍵紀錄合併
///
/// 同一則訊息因 parser 版本差異可能得出不同欄位: 逐欄取 max, 寧可保留
/// 較完整的解析結果也不丟棄整筆。
fn merge_record(a: &SyncRecord, b: &SyncRecord) -> SyncRecord {
    SyncRecord {
        v: a.v.max(b.v),
        app: a.app.clone(),
        key: a.key.clone(),
        model: if a.model.len() >= b.model.len() {
            a.model.clone()
        } else {
            b.model.clone()
        },
        ts: a.ts,
        input: a.input.max(b.input),
        output: a.output.max(b.output),
        cache_read: a.cache_read.max(b.cache_read),
        cache_creation: a.cache_creation.max(b.cache_creation),
        self_cost: match (a.self_cost, b.self_cost) {
            (Some(x), Some(y)) => Some(x.max(y)),
            (Some(x), None) => Some(x),
            (None, Some(y)) => Some(y),
            (None, None) => None,
        },
    }
}

/// 兩組紀錄的聯集(依鍵排序, 結果確定)
pub fn union_by_key(existing: &[SyncRecord], incoming: &[SyncRecord]) -> Vec<SyncRecord> {
    let mut merged: BTreeMap<String, SyncRecord> = BTreeMap::new();
    for record in existing.iter().chain(incoming) {
        match merged.get(&record.key) {
            Some(previous) => {
                let combined = merge_record(previous, record);
                merged.insert(record.key.clone(), combined);
            }
            None => {
                merged.insert(record.key.clone(), record.clone());
            }
        }
    }
    merged.into_values().collect()
}

/// 合併後的條目與其來源(本機為 `None`)
#[derive(Debug, Clone)]
pub struct MergedEntry {
    pub device: Option<String>,
    pub entry: UsageEntry,
}

/// 同鍵用量條目的逐欄合併(與輸入順序無關)
///
/// token 四欄與成本取 max; model 較長者勝, 同長度取字典序較小者;
/// 時間戳取 max。同一鍵在不同裝置上因此收斂到相同結果。
fn merge_entry(a: UsageEntry, b: UsageEntry) -> UsageEntry {
    let model = match a.model.len().cmp(&b.model.len()) {
        std::cmp::Ordering::Greater => a.model,
        std::cmp::Ordering::Less => b.model,
        std::cmp::Ordering::Equal => a.model.min(b.model),
    };
    UsageEntry {
        // 去重鍵含 app, 同鍵必然同 app
        app: a.app,
        model,
        // session id 不在同步資料中; 取 max 只為了結果與順序無關
        session_id: a.session_id.max(b.session_id),
        created_at: a.created_at.max(b.created_at),
        input_tokens: a.input_tokens.max(b.input_tokens),
        output_tokens: a.output_tokens.max(b.output_tokens),
        cache_read_tokens: a.cache_read_tokens.max(b.cache_read_tokens),
        cache_creation_tokens: a.cache_creation_tokens.max(b.cache_creation_tokens),
        entry_id: a.entry_id.max(b.entry_id),
        self_cost_usd: max_option(a.self_cost_usd, b.self_cost_usd),
        cost_usd: max_option(a.cost_usd, b.cost_usd),
    }
}

/// `Option<f64>` 的 max(None 視為缺席, 不參與比較)
fn max_option(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.max(y)),
        (Some(x), None) => Some(x),
        (None, Some(y)) => Some(y),
        (None, None) => None,
    }
}

/// 本機條目與遠端紀錄的去重聯集
///
/// 同鍵的多個來源逐欄合併(見 [`merge_entry`]), 合併結果與裝置/檔案順序無關:
/// 每台裝置的本機值在推送時已併入自己的遠端日檔, 兩邊的快取又都含對方的
/// 日檔, 因此 `max(本機, R_A, R_B)` 在兩台上收斂到同一個值。
/// 歸屬: 有本機條目即 `None`, 否則取裝置 id 字典序最小者。
pub fn merge_with_local(
    local: Vec<UsageEntry>,
    remote: Vec<(String, SyncRecord)>,
    names: &BTreeMap<String, String>,
) -> Vec<MergedEntry> {
    /// 合併中的條目與來源裝置 id(None = 本機)
    struct Accumulated {
        device: Option<String>,
        entry: UsageEntry,
    }

    let mut merged: BTreeMap<String, Accumulated> = BTreeMap::new();
    for entry in local {
        let key = sync_key(&entry);
        match merged.get_mut(&key) {
            Some(previous) => {
                previous.device = None;
                previous.entry = merge_entry(previous.entry.clone(), entry);
            }
            None => {
                merged.insert(
                    key,
                    Accumulated {
                        device: None,
                        entry,
                    },
                );
            }
        }
    }
    for (device, record) in remote {
        let Some(entry) = record.to_entry() else {
            continue;
        };
        let key = record.key.clone();
        match merged.get_mut(&key) {
            Some(previous) => {
                previous.entry = merge_entry(previous.entry.clone(), entry);
                // 本機條目已在場時保持 None; 否則取最小的裝置 id
                if let Some(current) = previous.device.as_deref()
                    && device.as_str() < current
                {
                    previous.device = Some(device);
                }
            }
            None => {
                merged.insert(
                    key,
                    Accumulated {
                        device: Some(device),
                        entry,
                    },
                );
            }
        }
    }
    merged
        .into_values()
        .map(|accumulated| MergedEntry {
            device: accumulated
                .device
                .as_deref()
                .map(|device| device_label(names, device)),
            entry: accumulated.entry,
        })
        .collect()
}

/// 裝置顯示名: 優先顯示名, 否則短 id
pub fn device_label(names: &BTreeMap<String, String>, device: &str) -> String {
    names
        .get(device)
        .cloned()
        .unwrap_or_else(|| short_device(device))
}

/// 短裝置 id(前 8 碼)
fn short_device(device: &str) -> String {
    device.chars().take(8).collect()
}

/// 按來源裝置彙總(本機排在最前)
pub fn device_totals(entries: &[MergedEntry]) -> Vec<(String, TokenTotals)> {
    let mut totals: BTreeMap<Option<String>, TokenTotals> = BTreeMap::new();
    for merged in entries {
        totals
            .entry(merged.device.clone())
            .or_default()
            .add_entry(&merged.entry);
    }
    let mut rows = Vec::new();
    if let Some(local) = totals.remove(&None) {
        rows.push(("local".to_string(), local));
    }
    for (device, total) in totals {
        if let Some(device) = device {
            rows.push((device, total));
        }
    }
    rows
}

#[cfg(test)]
#[path = "tests/merge_test.rs"]
mod tests;
