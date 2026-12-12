//! 同步檔案的加密信封
//!
//! 每個遠端檔案都是獨立的信封: 口令經 Argon2id 派生金鑰, 再以
//! ChaCha20-Poly1305 加密。伺服器只看到密文與檔名。
//!
//! 信封格式(小端序):
//!
//! | 欄位 | 長度 | 說明 |
//! | --- | --- | --- |
//! | magic | 8 | `TOKRS1\n` |
//! | version | 1 | 目前為 1 |
//! | m_cost | 4 | Argon2id 記憶體成本(KiB) |
//! | t_cost | 4 | 迭代次數 |
//! | p_cost | 4 | 平行度 |
//! | salt | 16 | 隨機鹽值 |
//! | nonce | 12 | AEAD nonce |
//! | ciphertext | 其餘 | ChaCha20-Poly1305 密文(含 16 位元組 tag) |
//!
//! AAD 由 `aad()` 依檔案種類、裝置與日期組出, 因此檔案被改名或掉包後
//! 解密必然失敗。金鑰只在記憶體中存在並於離開作用域時零化。

use std::collections::HashMap;

use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use chrono::NaiveDate;
use zeroize::Zeroizing;

use crate::error::{AppError, crypto_err};

/// 信封標識
const MAGIC: &[u8; 7] = b"TOKRS1\n";
/// 信封格式版本
const VERSION: u8 = 1;
/// 鹽值長度
pub const SALT_LEN: usize = 16;
/// 鹽值型別
pub type Salt = [u8; SALT_LEN];
/// AEAD nonce 長度
const NONCE_LEN: usize = 12;
/// 派生金鑰長度
const KEY_LEN: usize = 32;
/// AEAD tag 長度
const TAG_LEN: usize = 16;
/// 檔頭長度(不含密文)
const HEADER_LEN: usize = MAGIC.len() + 1 + 4 + 4 + 4 + SALT_LEN + NONCE_LEN;

/// 新檔案使用的 Argon2id 參數
const M_COST: u32 = 64 * 1024;
const T_COST: u32 = 3;
const P_COST: u32 = 1;

/// 讀取來歷不明檔案時允許的 KDF 參數上限, 避免惡意檔頭耗盡資源
const MAX_M_COST: u32 = 256 * 1024;
const MAX_T_COST: u32 = 16;
const MAX_P_COST: u32 = 8;

/// 單一加密檔案的大小上限
pub const MAX_BLOB: usize = 64 * 1024 * 1024;

/// 檔案種類(進入 AAD, 防止跨種類掉包)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    /// 裝置中介資料
    Device,
    /// 每日用量紀錄
    Usage,
}

impl FileKind {
    fn as_str(self) -> &'static str {
        match self {
            FileKind::Device => "device",
            FileKind::Usage => "usage",
        }
    }
}

/// 組出檔案 AAD: 種類、裝置與(可選的)日期
pub fn aad(kind: FileKind, device: &str, day: Option<NaiveDate>) -> Vec<u8> {
    match day {
        Some(day) => format!("tokrs-sync-v1:{}:{device}:{day}", kind.as_str()).into_bytes(),
        None => format!("tokrs-sync-v1:{}:{device}", kind.as_str()).into_bytes(),
    }
}

/// KDF 參數組合(金鑰快取的鍵)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct KdfId {
    salt: Salt,
    m: u32,
    t: u32,
    p: u32,
}

/// 單次行程內的金鑰快取
///
/// Argon2id 刻意昂貴; 同一個 vault 的檔案共用鹽值, 因此一次同步通常
/// 只需要派生一次。不同裝置若各自產生鹽值, 則每個鹽值各派生一次。
#[derive(Default)]
pub struct KeyCache {
    keys: HashMap<KdfId, Zeroizing<[u8; KEY_LEN]>>,
}

impl KeyCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// 取得(必要時派生)金鑰; 回傳副本以免持有可變借用
    fn key(&mut self, passphrase: &str, id: KdfId) -> Result<Zeroizing<[u8; KEY_LEN]>, AppError> {
        if let Some(key) = self.keys.get(&id) {
            return Ok(key.clone());
        }
        let params = Params::new(id.m, id.t, id.p, Some(KEY_LEN))
            .map_err(|err| crypto_err("kdf", format!("invalid Argon2 parameters: {err}")))?;
        let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
        let mut key = Zeroizing::new([0u8; KEY_LEN]);
        argon
            .hash_password_into(passphrase.as_bytes(), &id.salt, key.as_mut())
            .map_err(|err| crypto_err("kdf", format!("key derivation failed: {err}")))?;
        self.keys.insert(id, key.clone());
        Ok(key)
    }
}

