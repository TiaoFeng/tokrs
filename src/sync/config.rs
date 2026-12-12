//! 同步設定、路徑與秘密來源
//!
//! 非秘密設定存於 `$XDG_CONFIG_HOME/tokrs/sync.json`(0600):
//! WebDAV 位址、帳號與裝置顯示名。WebDAV 應用密碼與加密口令**永不落盤**,
//! 只從環境變數或 TTY 提示讀取:
//!
//! - `TOKRS_WEBDAV_PASSWORD`
//! - `TOKRS_SYNC_PASSPHRASE`
//!
//! 非互動環境(排程、管線)必須以環境變數提供, 缺少時直接報錯。

use std::io::IsTerminal;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::error::{AppError, io_err, webdav_err};
use crate::io::load;

/// WebDAV 應用密碼的環境變數
pub const WEBDAV_PASSWORD_ENV: &str = "TOKRS_WEBDAV_PASSWORD";
/// 同步加密口令的環境變數
pub const SYNC_PASSPHRASE_ENV: &str = "TOKRS_SYNC_PASSPHRASE";

/// 同步設定(不含任何秘密)
#[derive(Clone, Serialize, Deserialize)]
pub struct SyncConfig {
    #[serde(default)]
    pub version: u32,
    /// WebDAV 根位址
    pub url: String,
    /// WebDAV 帳號
    pub account: String,
    /// 本機裝置顯示名(僅存在於加密的 device.enc)
    #[serde(default)]
    pub device_name: Option<String>,
}

impl std::fmt::Debug for SyncConfig {
    /// 遮罩帳號, 避免 `{:?}` 洩漏個人資訊
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SyncConfig")
            .field("version", &self.version)
            .field("url", &self.url)
            .field("account", &"<redacted>")
            .field("device_name", &self.device_name)
            .finish()
    }
}

impl SyncConfig {
    /// 讀取設定; 檔案不存在或格式錯誤時回報含路徑的錯誤
    pub fn load() -> Result<Self, AppError> {
        let path = config_path()?;
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(webdav_err(
                    "load sync config",
                    path.display().to_string(),
                    "sync is not configured; run 'tokrs sync init' first",
                ));
            }
            Err(err) => return Err(io_err("read sync config", &path, err)),
        };
        let config: SyncConfig =
            serde_json::from_slice(&bytes).map_err(|err| crate::error::json_err(&path, err))?;
        Ok(config)
    }

    /// 原子寫入設定(0600)
    pub fn save(&self) -> Result<(), AppError> {
        self.save_to(&config_path()?)
    }

    /// 寫入指定路徑(測試用)
    fn save_to(&self, path: &Path) -> Result<(), AppError> {
        let bytes = serde_json::to_vec_pretty(self).map_err(|err| {
            webdav_err(
                "serialize sync config",
                path.display().to_string(),
                err.to_string(),
            )
        })?;
        super::state::write_private_atomic(path, &bytes)
    }
}

/// 設定檔路徑
pub fn config_path() -> Result<PathBuf, AppError> {
    Ok(xdg_dir("XDG_CONFIG_HOME", ".config")?
        .join("tokrs")
        .join("sync.json"))
}

/// 狀態目錄(device id、ETag 索引)
pub fn state_dir() -> Result<PathBuf, AppError> {
    Ok(xdg_dir("XDG_STATE_HOME", ".local/state")?
        .join("tokrs")
        .join("sync"))
}

/// 解密快取目錄
pub fn cache_dir() -> Result<PathBuf, AppError> {
    Ok(xdg_dir("XDG_CACHE_HOME", ".cache")?
        .join("tokrs")
        .join("sync"))
}

/// XDG 目錄解析: 環境變數非空時優先, 否則 `~/<fallback>`
fn xdg_dir(var: &str, fallback: &str) -> Result<PathBuf, AppError> {
    let root = match std::env::var_os(var) {
        Some(value) if !value.is_empty() => PathBuf::from(value),
        _ => load::home_dir()?.join(fallback),
    };
    Ok(root)
}

