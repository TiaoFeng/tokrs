//! prince定价模块
//!
//! 成本解析优先级: force 覆盖(用户显式标记且已填价) > 自报成本 > pricing.json 估价 > unpriced
//! pricing.json 支持: 同模型时间版本价(since, 本地日期生效), 长上下文/峰时字段级覆盖块
//! 统计时自动为表中精确与前缀均未命中的模型追加全 null 模板(绝不修改已有条目,
//! 跳过 unknown 兜底名);
//! 文件损坏直接报 Corrupted 退出且不回写, 由用户自行修复
//!
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::error::{AppError, io_err, json_err};
use crate::io::{editor, load};
use crate::model::UsageEntry;
use crate::tokens::local_date;

/// 当前唯一支持的价目表版本
const PRICING_VERSION: u32 = 1;

/// 一组可选价格字段(USD / 1M tokens), null 表示未填
#[derive(Debug, Default, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PricingFields {
    #[serde(default)]
    pub input: Option<f64>,
    #[serde(default)]
    pub output: Option<f64>,
    #[serde(default)]
    pub cache_read: Option<f64>,
    #[serde(default)]
    pub cache_write: Option<f64>,
}

impl PricingFields {
    fn is_empty(&self) -> bool {
        self.input.is_none()
            && self.output.is_none()
            && self.cache_read.is_none()
            && self.cache_write.is_none()
    }

    /// 以 self 的非 null 字段覆盖 base(字段级合并)
    fn overlay(&self, base: &PricingFields) -> PricingFields {
        PricingFields {
            input: self.input.or(base.input),
            output: self.output.or(base.output),
            cache_read: self.cache_read.or(base.cache_read),
            cache_write: self.cache_write.or(base.cache_write),
        }
    }
}

/// 峰时定价覆盖块: hours 为 utc_offset 时区的小时区间 [start, end), start>end 跨午夜回绕
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct PeakPricing {
    #[serde(default)]
    pub hours: Vec<[u8; 2]>,
    #[serde(default)]
    pub utc_offset: i8,
    #[serde(flatten)]
    pub fields: PricingFields,
}

/// 长上下文定价覆盖块: 请求上下文 token 数 >= above 时生效
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct LongContextPricing {
    pub above: u64,
    #[serde(flatten)]
    pub fields: PricingFields,
}

/// 某模型一段时间起生效的价格版本
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct PricingVersion {
    /// 生效日期(本地时区, YYYY-MM-DD); 缺省表示始终生效
    #[serde(default)]
    pub since: Option<NaiveDate>,
    /// 强制覆盖: 为 true 且本版本已填基础价时, 忽略上游自报成本, 一律按本表计价
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub force: bool,
    #[serde(flatten)]
    pub fields: PricingFields,
    #[serde(default)]
    pub long_context: Option<LongContextPricing>,
    #[serde(default)]
    pub peak: Option<PeakPricing>,
}

/// pricing.json 的完整内容
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PricingFile {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub models: BTreeMap<String, Vec<PricingVersion>>,
}

fn default_version() -> u32 {
    PRICING_VERSION
}

impl Default for PricingFile {
    fn default() -> Self {
        Self {
            version: PRICING_VERSION,
            models: BTreeMap::new(),
        }
    }
}

/// 价目表路径: $XDG_CONFIG_HOME/tokrs/pricing.json, 缺省 ~/.config/tokrs/pricing.json
pub fn pricing_path() -> Result<PathBuf, AppError> {
    let root = match std::env::var_os("XDG_CONFIG_HOME") {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => load::home_dir()?.join(".config"),
    };
    Ok(root.join("tokrs").join("pricing.json"))
}

/// 用编辑器打开价目表
///
/// 先解析编辑器再创建文件(无编辑器时不留下副作用);
/// 文件缺失时建立父目录并写入默认模板; 编辑器退出后验证
/// (JSON 合法性 / version / 未知键名), 内容损坏则原样保留并报错(不回滚用户编辑).
pub fn edit_pricing() -> Result<(), AppError> {
    edit_pricing_with(&pricing_path()?, editor::resolve_editor())
}

/// edit_pricing 的核心(路径与编辑器可注入, 便于端到端单测)
fn edit_pricing_with(path: &Path, editor: Option<Vec<String>>) -> Result<(), AppError> {
    let editor = editor.ok_or_else(|| {
        io_err(
            "open pricing table",
            path,
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "no editor found; set $VISUAL or $EDITOR",
            ),
        )
    })?;
    ensure_pricing_file(path)?;
    editor::run(&editor, path)?;
    load_pricing(path)?;
    check_pricing_keys(path)?;
    Ok(())
}

/// 确保价目表文件存在
///
/// 缺失时创建父目录并写入默认模板; 已存在则绝不改动.
fn ensure_pricing_file(path: &Path) -> Result<(), AppError> {
    if path.is_file() {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| io_err("create", dir, e))?;
    }
    write_pricing(path, &PricingFile::default())
}

