//! Cli格式化输出
//!
//! 表格输出格式使用ASCII编码
use comfy_table::presets::ASCII_HORIZONTAL_ONLY;
use comfy_table::{Attribute, Cell, Table};
use serde_json::json;

use crate::model::TokenTotals;

const HEADERS: [&str; 8] = [
    "Key",
    "Requests",
    "Input",
    "Output",
    "Cache Read",
    "Cache Write",
    "Total",
    "Cost",
];

/// Token 数字显示风格(仅影响表格; JSON 永远输出原始整数)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NumberStyle {
    /// 折叠为 K/M/B/T, 如 10.00M
    Folded,
    /// 原始千分位, 如 10,000,000
    Raw,
}

/// 输出最终报表业务函数
pub fn print_report(
    rows: &[(String, TokenTotals)],
    total: &TokenTotals,
    today: &TokenTotals,
    style: NumberStyle,
) {
    if rows.is_empty() {
        println!(">_: No usage data found.");
        return;
    }
    let mut table = Table::new();
    table.load_style(ASCII_HORIZONTAL_ONLY);
    table.set_header(HEADERS);
    table.add_row(bold_row("Today", today, style));
    for (key, totals) in rows {
        table.add_row(row_cells(key, totals, style));
    }
    table.add_row(bold_row("Total", total, style));
    println!("{table}");
    if total.unpriced > 0 {
        println!(
            "  * {} request(s) unpriced, cost not counted",
            total.unpriced
        );
    }
}

/// 输出json格式业务函数
///
/// 使用serde_json格式化输出
pub fn print_json(rows: &[(String, TokenTotals)], total: &TokenTotals, today: &TokenTotals) {
    print_json_impl(rows, total, today, &[]);
}

/// 输出合并视图的json(额外带各裝置小计)
pub fn print_json_with_devices(
    rows: &[(String, TokenTotals)],
    total: &TokenTotals,
    today: &TokenTotals,
    devices: &[(String, TokenTotals)],
) {
    print_json_impl(rows, total, today, devices);
}

fn print_json_impl(
    rows: &[(String, TokenTotals)],
    total: &TokenTotals,
    today: &TokenTotals,
    devices: &[(String, TokenTotals)],
) {
    let mut doc = json!({
        "rows": rows
            .iter()
            .map(|(key, totals)| json!({ "key": key, "totals": totals_json(totals) }))
            .collect::<Vec<_>>(),
        "total": totals_json(total),
        "today": totals_json(today),
    });
    if !devices.is_empty() {
        doc["devices"] = json!(
            devices
                .iter()
                .map(|(device, totals)| json!({ "device": device, "totals": totals_json(totals) }))
                .collect::<Vec<_>>()
        );
    }
    println!("{}", serde_json::to_string_pretty(&doc).unwrap_or_default());
}

/// 输出各裝置小计与合计(仅 `--merged` 时调用)
pub fn print_device_summary(
    devices: &[(String, TokenTotals)],
    total: &TokenTotals,
    style: NumberStyle,
) {
    if devices.is_empty() {
        return;
    }
    let mut table = Table::new();
    table.load_style(ASCII_HORIZONTAL_ONLY);
    table.set_header(["Device", "Requests", "Total", "Cost"]);
    for row in device_summary_rows(devices, total, style) {
        table.add_row(row);
    }
    println!("{table}");
}

/// 裝置小计表的资料行; 最后一行为合计并加粗
///
/// 合计直接取自调用端传入的 total(与主表同源), 而非自行加总各裝置,
/// 避免浮点成本因加总顺序不同而在末位产生差异。
fn device_summary_rows(
    devices: &[(String, TokenTotals)],
    total: &TokenTotals,
    style: NumberStyle,
) -> Vec<Vec<Cell>> {
    let mut rows: Vec<Vec<Cell>> = devices
        .iter()
        .map(|(device, totals)| {
            device_cells(device, totals, style)
                .into_iter()
                .map(Cell::new)
                .collect()
        })
        .collect();
    rows.push(bold_cells(device_cells("Total", total, style)));
    rows
}