/// 正規化並驗證 WebDAV 位址
///
/// 規則: 必須是 http(s), 補上結尾 `/`; 非 TLS 僅允許 localhost 或明示
/// `--insecure`, 避免憑證與密文在明文連線上傳輸。
pub fn normalize_url(raw: &str, insecure: bool) -> Result<String, AppError> {
    let mut url = raw.trim().to_string();
    if url.is_empty() {
        return Err(webdav_err(
            "validate sync.url",
            "sync.json",
            "WebDAV URL is empty",
        ));
    }
    let lower = url.to_ascii_lowercase();
    if !lower.starts_with("https://") && !lower.starts_with("http://") {
        return Err(webdav_err(
            "validate sync.url",
            &url,
            "URL must start with https:// or http://",
        ));
    }
    if !url.ends_with('/') {
        url.push('/');
    }
    if lower.starts_with("http://") && !insecure && !is_local_host(&lower) {
        return Err(webdav_err(
            "validate sync.url",
            &url,
            "plain HTTP would expose credentials; use HTTPS or pass --insecure",
        ));
    }
    Ok(url)
}

/// 是否指向本機(僅此情況允許非 TLS)
fn is_local_host(lower: &str) -> bool {
    let Some(rest) = lower.strip_prefix("http://") else {
        return false;
    };
    let host_port = rest.split('/').next().unwrap_or("");
    // userinfo(`user:pass@host`)之後的主機才是實際連線目標; 含 `@` 一律不視為本機
    if host_port.contains('@') {
        return false;
    }
    let host = if host_port.starts_with('[') {
        // IPv6 字面量: [::1] 或 [::1]:8080
        host_port
            .split(']')
            .next()
            .map(|head| format!("{head}]"))
            .unwrap_or_default()
    } else {
        host_port.split(':').next().unwrap_or(host_port).to_string()
    };
    matches!(host.as_str(), "localhost" | "127.0.0.1" | "[::1]")
}

/// 秘密來源(決定首次建立 vault 時能否互動確認)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretSource {
    /// 環境變數
    Env,
    /// TTY 互動輸入
    Tty,
}

/// 讀取 WebDAV 應用密碼
pub fn webdav_password() -> Result<Zeroizing<String>, AppError> {
    secret(WEBDAV_PASSWORD_ENV, "WebDAV app password: ")
}

/// 讀取同步加密口令與其來源
pub fn passphrase_with_source() -> Result<(Zeroizing<String>, SecretSource), AppError> {
    secret_with_source(SYNC_PASSPHRASE_ENV, "Sync passphrase: ")
}

/// 首次建立 vault 時要求再次輸入口令(僅 TTY 來源使用)
pub fn confirm_passphrase() -> Result<Zeroizing<String>, AppError> {
    let value = read_secret("Sync passphrase (again): ")?;
    if value.is_empty() {
        return Err(webdav_err(
            "read secret",
            format!("${SYNC_PASSPHRASE_ENV}"),
            "empty secret",
        ));
    }
    Ok(Zeroizing::new(value))
}

/// 環境變數優先; 否則在 TTY 上提示輸入
fn secret(var: &str, prompt: &str) -> Result<Zeroizing<String>, AppError> {
    Ok(secret_with_source(var, prompt)?.0)
}

/// 同 [`secret`], 但一併回報來源
fn secret_with_source(
    var: &str,
    prompt: &str,
) -> Result<(Zeroizing<String>, SecretSource), AppError> {
    if let Some(value) = std::env::var_os(var) {
        let value = value.to_string_lossy().to_string();
        if !value.is_empty() {
            return Ok((Zeroizing::new(value), SecretSource::Env));
        }
    }
    if !std::io::stdin().is_terminal() {
        return Err(webdav_err(
            "read secret",
            format!("${var}"),
            "not set and stdin is not a terminal",
        ));
    }
    let value = read_secret(prompt)?;
    if value.is_empty() {
        return Err(webdav_err("read secret", format!("${var}"), "empty secret"));
    }
    Ok((Zeroizing::new(value), SecretSource::Tty))
}