/// 原子回写价目表: pretty JSON + 末尾换行, 临时文件 + rename
///
/// 避免中途崩溃留下半截 JSON(损坏文件会让之后所有运行硬退出);
/// 同步模板与统计追加共用同一写入路径.
fn write_pricing(path: &Path, table: &PricingFile) -> Result<(), AppError> {
    let mut json = serde_json::to_string_pretty(table).map_err(|e| {
        io_err(
            "serialize",
            path,
            std::io::Error::other(format!("pricing table: {e}")),
        )
    })?;
    json.push('\n');
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, &json).map_err(|e| io_err("write", &tmp, e))?;
    std::fs::rename(&tmp, path).map_err(|e| io_err("rename", path, e))
}

/// 加载价目表; 文件不存在返回空表; 解析失败返回 Corrupted(调用方据此终止, 不得回写)
pub fn load_pricing(path: &Path) -> Result<PricingFile, AppError> {
    if !path.is_file() {
        return Ok(PricingFile::default());
    }
    let raw = std::fs::read(path).map_err(|e| io_err("read", path, e))?;
    let file: PricingFile = serde_json::from_slice(&raw).map_err(|e| json_err(path, e))?;
    if file.version != PRICING_VERSION {
        let e = std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("unsupported pricing version {}", file.version),
        );
        return Err(json_err(path, serde_json::Error::io(e)));
    }
    Ok(file)
}

// ---- 未知键检查(仅 --price 编辑后使用) ----
//
// serde 默认静默忽略未知字段, 且 PricingFields 的 flatten 无法配合
// deny_unknown_fields, 拼错的键名(如 "inptu")会让用户以为保存生效.
// 此处按 schema 递归比对键名; 类型/必填字段由 load_pricing 负责.
// 正常运行不调用, 保持对额外键的宽容.

/// 顶层允许的键
const ROOT_KEYS: [&str; 2] = ["version", "models"];
/// 价格版本允许的键(基础价字段 + 元信息 + 覆盖块)
const VERSION_KEYS: [&str; 8] = [
    "since",
    "force",
    "input",
    "output",
    "cache_read",
    "cache_write",
    "long_context",
    "peak",
];
/// 长上下文覆盖块允许的键
const LONG_CONTEXT_KEYS: [&str; 5] = ["above", "input", "output", "cache_read", "cache_write"];
/// 峰时覆盖块允许的键
const PEAK_KEYS: [&str; 6] = [
    "hours",
    "utc_offset",
    "input",
    "output",
    "cache_read",
    "cache_write",
];

/// 校验价目表的键名集合; 文件不存在视为空表通过
fn check_pricing_keys(path: &Path) -> Result<(), AppError> {
    if !path.is_file() {
        return Ok(());
    }
    let raw = std::fs::read(path).map_err(|e| io_err("read", path, e))?;
    let value: serde_json::Value = serde_json::from_slice(&raw).map_err(|e| json_err(path, e))?;
    let unknown = unknown_pricing_keys(&value);
    if unknown.is_empty() {
        return Ok(());
    }
    Err(io_err(
        "validate",
        path,
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "unknown pricing key(s): {} (serde ignores them silently)",
                unknown.join(", ")
            ),
        ),
    ))
}

/// 收集价目表中不在 schema 内的键路径(排序后返回, 便于稳定输出与测试)
fn unknown_pricing_keys(value: &serde_json::Value) -> Vec<String> {
    let mut out = Vec::new();
    let Some(root) = value.as_object() else {
        return out;
    };
    collect_unknown(root, &ROOT_KEYS, "", &mut out);
    let Some(models) = root.get("models").and_then(|v| v.as_object()) else {
        return out;
    };
    for (model, versions) in models {
        let Some(versions) = versions.as_array() else {
            continue;
        };
        for (i, version) in versions.iter().enumerate() {
            let prefix = format!("models.{model}[{i}]");
            let Some(obj) = version.as_object() else {
                continue;
            };
            collect_unknown(obj, &VERSION_KEYS, &prefix, &mut out);
            if let Some(long) = obj.get("long_context").and_then(|v| v.as_object()) {
                collect_unknown(
                    long,
                    &LONG_CONTEXT_KEYS,
                    &format!("{prefix}.long_context"),
                    &mut out,
                );
            }
            if let Some(peak) = obj.get("peak").and_then(|v| v.as_object()) {
                collect_unknown(peak, &PEAK_KEYS, &format!("{prefix}.peak"), &mut out);
            }
        }
    }
    out.sort();
    out
}

/// 收集对象中 allowed 之外的键(带路径前缀)
fn collect_unknown(
    obj: &serde_json::Map<String, serde_json::Value>,
    allowed: &[&str],
    prefix: &str,
    out: &mut Vec<String>,
) {
    for key in obj.keys() {
        if allowed.contains(&key.as_str()) {
            continue;
        }
        out.push(if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        });
    }
}

