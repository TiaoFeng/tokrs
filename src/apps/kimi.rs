//! kimi-code 日志解析
//!
//! 数据源: `~/.kimi-code/sessions/<wd_key>/<session_id>/agents/<agentId>/wire.jsonl`
//! 只统计 type=="usage.record" 事件; 经实测每条是一次真实 LLM 调用的定值面值
//! (与 llm.request 一一对应, 每 step 恰好一条), 逐条相加即官方计费口径
//! inputOther 为 fresh input(不含缓存, 实测恒小于 cacheRead), thinking token 已并入 output,
//! 故不经 fresh_input 归一(与 claude 同款); kimi 无自报成本, 交由定价表估价
//! model 为完整别名(moonshot-cn/kimi-k3), 经 apps::normalize_model 统一归一(剥前缀/小写)落表
//! (全 app 统一, 同模型跨渠道合并计价; 中转渠道无法区分, 与项目现状一致)
//! 去重键: 不含 session 的内容签名(agent:time:model:usage 四元),
//! fork/恢复会逐字节复制 wire.jsonl(time/usage 保持)→签名一致天然去重, 防双算;
//! 真实失败重试的 time 毫秒不同→各自入账, 与官方二次计费一致
//!
use std::{
    collections::{HashMap, hash_map::Entry},
    ffi::OsStr,
    path::{Path, PathBuf},
};

use crate::{
    apps::{normalize_model, value_hash},
    error::AppError,
    io::{load, progress::Progress},
    model::{AppKind, UsageEntry},
};

const MAX_DEPTH: usize = 5;

/// 行级预过滤 needle: wire.jsonl 绝大多数行是 llm.request 等其它事件, 只解析
/// 用量记录(type 定值 ASCII 不含转义), 其余零分配跳过(对齐 codex 同款机制)
const KIMI_LINE_NEEDLES: [&str; 1] = ["\"usage.record\""];

/// kimi 数据根(官方 KIMI_CODE_HOME > ~/.kimi-code, 会话/日志等随根迁移);
/// 环境变量经 load::env_abs_path 归一(~/ 展开, 非绝对警告后回退默认)
fn kimi_base(home: &Path, env: Option<&OsStr>) -> PathBuf {
    load::env_abs_path("KIMI_CODE_HOME", env, home).unwrap_or_else(|| home.join(".kimi-code"))
}

pub fn collect(threads: Option<usize>) -> Result<Vec<UsageEntry>, AppError> {
    let base = kimi_base(
        &load::home_dir()?,
        std::env::var_os("KIMI_CODE_HOME").as_deref(),
    )
    .join("sessions");
    if !base.is_dir() {
        return Ok(Vec::new());
    }
    collect_from_with(&base, threads)
}

fn collect_from_with(base: &Path, threads: Option<usize>) -> Result<Vec<UsageEntry>, AppError> {
    // 预筛真正解析的文件(只认 wire.jsonl, 排除 tasks/blobs 等目录的其它 jsonl, 对齐 grok),
    // 总字节数供进度条按字节推进
    let files: Vec<PathBuf> = load::discover_files(base, "jsonl", MAX_DEPTH)
        .into_iter()
        .filter(|f| load::file_name_str(f) == "wire.jsonl")
        .collect();
    let threads = threads.unwrap_or_else(|| load::auto_threads(files.len()));
    let progress = Progress::start("kimi", load::total_bytes(&files), files.len());
    // 并行逐文件解析(session_id/内容签名均为文件内状态);
    // 单文件读取失败警告+err 计数后该文件不计, 不中止全局
    let per_file: Vec<HashMap<String, UsageEntry>> =
        load::map_files(&files, threads, &progress, parse_wire);
    progress.finish();
    // 合并: 按文件序 first-wins(fork 复制出的副本会话靠先到者去重, files
    // 确定性排序, 与串行单全局 map 逐字一致)
    let mut candidates: HashMap<String, UsageEntry> = HashMap::new();
    for map in per_file {
        for (key, entry) in map {
            candidates.entry(key).or_insert(entry);
        }
    }
    Ok(candidates.into_values().collect())
}