/// 從 TTY 讀取一行; 盡可能關閉回顯, 無法關閉時明確警告
fn read_secret(prompt: &str) -> Result<String, AppError> {
    use std::io::{BufRead, Write};
    print!("{prompt}");
    std::io::stdout()
        .flush()
        .map_err(|err| io_err("write prompt", Path::new("<stdout>"), err))?;
    let mut line = String::new();
    // 作用域結束即恢復回顯(錯誤路徑同樣由 guard 的 Drop 還原), 再補換行
    let echo_disabled = {
        let guard = EchoGuard::disable();
        let disabled = guard.is_some();
        std::io::stdin()
            .lock()
            .read_line(&mut line)
            .map_err(|err| io_err("read secret", Path::new("<stdin>"), err))?;
        disabled
    };
    println!();
    if !echo_disabled {
        eprintln!("warning: cannot disable terminal echo on this platform; input will be visible");
    }
    Ok(line.trim_end_matches(['\r', '\n']).to_string())
}

/// 關閉終端回顯的守衛; 離開作用域(含錯誤路徑)時一定恢復
#[cfg(unix)]
struct EchoGuard {
    original: libc::termios,
}

#[cfg(unix)]
impl EchoGuard {
    fn disable() -> Option<Self> {
        let fd = libc::STDIN_FILENO;
        unsafe {
            let mut term: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(fd, &mut term) != 0 {
                return None;
            }
            let original = term;
            term.c_lflag &= !libc::ECHO;
            if libc::tcsetattr(fd, libc::TCSANOW, &term) != 0 {
                return None;
            }
            Some(Self { original })
        }
    }
}

#[cfg(unix)]
impl Drop for EchoGuard {
    fn drop(&mut self) {
        unsafe {
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &self.original);
        }
    }
}

#[cfg(windows)]
use windows_sys::Win32::Foundation::HANDLE;
#[cfg(windows)]
use windows_sys::Win32::System::Console::{
    CONSOLE_MODE, ENABLE_ECHO_INPUT, GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE, SetConsoleMode,
};

/// 關閉終端回顯的守衛; 離開作用域(含錯誤路徑)時一定恢復
#[cfg(windows)]
struct EchoGuard {
    handle: HANDLE,
    original: CONSOLE_MODE,
}

#[cfg(windows)]
impl EchoGuard {
    fn disable() -> Option<Self> {
        unsafe {
            let handle = GetStdHandle(STD_INPUT_HANDLE);
            let mut mode: CONSOLE_MODE = 0;
            // 非 console(轉向/管線)時失敗 → 退回警告路徑
            if GetConsoleMode(handle, &mut mode) == 0 {
                return None;
            }
            // ENABLE_ECHO_INPUT 只在行模式下有效; 我們用 read_line, 只清回顯、保留行輸入
            if SetConsoleMode(handle, mode & !ENABLE_ECHO_INPUT) == 0 {
                return None;
            }
            Some(Self {
                handle,
                original: mode,
            })
        }
    }
}

#[cfg(windows)]
impl Drop for EchoGuard {
    fn drop(&mut self) {
        unsafe {
            SetConsoleMode(self.handle, self.original);
        }
    }
}

/// 其他平台沒有關閉回顯的方法; 一律回報失敗, 由呼叫端警告
#[cfg(not(any(unix, windows)))]
struct EchoGuard;

#[cfg(not(any(unix, windows)))]
impl EchoGuard {
    fn disable() -> Option<Self> {
        None
    }
}

