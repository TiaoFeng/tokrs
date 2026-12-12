use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use super::*;

/// 依序回放預設回應並紀錄請求的假傳輸層
struct FakeServer {
    responses: Mutex<VecDeque<HttpResponse>>,
    requests: Mutex<Vec<HttpRequest>>,
}

impl FakeServer {
    fn new(responses: Vec<HttpResponse>) -> Arc<Self> {
        Arc::new(Self {
            responses: Mutex::new(responses.into()),
            requests: Mutex::new(Vec::new()),
        })
    }

    fn requests(&self) -> Vec<HttpRequest> {
        self.requests.lock().unwrap().clone()
    }
}

impl Transport for FakeServer {
    fn send(&self, request: HttpRequest) -> Result<HttpResponse, AppError> {
        self.requests.lock().unwrap().push(request);
        Ok(self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(HttpResponse {
                status: 500,
                headers: Vec::new(),
                body: Vec::new(),
            }))
    }
}

fn response(status: u16) -> HttpResponse {
    HttpResponse {
        status,
        headers: Vec::new(),
        body: Vec::new(),
    }
}

fn dav(server: Arc<FakeServer>) -> WebDav {
    WebDav::with_transport(server, "https://dav.example.com/dav/", "user", "secret")
}

const MULTISTATUS: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<d:multistatus xmlns:d="DAV:">
  <d:response>
    <d:href>/dav/tokrs/</d:href>
    <d:propstat>
      <d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop>
    </d:propstat>
  </d:response>
  <d:response>
    <d:href>/dav/tokrs/abc123/</d:href>
    <d:propstat>
      <d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop>
    </d:propstat>
  </d:response>
  <d:response>
    <d:href>/dav/tokrs/abc123/usage-2026-12-12.enc</d:href>
    <d:propstat>
      <d:prop>
        <d:resourcetype/>
        <d:getetag>"etag-1"</d:getetag>
        <d:getlastmodified>Sat, 12 Dec 2026 00:00:00 GMT</d:getlastmodified>
      </d:prop>
    </d:propstat>
  </d:response>
</d:multistatus>"#;

#[test]
fn parses_multistatus_and_skips_self_and_nested() {
    let entries = parse_multistatus(MULTISTATUS.as_bytes(), "tokrs/").unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "abc123");
    assert!(entries[0].is_dir);
}

#[test]
fn parses_file_entries_with_etag() {
    let entries = parse_multistatus(MULTISTATUS.as_bytes(), "tokrs/abc123/").unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "usage-2026-12-12.enc");
    assert!(!entries[0].is_dir);
    // ETag 保留原始表示(含引號), If-Match 才能直接使用
    assert_eq!(entries[0].meta.etag.as_deref(), Some("\"etag-1\""));
    assert_eq!(
        entries[0].meta.last_modified.as_deref(),
        Some("Sat, 12 Dec 2026 00:00:00 GMT")
    );
}

#[test]
fn xml_entity_references_are_resolved_without_adding_quotes() {
    // 預定義實體、十進位與十六進位字元參考都要還原; 原本沒有引號的仍是
    // 沒有引號(不自行補), If-Match 才能原樣回送伺服器給的驗證標籤。
    for (raw, expected) in [
        ("&quot;abc&quot;", "\"abc\""),
        ("&#34;abc&#34;", "\"abc\""),
        ("&#x22;abc&#x22;", "\"abc\""),
        ("abc", "abc"),
    ] {
        let xml = format!(
            r#"<d:multistatus xmlns:d="DAV:">
              <d:response>
                <d:href>/dav/tokrs/abc123/usage-2026-12-12.enc</d:href>
                <d:propstat><d:prop><d:getetag>{raw}</d:getetag></d:prop></d:propstat>
              </d:response>
            </d:multistatus>"#
        );
        let entries = parse_multistatus(xml.as_bytes(), "tokrs/abc123/").unwrap();
        assert_eq!(
            entries[0].meta.etag.as_deref(),
            Some(expected),
            "raw entity: {raw}"
        );
    }
}

#[test]
fn query_path_is_matched_from_the_tail() {
    // base URL 本身含 "tokrs" 時 href 會出現兩次; 必須取最末一次,
    // 否則裝置目錄會被誤判為巢狀路徑而整個消失。
    let xml = r#"<d:multistatus xmlns:d="DAV:">
      <d:response>
        <d:href>/tokrs/dav/tokrs/abc123/</d:href>
        <d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop></d:propstat>
      </d:response>
    </d:multistatus>"#;
    let entries = parse_multistatus(xml.as_bytes(), "tokrs/").unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "abc123");
}

#[test]
fn relative_name_handles_repeated_path_segments() {
    // base URL 結尾與查詢集合同名: 自我條目不可變成幻影子項
    assert_eq!(relative_name("https://host/tokrs/tokrs/", "tokrs/"), None);
    assert_eq!(
        relative_name("https://host/tokrs/tokrs/DEV/", "tokrs/").as_deref(),
        Some("DEV")
    );
    // 一般 base
    assert_eq!(relative_name("https://host/dav/tokrs/", "tokrs/"), None);
    assert_eq!(
        relative_name("https://host/dav/tokrs/DEV/", "tokrs/").as_deref(),
        Some("DEV")
    );
    // 非直接子項
    assert_eq!(
        relative_name("https://host/dav/tokrs/DEV/a/b", "tokrs/DEV/"),
        None
    );
    // 相對 href
    assert_eq!(
        relative_name("usage-2026-12-12.enc", "tokrs/DEV/").as_deref(),
        Some("usage-2026-12-12.enc")
    );
}

