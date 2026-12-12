//! 最小 WebDAV 客戶端
//!
//! 只實作同步需要的動詞: `PROPFIND`(Depth: 1)、`GET`、`PUT`、`MKCOL`。
//! 認證採 HTTP Basic, `Authorization` 只在請求期間存在於記憶體。
//!
//! 傳輸層以 [`Transport`] 抽象, 正式版本走 `ureq` + rustls, 測試用
//! 記憶體中的假伺服器, 因此單元測試不需要網路, 也不會碰到真實憑證。

use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use zeroize::Zeroizing;

use crate::error::{AppError, webdav_err};

/// 單一 XML 回應的上限
const MAX_XML: usize = 8 * 1024 * 1024;
/// 單一檔案回應的上限(與加密層一致)
const MAX_FILE: usize = super::crypto::MAX_BLOB;

/// 與傳輸層無關的 HTTP 請求
#[derive(Debug, Clone)]
pub struct HttpRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// 回應本文上限
    pub limit: usize,
}

/// 與傳輸層無關的 HTTP 回應
#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    /// 大小寫不敏感的標頭查詢
    pub fn header(&self, name: &str) -> Option<String> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.clone())
    }
}

/// HTTP 傳輸層
pub trait Transport: Send + Sync {
    fn send(&self, request: HttpRequest) -> Result<HttpResponse, AppError>;
}

/// 基於 `ureq` 的正式傳輸層
pub struct UreqTransport {
    agent: ureq::Agent,
}

impl UreqTransport {
    pub fn new() -> Self {
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            // WebDAV 使用 MKCOL / PROPFIND 等擴充方法; ureq 預設只允許標準方法
            .allow_non_standard_methods(true)
            .timeout_global(Some(Duration::from_secs(60)))
            .build();
        Self {
            agent: config.into(),
        }
    }
}

impl Default for UreqTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl Transport for UreqTransport {
    fn send(&self, request: HttpRequest) -> Result<HttpResponse, AppError> {
        let mut builder = ureq::http::Request::builder()
            .method(request.method.as_str())
            .uri(&request.url);
        for (name, value) in &request.headers {
            builder = builder.header(name.as_str(), value.as_str());
        }
        let http_request = builder
            .body(request.body)
            .map_err(|err| webdav_err("build request", &request.url, err.to_string()))?;
        let mut response = self
            .agent
            .run(http_request)
            .map_err(|err| webdav_err("send request", &request.url, err.to_string()))?;
        let status = response.status().as_u16();
        let headers = response
            .headers()
            .iter()
            .map(|(name, value)| {
                (
                    name.as_str().to_string(),
                    String::from_utf8_lossy(value.as_bytes()).to_string(),
                )
            })
            .collect();
        let body = response
            .body_mut()
            .with_config()
            .limit(request.limit as u64)
            .read_to_vec()
            .map_err(|err| webdav_err("read response", &request.url, err.to_string()))?;
        Ok(HttpResponse {
            status,
            headers,
            body,
        })
    }
}

/// 遠端檔案的中介資料
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteMeta {
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}

/// `PROPFIND` 回傳的單一項目
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DavEntry {
    /// 相對於查詢路徑的名稱
    pub name: String,
    pub is_dir: bool,
    pub meta: RemoteMeta,
}

/// `PUT` 的前置條件
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Precondition {
    /// 無條件覆寫
    Any,
    /// 要求遠端不存在(首次建立)
    MustNotExist,
    /// 要求遠端版本等於指定 ETag(必須是強驗證標籤, 含引號)
    Match(String),
    /// 要求遠端自指定時間後未被修改(沒有 ETag 時的退路)
    UnmodifiedSince(String),
}

/// 一個 WebDAV 端點
pub struct WebDav {
    transport: Arc<dyn Transport>,
    base: String,
    auth: Zeroizing<String>,
}

impl WebDav {
    /// 建立端點; `base` 會正規化為以 `/` 結尾
    pub fn new(base: &str, account: &str, password: &str) -> Self {
        Self::with_transport(Arc::new(UreqTransport::new()), base, account, password)
    }