/// 預設裝置顯示名
pub fn default_device_name() -> String {
    for var in ["HOSTNAME", "COMPUTERNAME"] {
        if let Ok(name) = std::env::var(var)
            && !name.trim().is_empty()
        {
            return name.trim().to_string();
        }
    }
    "tokrs".to_string()
}

/// `tokrs sync init` 的輸入; 缺省欄位在 TTY 上互動提示
#[derive(Debug, Clone, Default)]
pub struct InitOptions {
    pub url: Option<String>,
    pub account: Option<String>,
    pub device_name: Option<String>,
    /// 允許非 localhost 的明文 HTTP URL
    pub insecure: bool,
    /// 不詢問即覆寫既有設定
    pub force: bool,
}

/// 建立 `sync.json`; 回傳 `None` 代表使用者放棄覆寫
pub fn init(options: InitOptions) -> Result<Option<PathBuf>, AppError> {
    let path = config_path()?;
    init_at(&path, options, std::io::stdin().is_terminal())
}

/// 可注入路徑與互動性的初始化本體
fn init_at(
    path: &Path,
    options: InitOptions,
    interactive: bool,
) -> Result<Option<PathBuf>, AppError> {
    if path.exists() {
        let overwrite = if options.force {
            true
        } else if interactive {
            confirm(&format!("{} exists; overwrite? [y/N] ", path.display()))?
        } else {
            return Err(webdav_err(
                "create sync config",
                path.display().to_string(),
                "file already exists; pass --force to overwrite",
            ));
        };
        if !overwrite {
            return Ok(None);
        }
    }

    let url = match options.url {
        Some(url) => url,
        None if interactive => prompt_required("WebDAV URL: ")?,
        None => return Err(missing_flag("--url")),
    };
    let url = normalize_url(&url, options.insecure)?;

    let account = match options.account {
        Some(account) => non_empty(account, "--account")?,
        None if interactive => prompt_required("WebDAV account: ")?,
        None => return Err(missing_flag("--account")),
    };

    let device_name = match options.device_name {
        Some(name) => non_empty(name, "--device-name")?,
        None if interactive => {
            let default = default_device_name();
            let input = prompt(&format!("Device name [{default}]: "))?;
            if input.trim().is_empty() {
                default
            } else {
                input.trim().to_string()
            }
        }
        None => default_device_name(),
    };

    let config = SyncConfig {
        version: 1,
        url,
        account,
        device_name: Some(device_name),
    };
    config.save_to(path)?;
    Ok(Some(path.to_path_buf()))
}

fn missing_flag(flag: &str) -> AppError {
    webdav_err(
        "create sync config",
        "arguments",
        format!("{flag} is required when stdin is not a terminal"),
    )
}

fn non_empty(value: String, flag: &str) -> Result<String, AppError> {
    let value = value.trim().to_string();
    if value.is_empty() {
        return Err(webdav_err(
            "create sync config",
            flag,
            "value must not be empty",
        ));
    }
    Ok(value)
}

/// 印出提示並讀取一行(不含換行)
fn prompt(label: &str) -> Result<String, AppError> {
    use std::io::{BufRead, Write};
    print!("{label}");
    std::io::stdout()
        .flush()
        .map_err(|err| io_err("write prompt", Path::new("<stdout>"), err))?;
    let mut line = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut line)
        .map_err(|err| io_err("read input", Path::new("<stdin>"), err))?;
    Ok(line.trim_end_matches(['\r', '\n']).to_string())
}

/// 重複提示直到輸入非空
fn prompt_required(label: &str) -> Result<String, AppError> {
    loop {
        let value = prompt(label)?;
        if !value.trim().is_empty() {
            return Ok(value.trim().to_string());
        }
        eprintln!("value must not be empty");
    }
}

/// 是非確認; 非 y/yes 一律視為否
fn confirm(label: &str) -> Result<bool, AppError> {
    let answer = prompt(label)?;
    Ok(matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

#[cfg(test)]
#[path = "tests/config_test.rs"]
mod tests;
