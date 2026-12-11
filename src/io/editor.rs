//! 编辑器启动
//!
//! 供 `tokrs --price` 使用: 解析 `$VISUAL`/`$EDITOR`(可带参数),
//! 缺省时依次探测 nano/vim/vi; 编辑器继承终端 IO 并等待退出,
//! 退出码非 0 视为编辑失败.

use std::path::Path;
use std::process::Command;

use crate::error::{AppError, io_err};

/// 缺省编辑器候选(按优先级)
const FALLBACK_EDITORS: [&str; 3] = ["nano", "vim", "vi"];

/// 解析要使用的编辑器命令
///
/// 优先级: `$VISUAL` > `$EDITOR` > 缺省候选; 空串视为未设置.
/// 命令按空白切分, 首项为程序, 其余为参数(如 `code --wait`).
/// 无可用编辑器返回 None, 由调用方补充上下文并报错.
pub fn resolve_editor() -> Option<Vec<String>> {
    resolve_editor_with(
        std::env::var("VISUAL").ok().as_deref(),
        std::env::var("EDITOR").ok().as_deref(),
        command_exists,
    )
}

/// resolve_editor 的纯函数核心(环境值与可用性探测可注入, 便于单测)
fn resolve_editor_with(
    visual: Option<&str>,
    editor: Option<&str>,
    available: impl Fn(&str) -> bool,
) -> Option<Vec<String>> {
    visual
        .and_then(parse_command)
        .or_else(|| editor.and_then(parse_command))
        .or_else(|| {
            FALLBACK_EDITORS
                .iter()
                .find(|name| available(name))
                .map(|name| vec![(*name).to_string()])
        })
}

/// 按空白切分编辑器命令; 空串/纯空白返回 None
fn parse_command(raw: &str) -> Option<Vec<String>> {
    let parts: Vec<String> = raw.split_whitespace().map(str::to_string).collect();
    (!parts.is_empty()).then_some(parts)
}

/// 判断命令是否存在于 PATH(只查文件, 不执行)
fn command_exists(name: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|dir| dir.join(name).is_file()))
        .unwrap_or(false)
}

/// 启动编辑器并等待退出; 非 0 退出码视为失败
pub fn run(editor: &[String], path: &Path) -> Result<(), AppError> {
    let Some((program, args)) = editor.split_first() else {
        return Err(io_err(
            "launch editor",
            path,
            std::io::Error::new(std::io::ErrorKind::NotFound, "empty editor command"),
        ));
    };
    let status = Command::new(program)
        .args(args)
        .arg(path)
        .status()
        .map_err(|e| io_err("launch editor", path, e))?;
    if status.success() {
        return Ok(());
    }
    Err(io_err(
        "edit",
        path,
        std::io::Error::other(format!("editor exited with {status}")),
    ))
}

#[cfg(test)]
#[path = "../tests/io_editor_test.rs"]
mod tests;
