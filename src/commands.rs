//! 命令解析与运行入口
//!
//! 可以指定:
//! - app种类
//! - 按照day, app, model分组
//! - 按照起始日期统计
//! - 按照结束日期统计
//! - 输出json文件
//!
use chrono::NaiveDate;
use clap::{Parser, ValueEnum};
use std::collections::BTreeSet;

use crate::{
    apps,
    error::AppError,
    io::{cli_print, load},
    model::{AppKind, TokenTotals, UsageEntry},
    tokens,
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

    let mut entries = apps::collect(&app_kinds, resolve_threads(cli.threads))?;
    // 价目表: 损坏直接报错不写入; 未覆盖模型自动追加 null 模板(用全量模型, 先于日期过滤)
    let pricing_path = apps::prince::pricing_path()?;
    let mut table = apps::prince::load_pricing(&pricing_path)?;
    let added = apps::prince::sync_models(&mut table, &pricing_path, &entries)?;
    if added > 0 {
        eprintln!(
            ">_: added {added} model(s) to {} (prices null until filled in)",
            pricing_path.display()
        );
    }
    apps::prince::resolve(&mut entries, &table);
    let entries = tokens::filter_by_range(entries, cli.since, cli.until);
    let total = tokens::grand_total(&entries);
    let today = tokens::today_total(&entries);
    let rows = build_rows(&entries, cli.by);

    if cli.json {
        cli_print::print_json(&rows, &total, &today);
    } else {
        let style = if cli.raw {
            cli_print::NumberStyle::Raw
        } else {
            cli_print::NumberStyle::Folded
        };
        cli_print::print_report(&rows, &total, &today, style);
    }
    Ok(())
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
