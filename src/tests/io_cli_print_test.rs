use super::*;

#[test]
fn test_thousands() {
    assert_eq!(thousands(0), "0");
    assert_eq!(thousands(999), "999");
    assert_eq!(thousands(1_000), "1,000");
    assert_eq!(thousands(76_780_408), "76,780,408");
}

#[test]
fn test_fold_tokens() {
    // 小于 1000 原样
    assert_eq!(fold_tokens(0), "0");
    assert_eq!(fold_tokens(999), "999");
    // 固定两位小数
    assert_eq!(fold_tokens(1_000), "1.00 K");
    assert_eq!(fold_tokens(1_500), "1.50 K");
    // 百分位四舍五入: 999.994 K 保留, 999.995 K 进位到 1.00 M
    assert_eq!(fold_tokens(999_994), "999.99 K");
    assert_eq!(fold_tokens(999_995), "1.00 M");
    assert_eq!(fold_tokens(10_000_000), "10.00 M");
    assert_eq!(fold_tokens(100_000_000), "100.00 M");
    assert_eq!(fold_tokens(1_780_000_000), "1.78 B");
    assert_eq!(fold_tokens(1_000_000_000_000), "1.00 T");
}

#[test]
fn test_row_cells_number_style() {
    let totals = TokenTotals {
        requests: 1_234,
        input_tokens: 10_000_000,
        output_tokens: 1_500,
        cache_read_tokens: 1_780_000_000,
        cache_creation_tokens: 999,
        cost_usd: 0.0,
        unpriced: 0,
    };
    let folded = row_cells("k", &totals, NumberStyle::Folded);
    // Requests 恒千分位, 不参与折叠
    assert_eq!(folded[1], "1,234");
    assert_eq!(folded[2], "10.00 M");
    assert_eq!(folded[3], "1.50 K");
    assert_eq!(folded[4], "1.78 B");
    assert_eq!(folded[5], "999");
    assert_eq!(folded[6], fold_tokens(totals.total_tokens()));

    let raw = row_cells("k", &totals, NumberStyle::Raw);
    assert_eq!(raw[1], "1,234");
    assert_eq!(raw[2], "10,000,000");
    assert_eq!(raw[3], "1,500");
    assert_eq!(raw[4], "1,780,000,000");
    assert_eq!(raw[5], "999");
    assert_eq!(raw[6], thousands(totals.total_tokens()));
}

#[test]
fn test_cost_text() {
    let all_unpriced = TokenTotals {
        requests: 3,
        unpriced: 3,
        ..Default::default()
    };
    assert_eq!(cost_text(&all_unpriced), "-");
    let partial = TokenTotals {
        requests: 3,
        cost_usd: 1.5,
        unpriced: 1,
        ..Default::default()
    };
    assert_eq!(cost_text(&partial), "$1.50*");
    let small = TokenTotals {
        requests: 1,
        cost_usd: 0.0042,
        ..Default::default()
    };
    assert_eq!(cost_text(&small), "$0.0042");
    // 已定价部分合计恰为 0 且仍有 unpriced: 显示 $0.00* 而非 "-"
    let zero_priced = TokenTotals {
        requests: 2,
        unpriced: 1,
        ..Default::default()
    };
    assert_eq!(cost_text(&zero_priced), "$0.00*");
}