    /// 以自訂傳輸層建立(測試用)
    pub fn with_transport(
        transport: Arc<dyn Transport>,
        base: &str,
        account: &str,
        password: &str,
    ) -> Self {
        let raw = format!("{account}:{password}");
        let auth = format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(raw)
        );
        Self {
            transport,
            base: normalize_base(base),
            auth: Zeroizing::new(auth),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base, path.trim_start_matches('/'))
    }

    /// 列出目錄內容(Depth: 1)
    pub fn propfind(&self, path: &str) -> Result<Vec<DavEntry>, AppError> {
        let body = br#"<?xml version="1.0" encoding="utf-8"?>
<d:propfind xmlns:d="DAV:">
  <d:prop>
    <d:resourcetype/>
    <d:getetag/>
    <d:getlastmodified/>
  </d:prop>
</d:propfind>"#;
        let request = HttpRequest {
            method: "PROPFIND".to_string(),
            url: self.url(path),
            headers: vec![
                ("Authorization".to_string(), self.auth.to_string()),
                ("Depth".to_string(), "1".to_string()),
                (
                    "Content-Type".to_string(),
                    "application/xml; charset=utf-8".to_string(),
                ),
            ],
            body: body.to_vec(),
            limit: MAX_XML,
        };
        let response = self.transport.send(request)?;
        match response.status {
            207 => parse_multistatus(&response.body, path),
            404 | 410 => Ok(Vec::new()),
            401 | 403 => Err(auth_error(path)),
            status => Err(webdav_err(
                "list",
                path,
                format!("unexpected HTTP status {status}"),
            )),
        }
    }

    /// 下載檔案; 不存在回 `None`
    pub fn get(&self, path: &str) -> Result<Option<(Vec<u8>, RemoteMeta)>, AppError> {
        let request = HttpRequest {
            method: "GET".to_string(),
            url: self.url(path),
            headers: vec![("Authorization".to_string(), self.auth.to_string())],
            body: Vec::new(),
            limit: MAX_FILE,
        };
        let response = self.transport.send(request)?;
        match response.status {
            200 => {
                let meta = RemoteMeta {
                    etag: response.header("etag"),
                    last_modified: response.header("last-modified"),
                };
                Ok(Some((response.body, meta)))
            }
            404 | 410 => Ok(None),
            401 | 403 => Err(auth_error(path)),
            status => Err(webdav_err(
                "download",
                path,
                format!("unexpected HTTP status {status}"),
            )),
        }
    }

    /// 上傳檔案; 前置條件失敗(412)回 `None`
    pub fn put(
        &self,
        path: &str,
        body: &[u8],
        precondition: Precondition,
    ) -> Result<Option<RemoteMeta>, AppError> {
        let mut headers = vec![("Authorization".to_string(), self.auth.to_string())];
        match precondition {
            Precondition::Any => {}
            Precondition::MustNotExist => {
                headers.push(("If-None-Match".to_string(), "*".to_string()));
            }
            Precondition::Match(etag) => {
                headers.push(("If-Match".to_string(), etag));
            }
            Precondition::UnmodifiedSince(when) => {
                headers.push(("If-Unmodified-Since".to_string(), when));
            }
        }
        let request = HttpRequest {
            method: "PUT".to_string(),
            url: self.url(path),
            headers,
            body: body.to_vec(),
            limit: 1024 * 1024,
        };
        let response = self.transport.send(request)?;
        match response.status {
            200 | 201 | 204 => Ok(Some(RemoteMeta {
                etag: response.header("etag"),
                last_modified: response.header("last-modified"),
            })),
            412 => Ok(None),
            401 | 403 => Err(auth_error(path)),
            409 => Err(webdav_err(
                "upload",
                path,
                "parent collection does not exist",
            )),
            status => Err(webdav_err(
                "upload",
                path,
                format!("unexpected HTTP status {status}"),
            )),
        }
    }

    /// 建立集合; 已存在(405)視為成功
    pub fn mkcol(&self, path: &str) -> Result<(), AppError> {
        let request = HttpRequest {
            method: "MKCOL".to_string(),
            url: self.url(path),
            headers: vec![("Authorization".to_string(), self.auth.to_string())],
            body: Vec::new(),
            limit: 64 * 1024,
        };
        let response = self.transport.send(request)?;
        match response.status {
            200 | 201 | 204 | 405 => Ok(()),
            401 | 403 => Err(auth_error(path)),
            409 => Err(webdav_err(
                "create collection",
                path,
                "parent collection does not exist",
            )),
            status => Err(webdav_err(
                "create collection",
                path,
                format!("unexpected HTTP status {status}"),
            )),
        }
    }
}

