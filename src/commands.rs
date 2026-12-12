//! 命令解析与运行入口
//!
//! 可以指定:
//! - app种类
//! - 按照day, app, model分组
//! - 按照起始日期统计
//! - 按照结束日期统计
//! - 输出json文件
//! - 合并其他裝置同步來的用量(--merged)
//! - 透过 WebDAV 同步(sync 子命令)
//!
use chrono::NaiveDate;
use clap::{Args, Parser, Subcommand, ValueEnum};
use std::collections::BTreeSet;

use crate::{
    apps,
    error::AppError,
    io::{cli_print, load},
    model::{AppKind, TokenTotals, UsageEntry},
    sync, tokens,
};

/// 分类方法枚举
#[derive(Clone, Copy, Debug, ValueEnum)]
enum GroupBy {
    App,
    Model,
    Day,
}

/// Cli命令结构体
#[derive(Parser)]
#[command(name = "tokrs", about = "Local Token Usage Statistics CLI")]
pub struct Cli {
    #[arg(
        long,
        value_delimiter = ',',
        ignore_case = true,
        // clap 对 ValueEnum 参数自动列出 possible values,
        help = "Applications of Statistics (all by default)"
    )]
    app: Vec<AppKind>,
    #[arg(
        long,
        value_enum,
        default_value_t = GroupBy::App,
        ignore_case = true,
        help = "Grouping"
    )]
    by: GroupBy,
    #[arg(long, short, help = "Start Date YYYY-MM-DD (inclusive)")]
    since: Option<NaiveDate>,
    #[arg(long, short, help = "End Date YYYY-MM-DD (inclusive)")]
    until: Option<NaiveDate>,
    #[arg(long, help = "Output in JSON format")]
    json: bool,
    #[arg(
        long,
        help = "Open the pricing table in $VISUAL/$EDITOR and exit (other options ignored)"
    )]
    price: bool,
    #[arg(
        long,
        help = "Show raw token counts with thousands separators instead of K/M/B/T folding (table output only; JSON is always raw)"
    )]
    raw: bool,
    #[arg(
        long,
        help = "Scan threads per app (default: min(CPU cores, 16, file count); 0 = default; >16 clamped to 16 with a warning; invalid values are rejected by the CLI parser)"
    )]
    threads: Option<usize>,
    #[arg(
        long,
        help = "Include usage cached from other devices (run 'tokrs sync' first)"
    )]
    merged: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

/// 子命令
#[derive(Subcommand)]
enum Command {
    /// Synchronize token usage between devices through a WebDAV server
    Sync(SyncArgs),
}

/// `tokrs sync` 的参数
#[derive(Args)]
struct SyncArgs {
    /// Allow plain HTTP for a non-local server (credentials would be exposed)
    #[arg(long)]
    insecure: bool,
    #[command(subcommand)]
    action: Option<SyncAction>,
}

/// `tokrs sync` 的子命令
#[derive(Subcommand)]
enum SyncAction {
    /// Create ~/.config/tokrs/sync.json (interactive when values are omitted)
    Init(InitArgs),
    /// Show sync state and cached devices
    Status,
    /// List known devices
    Devices,
    /// Rename this device (applied on the next sync)
    Rename {
        /// New display name
        name: String,
    },
}

/// `tokrs sync init` 的参数
#[derive(Args)]
struct InitArgs {
    /// WebDAV root URL (prompted if omitted)
    #[arg(long)]
    url: Option<String>,
    /// WebDAV account (prompted if omitted)
    #[arg(long)]
    account: Option<String>,
    /// Display name for this device (default: hostname)
    #[arg(long = "device-name")]
    device_name: Option<String>,
    /// Allow a plain-HTTP URL for a non-local server
    #[arg(long)]
    insecure: bool,
    /// Overwrite an existing sync.json without asking
    #[arg(long)]
    force: bool,
}

/// 解析 --threads
///
/// 规则:
/// - 0/缺省 → auto
/// - 超上限提示后自动设置;
/// - 负数/非数字由 clap 原生报错终止
fn resolve_threads(raw: Option<usize>) -> Option<usize> {
    match raw {
        None | Some(0) => None,
        Some(n) if n > load::MAX_THREADS => {
            eprintln!(
                ">_: --threads={n} Exceeded the limit of {}, executed according to the limit",
                load::MAX_THREADS
            );
            Some(load::MAX_THREADS)
        }
        Some(n) => Some(n),
    }
}

