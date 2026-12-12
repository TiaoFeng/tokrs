use super::*;
use crate::model::AppKind;

fn entry(model: &str, ts: i64, input: u64, output: u64) -> UsageEntry {
    UsageEntry::new(
        AppKind::Claude,
        model.to_string(),
        Some("session-1".to_string()),
        ts,
        input,
        output,
        0,
        0,
        None,
    )
}

fn record(entry: &UsageEntry) -> SyncRecord {
    SyncRecord::from_entry(entry)
}

#[test]
fn key_depends_on_content() {
    let a = entry("m", 100, 10, 5);
    let b = entry("m", 100, 10, 5);
    let c = entry("m", 100, 11, 5);
    assert_eq!(sync_key(&a), sync_key(&b));
    assert_ne!(sync_key(&a), sync_key(&c));
}

#[test]
fn key_ignores_parser_fields_when_entry_id_is_present() {
    // 同一上游 id: model 與 token 計數怎麼改都不換鍵(parser 改版不污染歷史)
    let a = entry("model-x", 100, 10, 5).with_entry_id("msg-1");
    let b = entry("model-y", 200, 20, 8).with_entry_id("msg-1");
    assert_eq!(sync_key(&a), sync_key(&b));
}

#[test]
fn different_entry_ids_do_not_collide() {
    let a = entry("m", 100, 10, 5).with_entry_id("msg-1");
    let b = entry("m", 100, 10, 5).with_entry_id("msg-2");
    assert_ne!(sync_key(&a), sync_key(&b));
}

#[test]
fn missing_entry_id_falls_back_to_content_key() {
    let a = entry("m", 100, 10, 5);
    let b = entry("m", 100, 10, 5);
    let c = entry("m", 100, 11, 5);
    assert_eq!(sync_key(&a), sync_key(&b));
    assert_ne!(sync_key(&a), sync_key(&c));
}

#[test]
fn same_entry_id_merges_by_max_across_parser_versions() {
    let base = record(&entry("model-x", 100, 10, 5).with_entry_id("msg-1"));
    let larger = record(&entry("model-y-longer", 200, 20, 8).with_entry_id("msg-1"));
    let merged = union_by_key(&[base], &[larger]);
    assert_eq!(merged.len(), 1);
    assert_eq!(merged[0].input, 20);
    assert_eq!(merged[0].output, 8);
    assert_eq!(merged[0].model, "model-y-longer");
}

#[test]
fn key_does_not_leak_session_id() {
    let key = sync_key(&entry("m", 100, 10, 5));
    assert!(!key.contains("session-1"));
    assert_eq!(key.len(), 16);
}

#[test]
fn record_roundtrip() {
    let original = entry("m", 100, 10, 5);
    let back = record(&original).to_entry().unwrap();
    assert_eq!(back.app, original.app);
    assert_eq!(back.created_at, original.created_at);
    assert_eq!(back.input_tokens, original.input_tokens);
    assert_eq!(back.output_tokens, original.output_tokens);
}

#[test]
fn union_is_idempotent() {
    let records = vec![record(&entry("m", 100, 10, 5))];
    assert_eq!(union_by_key(&records, &records), records);
}

#[test]
fn union_merges_same_key_by_max() {
    let base = record(&entry("m", 100, 10, 5));
    let mut larger = base.clone();
    larger.input = 20;
    larger.output = 8;
    let merged = union_by_key(&[base], &[larger]);
    assert_eq!(merged.len(), 1);
    assert_eq!(merged[0].input, 20);
    assert_eq!(merged[0].output, 8);
}

#[test]
fn overlapping_remote_records_are_attributed_to_local() {
    let local = entry("m", 100, 10, 5);
    let remote = vec![("dev-a".to_string(), record(&local))];
    let mut names = BTreeMap::new();
    names.insert("dev-a".to_string(), "laptop".to_string());
    let merged = merge_with_local(vec![local], remote, &names);
    assert_eq!(merged.len(), 1);
    assert!(merged[0].device.is_none());
}