fn normalize_base(base: &str) -> String {
    let base = base.trim().to_string();
    if base.ends_with('/') {
        base
    } else {
        format!("{base}/")
    }
}

fn auth_error(path: &str) -> AppError {
    webdav_err(
        "authenticate",
        path,
        "WebDAV rejected the credentials (check sync.json account and TOKRS_WEBDAV_PASSWORD)",
    )
}

/// 解析 `207 Multi-Status`
///
/// 只取 `response` 內的 `href`、`getetag`、`getlastmodified` 與
/// `resourcetype/collection`; 對照查詢路徑取相對名稱。
fn parse_multistatus(xml: &[u8], path: &str) -> Result<Vec<DavEntry>, AppError> {
    use quick_xml::events::Event;

    let text = std::str::from_utf8(xml)
        .map_err(|err| webdav_err("parse", path, format!("response is not UTF-8: {err}")))?;
    let mut reader = quick_xml::Reader::from_str(text);
    reader.config_mut().trim_text(true);

    #[derive(Default)]
    struct Entry {
        href: String,
        etag: Option<String>,
        last_modified: Option<String>,
        is_dir: bool,
    }
    #[derive(Clone, Copy)]
    enum Field {
        Href,
        Etag,
        LastModified,
    }

    impl Entry {
        /// 把文字片段追加到目前解析中的欄位
        fn append(&mut self, field: Option<Field>, content: &str) {
            match field {
                Some(Field::Href) => self.href.push_str(content),
                Some(Field::Etag) => self.etag.get_or_insert_with(String::new).push_str(content),
                Some(Field::LastModified) => self
                    .last_modified
                    .get_or_insert_with(String::new)
                    .push_str(content),
                None => {}
            }
        }
    }

    let mut entries = Vec::new();
    let mut current = Entry::default();
    let mut field: Option<Field> = None;
    let mut in_response = false;
    loop {
        match reader.read_event() {
            Ok(Event::Start(event)) => {
                let name = local_name(&event);
                match name.as_str() {
                    "response" => {
                        in_response = true;
                        current = Entry::default();
                    }
                    "href" => field = Some(Field::Href),
                    "getetag" => field = Some(Field::Etag),
                    "getlastmodified" => field = Some(Field::LastModified),
                    "collection" if in_response => current.is_dir = true,
                    _ => {}
                }
            }
            Ok(Event::Empty(event)) => {
                if local_name(&event) == "collection" && in_response {
                    current.is_dir = true;
                }
            }
            Ok(Event::Text(event)) => {
                let raw = event.xml10_content();
                let content = quick_xml::escape::unescape(&raw)
                    .map_err(|err| webdav_err("parse", path, err.to_string()))?;
                current.append(field, &content);
            }
            // `&entity;` / `&#N;` / `&#xH;` 是獨立事件: 五個預定義實體自行對應,
            // 其餘交給 quick-xml 解析字元參考。維持「不自行補引號」原則:
            // `&quot;abc&quot;` → `"abc"`, 原本就是 `abc` 的仍是 `abc`。
            Ok(Event::GeneralRef(event)) => {
                let resolved = match event.as_ref() {
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "amp" => Some('&'),
                    "apos" => Some('\''),
                    "quot" => Some('"'),
                    _ => event
                        .resolve_char_ref()
                        .map_err(|err| webdav_err("parse", path, err.to_string()))?,
                };
                if let Some(ch) = resolved {
                    let mut buf = [0u8; 4];
                    current.append(field, ch.encode_utf8(&mut buf));
                }
            }
            Ok(Event::End(event)) => {
                let name = local_name_end(&event);
                match name.as_str() {
                    "response" => {
                        in_response = false;
                        if let Some(name) = relative_name(&current.href, path) {
                            entries.push(DavEntry {
                                name,
                                is_dir: current.is_dir,
                                meta: RemoteMeta {
                                    // 保留伺服器原始值: If-Match 必須送出帶引號的
                                    // entity-tag, 正規化只發生在比較時。
                                    etag: current.etag.clone(),
                                    last_modified: current.last_modified.clone(),
                                },
                            });
                        }
                    }
                    "href" | "getetag" | "getlastmodified" => field = None,
                    _ => {}
                }
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(err) => {
                return Err(webdav_err("parse", path, format!("invalid XML: {err}")));
            }
        }
    }
    Ok(entries)
}

fn local_name(event: &quick_xml::events::BytesStart<'_>) -> String {
    event.local_name().as_ref().to_string()
}

fn local_name_end(event: &quick_xml::events::BytesEnd<'_>) -> String {
    event.local_name().as_ref().to_string()
}

/// 比較用的 ETag 正規化: 去掉弱驗證前綴與引號
fn normalized_etag(raw: &str) -> String {
    let raw = raw.trim();
    let raw = raw.strip_prefix("W/").unwrap_or(raw);
    raw.trim_matches('"').to_string()
}

/// 兩個 ETag 是否代表同一版本(忽略引號與弱驗證前綴)
///
/// 伺服器在 `PROPFIND` 與 `PUT` 回應中對同一個 ETag 的表示可能不同
/// (帶/不帶引號、`W/` 前綴), 因此比較一律經過正規化。
pub fn etag_eq(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => normalized_etag(a) == normalized_etag(b),
        (None, None) => true,
        _ => false,
    }
}

