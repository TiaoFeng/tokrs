//! 自定义AppError枚举
//!
//! 为AppError实现Display和Error trait
//!
use std::{error::Error, fmt, path::Path};

#[derive(Debug)]
pub enum AppError {
    Io {
        operation: &'static str,
        path: String,
        source: std::io::Error,
    },
    Corrupted {
        path: String,
        source: serde_json::Error,
    },
    Sqlite {
        path: String,
        source: rusqlite::Error,
    },
    /// WebDAV 请求或远端布局错误(消息自足, 不包含任何凭证)
    WebDav {
        operation: &'static str,
        path: String,
        message: String,
    },
    /// 同步加密/解密错误(口令错误与文件损坏在 AEAD 下无法区分)
    Crypto { path: String, message: String },
}

/// 用于使用端快速的生成 `AppError::Io` 这种错误类型
pub fn io_err(operation: &'static str, path: &Path, err: std::io::Error) -> AppError {
    AppError::Io {
        operation,
        path: path.to_string_lossy().to_string(),
        source: err,
    }
}

/// 用于使用端快速的生成 `AppError::Corrupted` 这种错误类型
pub fn json_err(path: &Path, err: serde_json::Error) -> AppError {
    AppError::Corrupted {
        path: path.to_string_lossy().to_string(),
        source: err,
    }
}

/// 用于使用端快速的生成 `AppError::Sqlite` 这种错误类型
pub fn sqlite_err(path: &Path, err: rusqlite::Error) -> AppError {
    AppError::Sqlite {
        path: path.to_string_lossy().to_string(),
        source: err,
    }
}

/// 用于使用端快速的生成 `AppError::WebDav` 这种错误类型
pub fn webdav_err(
    operation: &'static str,
    path: impl Into<String>,
    message: impl Into<String>,
) -> AppError {
    AppError::WebDav {
        operation,
        path: path.into(),
        message: message.into(),
    }
}

/// 用于使用端快速的生成 `AppError::Crypto` 这种错误类型
pub fn crypto_err(path: impl Into<String>, message: impl Into<String>) -> AppError {
    AppError::Crypto {
        path: path.into(),
        message: message.into(),
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AppError::Io {
                operation,
                path,
                source,
            } => {
                write!(f, "failed to {operation} '{path}': {source}")
            }
            AppError::Corrupted { path, source } => {
                write!(f, "file '{path}' is corrupted: {source}")
            }
            AppError::Sqlite { path, source } => {
                write!(f, "sqlite error on '{path}': {source}")
            }
            AppError::WebDav {
                operation,
                path,
                message,
            } => {
                write!(f, "failed to {operation} '{path}': {message}")
            }
            AppError::Crypto { path, message } => {
                write!(f, "sync crypto error on '{path}': {message}")
            }
        }
    }
}

/// 为 AppError 实现 Error 用于传递 source
impl Error for AppError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            AppError::Io {
                operation: _,
                path: _,
                source,
            } => Some(source),
            AppError::Corrupted { path: _, source } => Some(source),
            AppError::Sqlite { path: _, source } => Some(source),
            // 同步错误的消息已自足, 不再向外传递 source
            AppError::WebDav { .. } | AppError::Crypto { .. } => None,
        }
    }
}

#[cfg(test)]
#[path = "tests/error_test.rs"]
mod tests;