#[test]
fn same_key_merges_by_max_regardless_of_order() {
    // 同一上游 id 在兩台裝置上解析出不同欄位: 合併必須與順序無關
    let local = entry("model-a", 100, 10, 5).with_entry_id("msg-1");
    let other = entry("model-b-longer", 200, 20, 8).with_entry_id("msg-1");
    let names = BTreeMap::new();

    let forward = merge_with_local(
        vec![local.clone()],
        vec![("dev-a".to_string(), record(&other))],
        &names,
    );
    let backward = merge_with_local(
        vec![other.clone()],
        vec![("dev-a".to_string(), record(&local))],
        &names,
    );

    assert_eq!(forward.len(), 1);
    assert_eq!(backward.len(), 1);
    assert_eq!(forward[0].entry, backward[0].entry);
    assert_eq!(forward[0].entry.input_tokens, 20);
    assert_eq!(forward[0].entry.output_tokens, 8);
    assert_eq!(forward[0].entry.created_at, 200);
    assert_eq!(forward[0].entry.model, "model-b-longer");
}

#[test]
fn remote_only_attribution_uses_smallest_device_id() {
    let remote_entry = entry("m", 100, 10, 5);
    let mut names = BTreeMap::new();
    names.insert("dev-a".to_string(), "alpha".to_string());
    names.insert("dev-b".to_string(), "beta".to_string());
    let forward = merge_with_local(
        Vec::new(),
        vec![
            ("dev-b".to_string(), record(&remote_entry)),
            ("dev-a".to_string(), record(&remote_entry)),
        ],
        &names,
    );
    let backward = merge_with_local(
        Vec::new(),
        vec![
            ("dev-a".to_string(), record(&remote_entry)),
            ("dev-b".to_string(), record(&remote_entry)),
        ],
        &names,
    );
    assert_eq!(forward[0].device.as_deref(), Some("alpha"));
    assert_eq!(backward[0].device.as_deref(), Some("alpha"));
}

#[test]
fn remote_only_records_are_attributed_to_device() {
    let remote = vec![("dev-a".to_string(), record(&entry("m", 100, 10, 5)))];
    let mut names = BTreeMap::new();
    names.insert("dev-a".to_string(), "laptop".to_string());
    let merged = merge_with_local(Vec::new(), remote, &names);
    assert_eq!(merged.len(), 1);
    assert_eq!(merged[0].device.as_deref(), Some("laptop"));
}

#[test]
fn device_totals_put_local_first() {
    let local = entry("m", 100, 10, 5);
    let remote = vec![("dev-a".to_string(), record(&entry("m", 200, 20, 7)))];
    let mut names = BTreeMap::new();
    names.insert("dev-a".to_string(), "laptop".to_string());
    let merged = merge_with_local(vec![local], remote, &names);
    let totals = device_totals(&merged);
    assert_eq!(totals.len(), 2);
    assert_eq!(totals[0].0, "local");
    assert_eq!(totals[0].1.requests, 1);
    assert_eq!(totals[1].0, "laptop");
    assert_eq!(totals[1].1.requests, 1);
}

#[test]
fn validate_rejects_bad_records() {
    let now = 1_800_000_000;
    let mut candidate = record(&entry("m", 1_700_000_000, 10, 5));
    assert!(candidate.validate(now).is_ok());
    candidate.ts = 0;
    assert!(candidate.validate(now).is_err());
    candidate.ts = 1_700_000_000;
    candidate.key = "zz".to_string();
    assert!(candidate.validate(now).is_err());
    candidate.key = "0123456789abcdef".to_string();
    candidate.self_cost = Some(f64::NAN);
    assert!(candidate.validate(now).is_err());
}

#[test]
fn unknown_app_is_skipped() {
    let mut bogus = record(&entry("m", 100, 10, 5));
    bogus.app = "not-an-app".to_string();
    assert!(bogus.to_entry().is_none());
    let merged = merge_with_local(
        Vec::new(),
        vec![("dev".to_string(), bogus)],
        &BTreeMap::new(),
    );
    assert!(merged.is_empty());
}