/// 可用於 `If-Match` 的強 ETag: 原樣回傳, 弱標籤回 `None`
///
/// ETag 是不透明的驗證標籤: 伺服器給什麼就送回什麼, 不可自行補引號或改寫。
/// 有些伺服器(如堅果雲)回傳不帶引號的非標準值, 改寫後反而對不上。
/// 弱驗證標籤(`W/...`)依 RFC 7232 不能用於 `If-Match`, 由呼叫端改走
/// `If-Unmodified-Since`。
pub fn strong_etag(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.starts_with("W/") {
        return None;
    }
    Some(raw.to_string())
}

/// 由 href 取出相對於查詢路徑的單層名稱
///
/// Depth: 1 只回直接子項; 巢狀路徑(或無法對上查詢路徑的完整 URL)一律忽略。
///
/// 以「/查詢路徑」從尾端定位: base URL 本身可能含有與查詢集合相同的目錄名
/// (例如根位址是 `.../tokrs/`, 查詢 `tokrs/` 時 href 會出現兩次), 只有最末
/// 一次出現才是本次查詢的位置。餘項為空即代表查詢集合本身。
fn relative_name(href: &str, path: &str) -> Option<String> {
    let decoded = percent_decode(href);
    let trimmed = decoded.trim_end_matches('/');
    let path = path.trim_matches('/');
    if path.is_empty() {
        return None;
    }
    let marker = format!("/{path}");
    let rest = match trimmed.rfind(&marker) {
        Some(pos) => {
            let rest = &trimmed[pos + marker.len()..];
            // 邊界: 之後必須是結尾或 '/', 避免把 tokrs-old 誤認成 tokrs 的子項
            if !rest.is_empty() && !rest.starts_with('/') {
                return None;
            }
            rest
        }
        // 相對 href(不含查詢路徑): 把整個值當成相對名稱
        None => trimmed,
    };
    let rest = rest.trim_matches('/');
    if rest.is_empty() || rest.contains('/') {
        None
    } else {
        Some(rest.to_string())
    }
}

/// 百分號解碼(不處理 '+'，路徑中 '+')
fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) =
                (hex_value(bytes[index + 1]), hex_value(bytes[index + 2]))
        {
            out.push(high * 16 + low);
            index += 3;
            continue;
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
#[path = "tests/webdav_test.rs"]
mod tests;
