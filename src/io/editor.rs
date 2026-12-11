//! 编辑器启动
//!
//! 供 `tokrs --price` 使用: 按 `$VISUAL` > `$EDITOR` > 平台默认的顺序解析编辑器.
//! 命令按空白切分(不支持引号, 带空格的路径请使用 PATH 中的命令名);
//! 编辑器继承终端 IO 并等待退出, 退出码非 0 视为编辑失败.

use std::path::Path;
use std::process::Command;

use crate::error::{AppError, io_err};

/// Unix 缺省编辑器候选(按优先级探测)
#[cfg(unix)]
const FALLBACK_EDITORS: [&str; 3] = ["nano", "vim", "vi"];

/// 解析要使用的编辑器命令
///
/// 优先级: `$VISUAL` > `$EDITOR` > 平台默认; 空串视为未设置.
/// 命令按空白切分, 首项为程序, 其余为参数(如 `code --wait`).
/// 无可用编辑器返回 None, 由调用方补充上下文并报错.
pub fn resolve_editor() -> Option<Vec<String>> {
    resolve_editor_with(
        std::env::var("VISUAL").ok().as_deref(),
        std::env::var("EDITOR").ok().as_deref(),
        default_editor(),
    )
}

/// resolve_editor 的纯函数核心(环境值与平台默认可注入, 便于单测)
fn resolve_editor_with(
    visual: Option<&str>,
    editor: Option<&str>,
    fallback: Option<Vec<String>>,
) -> Option<Vec<String>> {
    visual
        .and_then(parse_command)
        .or_else(|| editor.and_then(parse_command))
        .or(fallback)
}

/// 平台默认编辑器: Unix 依次探测 nano/vim/vi, Windows 固定记事本
///
/// POSIX 保证 vi 存在, 探测只为优先选更友好的编辑器;
/// Windows 的 notepad 必定存在, 无需探测(也不处理 PATHEXT).
#[cfg(unix)]
fn default_editor() -> Option<Vec<String>> {
    default_editor_with(command_exists)
}

/// Unix 默认编辑器探测核心(可用性判断可注入, 便于单测)
#[cfg(unix)]
fn default_editor_with(available: impl Fn(&str) -> bool) -> Option<Vec<String>> {
    FALLBACK_EDITORS
        .iter()
        .find(|name| available(name))
        .map(|name| vec![(*name).to_string()])
}

#[cfg(windows)]
fn default_editor() -> Option<Vec<String>> {
    Some(vec!["notepad".to_string()])
}

/// 按空白切分编辑器命令; 空串/纯空白返回 None
///
/// 不支持引号与转义: `EDITOR="code --wait"` 可用,
/// 但带空格的程序路径需借助 PATH 中的命令名(如 Windows 用 `code.cmd`).
fn parse_command(raw: &str) -> Option<Vec<String>> {
    let parts: Vec<String> = raw.split_whitespace().map(str::to_string).collect();
    (!parts.is_empty()).then_some(parts)
}

/// 判断命令是否存在于 PATH(只查文件, 不执行; 仅 Unix 默认探测使用)
#[cfg(unix)]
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