/// cli运行函数
pub fn run(cli: Cli) -> Result<(), AppError> {
    // --price 是动作旗标: 打开价目表后即退出, 不扫描日志; 其余参数刻意忽略
    if cli.price {
        return apps::prince::edit_pricing();
    }
    if let Some(Command::Sync(args)) = &cli.command {
        return run_sync(args);
    }

    let app_kinds: Vec<AppKind> = if cli.app.is_empty() {
        AppKind::ALL.to_vec()
    } else {
        cli.app
            .iter()
            .copied()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    };
    let local = apps::collect(&app_kinds, resolve_threads(cli.threads))?;

    if cli.merged {
        let (remote, names) = sync::merged_data()?;
        let merged = sync::merge::merge_with_local(local, remote, &names);
        // --app 也要过滤远端快取, 与本机路径一致
        let mut merged: Vec<_> = merged
            .into_iter()
            .filter(|item| app_kinds.contains(&item.entry.app))
            .collect();
        // 定价管线与纯本机路径完全一致: 先在全量上补模板/定价, 再按日期过滤
        let mut entries: Vec<UsageEntry> = merged.iter().map(|item| item.entry.clone()).collect();
        price_entries(&mut entries)?;
        for (item, priced) in merged.iter_mut().zip(entries) {
            item.entry = priced;
        }
        let merged = filter_merged(merged, cli.since, cli.until);
        let entries: Vec<UsageEntry> = merged.iter().map(|item| item.entry.clone()).collect();
        let total = tokens::grand_total(&entries);
        let today = tokens::today_total(&entries);
        let rows = build_rows(&entries, cli.by);
        let devices = sync::merge::device_totals(&merged);
        if cli.json {
            cli_print::print_json_with_devices(&rows, &total, &today, &devices);
        } else {
            let style = number_style(cli.raw);
            cli_print::print_report(&rows, &total, &today, style);
            cli_print::print_device_summary(&devices, &total, style);
        }
        return Ok(());
    }

    let mut entries = local;
    // 价目表: 损坏直接报错不写入; 未覆盖模型自动追加 null 模板(用全量模型, 先于日期过滤)
    price_entries(&mut entries)?;
    let entries = tokens::filter_by_range(entries, cli.since, cli.until);
    let total = tokens::grand_total(&entries);
    let today = tokens::today_total(&entries);
    let rows = build_rows(&entries, cli.by);

    if cli.json {
        cli_print::print_json(&rows, &total, &today);
    } else {
        cli_print::print_report(&rows, &total, &today, number_style(cli.raw));
    }
    Ok(())
}

/// 执行 `tokrs sync ...`
fn run_sync(args: &SyncArgs) -> Result<(), AppError> {
    match &args.action {
        None => {
            let outcome = sync::run(args.insecure)?;
            println!(
                "synced: {} device(s) seen, {} file(s) pulled, {} day(s) pushed, {} failed",
                outcome.devices, outcome.pulled, outcome.pushed, outcome.failed
            );
            if outcome.failed > 0 {
                // 部分檔案沒上傳時不能回報成功, 排程才不會誤以為已同步。
                return Err(crate::error::webdav_err(
                    "sync",
                    "remote",
                    format!("{} file(s) failed; run 'tokrs sync' again", outcome.failed),
                ));
            }
            Ok(())
        }
        Some(SyncAction::Init(args)) => {
            let options = sync::config::InitOptions {
                url: args.url.clone(),
                account: args.account.clone(),
                device_name: args.device_name.clone(),
                insecure: args.insecure,
                force: args.force,
            };
            match sync::config::init(options)? {
                Some(path) => println!(
                    "created {} (0600); run 'tokrs sync' for the first sync",
                    path.display()
                ),
                None => println!("aborted; existing sync.json left unchanged"),
            }
            Ok(())
        }
        Some(SyncAction::Status) => sync::status(),
        Some(SyncAction::Devices) => sync::list_devices(),
        Some(SyncAction::Rename { name }) => sync::rename(name),
    }
}

/// 读取价目表、补齐模型模板并逐条定价
fn price_entries(entries: &mut [UsageEntry]) -> Result<(), AppError> {
    let pricing_path = apps::prince::pricing_path()?;
    let mut table = apps::prince::load_pricing(&pricing_path)?;
    let added = apps::prince::sync_models(&mut table, &pricing_path, entries)?;
    if added > 0 {
        eprintln!(
            ">_: added {added} model(s) to {} (prices null until filled in)",
            pricing_path.display()
        );
    }
    apps::prince::resolve(entries, &table);
    Ok(())
}

fn number_style(raw: bool) -> cli_print::NumberStyle {
    if raw {
        cli_print::NumberStyle::Raw
    } else {
        cli_print::NumberStyle::Folded
    }
}

/// 合并视图的日期过滤(与 tokens::filter_by_range 语义一致, 但保留装置标签)
fn filter_merged(
    merged: Vec<sync::merge::MergedEntry>,
    since: Option<NaiveDate>,
    until: Option<NaiveDate>,
) -> Vec<sync::merge::MergedEntry> {
    merged
        .into_iter()
        .filter(|item| {
            let day = tokens::local_date(item.entry.created_at);
            since.is_none_or(|start| day >= start) && until.is_none_or(|end| day <= end)
        })
        .collect()
}

/// 按分组维度聚合出报表行(纯函数, 便于单测覆盖分组分发)
fn build_rows(entries: &[UsageEntry], by: GroupBy) -> Vec<(String, TokenTotals)> {
    match by {
        GroupBy::App => tokens::aggregate_by_app(entries)
            .into_iter()
            .map(|(app, totals)| (app.to_string(), totals))
            .collect(),
        GroupBy::Model => tokens::aggregate_by_model(entries)
            .into_iter()
            .map(|((app, model), totals)| (format!("{app}/{model}"), totals))
            .collect(),
        GroupBy::Day => tokens::aggregate_by_day(entries)
            .into_iter()
            .map(|(day, totals)| (day.format("%Y-%m-%d").to_string(), totals))
            .collect(),
    }
}

#[cfg(test)]
#[path = "tests/commands_test.rs"]
mod tests;