/// 解析单个 wire.jsonl: 返回该文件的去重表(内容签名 → entry)
fn parse_wire(file: &Path, progress: &Progress) -> HashMap<String, UsageEntry> {
    let mut candidates: HashMap<String, UsageEntry> = HashMap::new();
    // 会话 ID = 路径中 "session_" 前缀的祖先目录名(仅备查, 不进 dedup 键)
    let session_id = file.ancestors().find_map(|p| {
        p.file_name()
            .and_then(|n| n.to_str())
            .filter(|n| n.starts_with("session_"))
            .map(str::to_string)
    });
    // 单文件读取失败警告+err 计数后跳过(不中止全局); 逐行流式防 GB 级文件整读驻留
    if let Err(e) = load::for_each_jsonl_progress(file, &KIMI_LINE_NEEDLES, progress, |record| {
        if load::str_get(&record, &["type"]) != Some("usage.record") {
            return true;
        }
        // 显式标为其它 scope(如未来版本的 session 级聚合快照)即使带 usage 也跳过, 防双算;
        // 字段缺失则向后兼容放行(对齐 grok 对 sessionUpdate 的处理)
        let scope = load::str_get(&record, &["usageScope"]);
        if scope.is_some() && scope != Some("turn") {
            return true;
        }
        let Some(usage) = record.get("usage").filter(|u| u.is_object()) else {
            return true;
        };
        // 四项 token 全零的记录跳过(claude 同款); 无任何成本来源可保留
        let input = load::u64_get(usage, &["inputOther"]);
        let output = load::u64_get(usage, &["output"]);
        let cache_read = load::u64_get(usage, &["inputCacheRead"]);
        let cache_creation = load::u64_get(usage, &["inputCacheCreation"]);
        if input == 0 && output == 0 && cache_read == 0 && cache_creation == 0 {
            return true;
        }
        // model 为完整别名(moonshot-cn/kimi-k3), 全 app 统一经 normalize_model 归一
        // (剥前缀/小写/空值兜底); 同模型跨渠道合并计价, 通道区分不支持(项目现状)
        let model = load::str_get(&record, &["model"])
            .map_or_else(|| "unknown".to_string(), normalize_model);
        let created_at = record
            .get("time")
            .and_then(load::timestamp_to_epoch)
            .unwrap_or_else(load::now_epoch);
        // 原始时间值: 数字或数字字符串(与 timestamp_to_epoch 的自适应口径一致);
        // 只用于去重身分, created_at 仍由 timestamp_to_epoch 解析
        let raw_time = record.get("time").and_then(|value| {
            value
                .as_i64()
                .or_else(|| value.as_str().and_then(|s| s.parse::<i64>().ok()))
        });
        // 毫秒原值进 dedup 键(转秒会丢失重试区分度); 缺失时退回秒值
        let time_raw = raw_time.unwrap_or(created_at);
        let agent_id = load::str_get(&record, &["agentId"]).unwrap_or("main");
        let key =
            format!("{agent_id}:{time_raw}:{model}:{input}:{output}:{cache_read}:{cache_creation}");
        match candidates.entry(key) {
            Entry::Vacant(vacant) => {
                // kimi 无自报成本, 待定价表估价; 跨装置去重 id 只取
                // agent 与原始时间值(不含 model/用量: parser 改版不换键);
                // 完全缺失时用整条原始内容哈希, 重扫稳定且 fork 副本仍去重
                let entry_id = match raw_time {
                    Some(ms) => format!("{agent_id}:{ms}"),
                    None => format!("{agent_id}:untimed:{}", value_hash(&record)),
                };
                vacant.insert(
                    UsageEntry::new(
                        AppKind::Kimi,
                        model,
                        session_id.clone(),
                        created_at,
                        input,
                        output,
                        cache_read,
                        cache_creation,
                        None,
                    )
                    .with_entry_id(entry_id),
                );
            }
            // 签名一致即同一事件的 fork 副本, 面值定值记录内容相同, 保留先到者
            Entry::Occupied(_) => {}
        }
        true
    }) {
        load::warn_file(&e);
        progress.note_error();
    }
    candidates
}

/// 测试便捷入口(auto 线程); 生产路径经 collect(threads)
#[cfg(test)]
pub fn collect_from(base: &Path) -> Result<Vec<UsageEntry>, AppError> {
    collect_from_with(base, None)
}

#[cfg(test)]
#[path = "tests/kimi_test.rs"]
mod tests;