/// 裝置小计表的四栏内容: 名稱、Requests、Total、Cost
fn device_cells(name: &str, totals: &TokenTotals, style: NumberStyle) -> Vec<String> {
    let total = match style {
        NumberStyle::Folded => fold_tokens(totals.total_tokens()),
        NumberStyle::Raw => thousands(totals.total_tokens()),
    };
    vec![
        name.to_string(),
        thousands(totals.requests),
        total,
        cost_text(totals),
    ]
}

/// 输出每个json块的格式
fn totals_json(totals: &TokenTotals) -> serde_json::Value {
    json!({
        "requests": totals.requests,
        "input_tokens": totals.input_tokens,
        "output_tokens": totals.output_tokens,
        "cache_read_tokens": totals.cache_read_tokens,
        "cache_creation_tokens": totals.cache_creation_tokens,
        "total_tokens": totals.total_tokens(),
        "cost_usd": totals.cost_usd,
        "unpriced": totals.unpriced,
    })
}

/// 成本单元格:
///
/// 无定价显示 "-", 有价显示美元(小额 4 位小数), 部分无价加 "*"
fn cost_text(totals: &TokenTotals) -> String {
    if totals.unpriced == totals.requests {
        return "-".to_string();
    }
    let s = fmt_usd(totals.cost_usd);
    if totals.unpriced > 0 {
        format!("{s}*")
    } else {
        s
    }
}

/// 小额(< 0.01)显示四位小数, 其余显示两位
fn fmt_usd(cost: f64) -> String {
    if cost > 0.0 && cost < 0.01 {
        format!("${cost:.4}")
    } else {
        format!("${cost:.2}")
    }
}

/// 生成普通行函数
///
/// Requests 恒为千分位; token 字段随 style 折叠或保留千分位
fn row_cells(key: &str, totals: &TokenTotals, style: NumberStyle) -> Vec<String> {
    let tokens = |n: u64| match style {
        NumberStyle::Folded => fold_tokens(n),
        NumberStyle::Raw => thousands(n),
    };
    vec![
        key.to_string(),
        thousands(totals.requests),
        tokens(totals.input_tokens),
        tokens(totals.output_tokens),
        tokens(totals.cache_read_tokens),
        tokens(totals.cache_creation_tokens),
        tokens(totals.total_tokens()),
        cost_text(totals),
    ]
}

/// 返回加粗的行
///
/// 用于Today行加粗显示
fn bold_row(key: &str, totals: &TokenTotals, style: NumberStyle) -> Vec<Cell> {
    bold_cells(row_cells(key, totals, style))
}

/// 将整行储存格加粗(主表与裝置表共用)
fn bold_cells(cells: Vec<String>) -> Vec<Cell> {
    cells
        .into_iter()
        .map(|c| Cell::new(c).add_attribute(Attribute::Bold))
        .collect()
}

/// 折叠 token 数字为 K/M/B/T, 固定两位小数
///
/// 小于 1000 原样输出; 四舍五入后达到 1000.00 且有更大单位时升一级,
/// 避免出现 "1000.00K"; 全程整数运算(u128 防溢出), 避免浮点误差.
fn fold_tokens(n: u64) -> String {
    const UNITS: [(&str, u64); 4] = [
        ("K", 1_000),
        ("M", 1_000_000),
        ("B", 1_000_000_000),
        ("T", 1_000_000_000_000),
    ];
    if n < 1_000 {
        return n.to_string();
    }
    let mut idx = UNITS.iter().rposition(|(_, unit)| n >= *unit).unwrap_or(0);
    loop {
        let unit = u128::from(UNITS[idx].1);
        // 四舍五入到百分位
        let hundredths = (u128::from(n) * 100 + unit / 2) / unit;
        if hundredths >= 100_000 && idx + 1 < UNITS.len() {
            idx += 1;
            continue;
        }
        return format!(
            "{}.{:02}{}",
            hundredths / 100,
            hundredths % 100,
            UNITS[idx].0
        );
    }
}

/// 用于每三位标记','
fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (idx, b) in digits.bytes().enumerate() {
        if idx > 0 && (digits.len() - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(char::from(b));
    }
    out
}

#[cfg(test)]
#[path = "../tests/io_cli_print_test.rs"]
mod tests;