#[test]
fn percent_encoded_hrefs_are_decoded() {
    let xml = r#"<d:multistatus xmlns:d="DAV:"><d:response>
      <d:href>/dav/tokrs/a%20b/</d:href>
      <d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop></d:propstat>
    </d:response></d:multistatus>"#;
    let entries = parse_multistatus(xml.as_bytes(), "tokrs/").unwrap();
    assert_eq!(entries[0].name, "a b");
}

#[test]
fn ureq_agent_allows_webdav_methods() {
    // ureq 預設只允許標準 HTTP 方法; MKCOL/PROPFIND 沒開就永遠送不出去
    let transport = UreqTransport::new();
    assert!(transport.agent.config().allow_non_standard_methods());
}

#[test]
fn propfind_sends_depth_and_auth() {
    let server = FakeServer::new(vec![HttpResponse {
        status: 207,
        headers: Vec::new(),
        body: MULTISTATUS.as_bytes().to_vec(),
    }]);
    dav(Arc::clone(&server)).propfind("tokrs/").unwrap();
    let requests = server.requests();
    assert_eq!(requests[0].method, "PROPFIND");
    assert_eq!(requests[0].url, "https://dav.example.com/dav/tokrs/");
    assert!(
        requests[0]
            .headers
            .iter()
            .any(|(name, value)| name == "Depth" && value == "1")
    );
    let auth = requests[0]
        .headers
        .iter()
        .find(|(name, _)| name == "Authorization")
        .map(|(_, value)| value.clone())
        .unwrap();
    assert!(auth.starts_with("Basic "));
    // 原始密碼不可出現在標頭
    assert!(!auth.contains("secret"));
}

#[test]
fn get_maps_404_to_none_and_200_to_body() {
    let server = FakeServer::new(vec![response(404), {
        HttpResponse {
            status: 200,
            headers: vec![("ETag".to_string(), "\"abc\"".to_string())],
            body: b"payload".to_vec(),
        }
    }]);
    let dav = dav(Arc::clone(&server));
    assert!(dav.get("tokrs/x").unwrap().is_none());
    let (body, meta) = dav.get("tokrs/x").unwrap().unwrap();
    assert_eq!(body, b"payload");
    assert_eq!(meta.etag.as_deref(), Some("\"abc\""));
}

#[test]
fn put_maps_412_to_none() {
    let server = FakeServer::new(vec![response(412)]);
    let dav = dav(Arc::clone(&server));
    let result = dav
        .put("tokrs/x", b"data", Precondition::Match("etag".to_string()))
        .unwrap();
    assert!(result.is_none());
    let request = &server.requests()[0];
    assert!(
        request
            .headers
            .iter()
            .any(|(name, value)| name == "If-Match" && value == "etag")
    );
}

#[test]
fn put_first_create_uses_if_none_match() {
    let server = FakeServer::new(vec![response(201)]);
    let dav = dav(Arc::clone(&server));
    dav.put("tokrs/x", b"data", Precondition::MustNotExist)
        .unwrap();
    assert!(
        server.requests()[0]
            .headers
            .iter()
            .any(|(name, value)| name == "If-None-Match" && value == "*")
    );
}

#[test]
fn mkcol_treats_405_as_success() {
    let server = FakeServer::new(vec![response(405)]);
    assert!(dav(Arc::clone(&server)).mkcol("tokrs/").is_ok());
}

#[test]
fn auth_failure_is_reported() {
    let server = FakeServer::new(vec![response(401)]);
    assert!(dav(Arc::clone(&server)).propfind("tokrs/").is_err());
}

#[test]
fn etag_comparison_ignores_quotes_and_weakness() {
    assert!(etag_eq(Some("\"abc\""), Some("abc")));
    assert!(etag_eq(Some("W/\"abc\""), Some("\"abc\"")));
    assert!(!etag_eq(Some("\"abc\""), Some("\"def\"")));
    assert!(!etag_eq(Some("abc"), None));
    assert!(etag_eq(None, None));
}

#[test]
fn strong_etag_is_verbatim_and_rejects_weak_tags() {
    // 不透明標籤: 伺服器給什麼就回什麼, 不自行補引號
    assert_eq!(strong_etag("\"abc\"").as_deref(), Some("\"abc\""));
    assert_eq!(strong_etag("abc").as_deref(), Some("abc"));
    assert_eq!(strong_etag("W/\"abc\""), None);
    assert_eq!(strong_etag("  "), None);
}

#[test]
fn if_match_header_uses_the_raw_validator() {
    // 模擬回傳不帶引號 ETag 的伺服器(如堅果雲)
    let server = FakeServer::new(vec![response(204)]);
    dav(Arc::clone(&server))
        .put(
            "tokrs/x",
            b"data",
            Precondition::Match("XDUI9qe1_pPxI81XK4LeYQ".to_string()),
        )
        .unwrap();
    assert!(
        server.requests()[0]
            .headers
            .iter()
            .any(|(name, value)| { name == "If-Match" && value == "XDUI9qe1_pPxI81XK4LeYQ" })
    );
}

#[test]
fn put_sends_if_unmodified_since_fallback() {
    let server = FakeServer::new(vec![response(204)]);
    dav(Arc::clone(&server))
        .put(
            "tokrs/x",
            b"data",
            Precondition::UnmodifiedSince("Sat, 12 Dec 2026 00:00:00 GMT".to_string()),
        )
        .unwrap();
    assert!(server.requests()[0].headers.iter().any(|(name, value)| {
        name == "If-Unmodified-Since" && value == "Sat, 12 Dec 2026 00:00:00 GMT"
    }));
}
