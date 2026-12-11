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
    let any = |_: &str| true;
    // VISUAL 优先
    assert_eq!(
        resolve_editor_with(Some("code --wait"), Some("nano"), any),
        Some(vec!["code".into(), "--wait".into()])
    );
    // VISUAL 为空串视为未设置, 回退 EDITOR
    assert_eq!(
        resolve_editor_with(Some("  "), Some("vim -f"), any),
        Some(vec!["vim".into(), "-f".into()])
    );
}

#[test]
fn test_resolve_editor_fallback() {
    // 按 nano -> vim -> vi 顺序取第一个可用项
    assert_eq!(
        resolve_editor_with(None, None, |name| name == "vim"),
        Some(vec!["vim".into()])
    );
    assert_eq!(
        resolve_editor_with(None, None, |name| name == "nano" || name == "vi"),
        Some(vec!["nano".into()])
    );
    // 一个都没有
    assert_eq!(resolve_editor_with(None, None, |_| false), None);
}

#[test]
fn test_run_missing_editor_is_err() {
    let editor = vec!["tokrs-editor-does-not-exist".to_string()];
    assert!(run(&editor, std::path::Path::new("pricing.json")).is_err());
}