/// 把 entries 中出现但价目表精确与前缀均未命中的模型追加为全 null 模板
///
/// 前缀命中的日期变体(如 gpt-5.4 覆盖 gpt-5.4-2026-01-01)不追加模板, 避免冗余;
/// 用户可手动添加日期版精确 key, find_versions 精确优先, 不会被前缀规则覆盖.
/// 返回新增数量; 仅当确有新增时才原子回写(临时文件+rename), 已有条目绝不改动
pub fn sync_models(
    table: &mut PricingFile,
    path: &Path,
    entries: &[UsageEntry],
) -> Result<usize, AppError> {
    let models: BTreeSet<&str> = entries.iter().map(|e| e.model.as_str()).collect();
    let mut added = 0usize;
    for model in models {
        // "unknown" 是各家解析器的兜底名, 进表只会污染定价文件
        if model.is_empty() || model == "unknown" {
            continue;
        }
        if find_versions(table, model).is_none() {
            table
                .models
                .insert(model.to_string(), vec![PricingVersion::default()]);
            added += 1;
        }
    }
    if added == 0 {
        return Ok(0);
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| io_err("create", dir, e))?;
    }
    write_pricing(path, table)?;
    Ok(added)
}

/// 为每条 entry 解析最终成本
///
/// 优先级: force 覆盖(版本标记且已填基础价) > 上游自报 > 表估价 > unpriced
pub fn resolve(entries: &mut [UsageEntry], table: &PricingFile) {
    for entry in entries {
        let version = match_version(table, entry);
        let estimated = version.and_then(|v| estimate(entry, v));
        let forced = version.is_some_and(|v| v.force) && estimated.is_some();
        entry.cost_usd = if forced {
            estimated
        } else {
            entry.self_cost_usd.or(estimated)
        };
    }
}

/// 定位 entry 当前生效的价格版本: 模型匹配 + 本地日期选择最新 since 版本
fn match_version<'a>(table: &'a PricingFile, entry: &UsageEntry) -> Option<&'a PricingVersion> {
    let versions = find_versions(table, &entry.model)?;
    let date = local_date(entry.created_at);
    versions
        .iter()
        .filter(|v| v.since.is_none_or(|since| date >= since))
        .max_by_key(|v| v.since.unwrap_or(NaiveDate::MIN))
}

/// 按定价版本估算单条 entry 成本(USD); 基础价全空(未填)返回 None
fn estimate(entry: &UsageEntry, version: &PricingVersion) -> Option<f64> {
    let mut fields = version.fields;
    // 基础价全 null 视为"用户未填", 不计成本
    if fields.is_empty() {
        return None;
    }
    // 叠加顺序: base -> peak -> long_context, 字段级覆盖
    if let Some(peak) = &version.peak
        && in_peak_hours(peak, entry.created_at)
    {
        fields = peak.fields.overlay(&fields);
    }
    if let Some(long) = &version.long_context {
        let context = entry.input_tokens + entry.cache_read_tokens + entry.cache_creation_tokens;
        if context >= long.above {
            fields = long.fields.overlay(&fields);
        }
    }
    let price = |v: Option<f64>| v.unwrap_or(0.0).max(0.0);
    let cost = entry.input_tokens as f64 * price(fields.input)
        + entry.output_tokens as f64 * price(fields.output)
        + entry.cache_read_tokens as f64 * price(fields.cache_read)
        + entry.cache_creation_tokens as f64 * price(fields.cache_write);
    Some(cost / 1e6)
}

/// 模型名 -> 版本列表: 精确匹配优先, 否则最长前缀匹配(前缀末尾须为非字母数字边界)
///
/// 例: 键 "gpt-5" 可匹配 "gpt-5-codex"/"gpt-5.1-2026" 但不会误配 "gpt-51x"
fn find_versions<'a>(table: &'a PricingFile, model: &str) -> Option<&'a [PricingVersion]> {
    if let Some(v) = table.models.get(model) {
        return Some(v);
    }
    table
        .models
        .iter()
        .filter(|(key, _)| {
            !key.is_empty()
                && model.len() > key.len()
                && model.starts_with(key.as_str())
                && !model.as_bytes()[key.len()].is_ascii_alphanumeric()
        })
        .max_by_key(|(key, _)| key.len())
        .map(|(_, versions)| versions.as_slice())
}

/// 判断 created_at(epoch 秒) 是否落在峰时区间内(任一区间命中即为峰时)
fn in_peak_hours(peak: &PeakPricing, created_at: i64) -> bool {
    let local = created_at + i64::from(peak.utc_offset) * 3600;
    let hour = (local.rem_euclid(86_400) / 3_600) as u8;
    peak.hours.iter().any(|&[start, end]| {
        if start <= end {
            (start..end).contains(&hour)
        } else {
            hour >= start || hour < end
        }
    })
}

#[cfg(test)]
#[path = "tests/prince_test.rs"]
mod tests;
