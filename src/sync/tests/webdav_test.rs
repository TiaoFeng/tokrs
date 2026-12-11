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
    assert_eq!(entries[0].meta.etag.as_deref(), Some("etag-1"));
    assert_eq!(
        entries[0].meta.last_modified.as_deref(),
        Some("Sat, 12 Dec 2026 00:00:00 GMT")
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
        .put("tokrs/x", b"data", Precondition::Match("etag"))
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
fn etag_is_normalized() {
    assert_eq!(normalize_etag(Some("W/\"weak\"")).as_deref(), Some("weak"));
    assert_eq!(
        normalize_etag(Some("\"strong\"")).as_deref(),
        Some("strong")
    );
    assert_eq!(normalize_etag(None), None);
}