/// 已解析並驗證過的檔頭
struct Header {
    id: KdfId,
    nonce: [u8; NONCE_LEN],
}

/// 解析並驗證檔頭(不派生金鑰)
fn parse_header(blob: &[u8]) -> Result<Header, AppError> {
    if blob.len() < HEADER_LEN + TAG_LEN {
        return Err(crypto_err("envelope", "encrypted file is too short"));
    }
    if &blob[..MAGIC.len()] != MAGIC {
        return Err(crypto_err("envelope", "not a tokrs encrypted file"));
    }
    let version = blob[MAGIC.len()];
    if version != VERSION {
        return Err(crypto_err(
            "envelope",
            format!("unsupported envelope version {version}"),
        ));
    }
    let mut offset = MAGIC.len() + 1;
    let m = read_u32(blob, &mut offset);
    let t = read_u32(blob, &mut offset);
    let p = read_u32(blob, &mut offset);
    if m == 0 || m > MAX_M_COST || t == 0 || t > MAX_T_COST || p == 0 || p > MAX_P_COST {
        return Err(crypto_err(
            "envelope",
            format!("KDF parameters out of range (m={m}, t={t}, p={p})"),
        ));
    }
    let mut salt = [0u8; SALT_LEN];
    salt.copy_from_slice(&blob[offset..offset + SALT_LEN]);
    offset += SALT_LEN;
    let mut nonce = [0u8; NONCE_LEN];
    nonce.copy_from_slice(&blob[offset..offset + NONCE_LEN]);
    Ok(Header {
        id: KdfId { salt, m, t, p },
        nonce,
    })
}

fn read_u32(blob: &[u8], offset: &mut usize) -> u32 {
    let value = u32::from_le_bytes(blob[*offset..*offset + 4].try_into().unwrap());
    *offset += 4;
    value
}

/// 產生隨機鹽值
pub fn random_salt() -> Result<Salt, AppError> {
    let mut salt = [0u8; SALT_LEN];
    getrandom::fill(&mut salt)
        .map_err(|err| crypto_err("random", format!("failed to read randomness: {err}")))?;
    Ok(salt)
}

/// 加密並封裝成信封
pub fn seal(
    plaintext: &[u8],
    passphrase: &str,
    salt: &Salt,
    aad: &[u8],
    cache: &mut KeyCache,
) -> Result<Vec<u8>, AppError> {
    let id = KdfId {
        salt: *salt,
        m: M_COST,
        t: T_COST,
        p: P_COST,
    };
    let key = cache.key(passphrase, id)?;
    let mut nonce = [0u8; NONCE_LEN];
    getrandom::fill(&mut nonce)
        .map_err(|err| crypto_err("random", format!("failed to read randomness: {err}")))?;
    let cipher = ChaCha20Poly1305::new_from_slice(key.as_ref())
        .map_err(|err| crypto_err("encrypt", err.to_string()))?;
    let ciphertext = cipher
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|err| crypto_err("encrypt", err.to_string()))?;
    let mut out = Vec::with_capacity(HEADER_LEN + ciphertext.len());
    out.extend_from_slice(MAGIC);
    out.push(VERSION);
    out.extend_from_slice(&M_COST.to_le_bytes());
    out.extend_from_slice(&T_COST.to_le_bytes());
    out.extend_from_slice(&P_COST.to_le_bytes());
    out.extend_from_slice(salt);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ciphertext);
    if out.len() > MAX_BLOB {
        // 不要寫出自己之後讀不回來的檔案
        return Err(crypto_err(
            "envelope",
            format!("encrypted file would exceed the {MAX_BLOB} byte limit"),
        ));
    }
    Ok(out)
}

/// 驗證並解密信封
pub fn open(
    blob: &[u8],
    passphrase: &str,
    aad: &[u8],
    cache: &mut KeyCache,
) -> Result<Vec<u8>, AppError> {
    if blob.len() > MAX_BLOB {
        return Err(crypto_err(
            "envelope",
            format!(
                "encrypted file is too large ({} bytes, limit {MAX_BLOB})",
                blob.len()
            ),
        ));
    }
    let header = parse_header(blob)?;
    let key = cache.key(passphrase, header.id)?;
    let cipher = ChaCha20Poly1305::new_from_slice(key.as_ref())
        .map_err(|err| crypto_err("decrypt", err.to_string()))?;
    cipher
        .decrypt(
            Nonce::from_slice(&header.nonce),
            Payload {
                msg: &blob[HEADER_LEN..],
                aad,
            },
        )
        .map_err(|_| crypto_err("decrypt", "wrong passphrase or corrupted file"))
}

#[cfg(test)]
#[path = "tests/crypto_test.rs"]
mod tests;
