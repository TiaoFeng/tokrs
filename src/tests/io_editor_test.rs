use super::*;

#[test]
fn test_parse_command() {
    assert_eq!(
        parse_command("code --wait"),
        Some(vec!["code".into(), "--wait".into()])
    );
    assert_eq!(parse_command("  nano  "), Some(vec!["nano".into()]));
    assert_eq!(parse_command(""), None);
    assert_eq!(parse_command("   "), None);
}

#[test]
fn test_resolve_editor_precedence() {
    let fallback = || Some(vec!["nano".to_string()]);
    // VISUAL 优先
    assert_eq!(
        resolve_editor_with(Some("code --wait"), Some("vim"), fallback()),
        Some(vec!["code".into(), "--wait".into()])
    );
    // VISUAL 为空串视为未设置, 回退 EDITOR
    assert_eq!(
        resolve_editor_with(Some("  "), Some("vim -f"), fallback()),
        Some(vec!["vim".into(), "-f".into()])
    );
    // 都未设置: 使用平台默认
    assert_eq!(
        resolve_editor_with(None, None, fallback()),
        Some(vec!["nano".into()])
    );
    // 平台默认也没有可用编辑器
    assert_eq!(resolve_editor_with(None, None, None), None);
}

#[cfg(unix)]
#[test]
fn test_default_editor_probe_order() {
    // 按 nano -> vim -> vi 顺序取第一个可用项
    assert_eq!(
        default_editor_with(|name| name == "vim"),
        Some(vec!["vim".into()])
    );
    assert_eq!(
        default_editor_with(|name| name == "nano" || name == "vi"),
        Some(vec!["nano".into()])
    );
    // 一个都没有
    assert_eq!(default_editor_with(|_| false), None);
}

#[test]
fn test_run_missing_editor_is_err() {
    let editor = vec!["tokrs-editor-does-not-exist".to_string()];
    assert!(run(&editor, std::path::Path::new("pricing.json")).is_err());
}
