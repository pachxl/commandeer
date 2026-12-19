//! Production HTTPS network adapter for the signed update flow.
//!
//! Enabled through the crate's `http` feature. Uses `reqwest` blocking with
//! rustls (the same dependency style as `commandeer-tools`' `http` feature),
//! enforces HTTPS for the manifest, installer download and every redirect,
//! bounds response bodies before reading them into memory, and applies
//! connect/total timeouts to every request.
//!
//! Tests exercise the transport against a local `TcpListener` fixture. The
//! loopback-HTTP allowance is compiled only into `#[cfg(test)]`; production
//! construction always requires HTTPS.

use std::{io::Read, time::Duration};

use reqwest::{
    blocking::Client,
    redirect::{Action, Attempt, Policy},
};
use url::Url;

use crate::flow::UpdateSource;

/// Upper bound for `latest.json` bytes.
pub const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
/// Upper bound for a downloaded signed installer.
pub const MAX_INSTALLER_BYTES: u64 = 512 * 1024 * 1024;
/// Upper bound for the redirect chain of any request.
pub const MAX_REDIRECTS: usize = 10;
/// TCP/TLS connection timeout.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Total timeout for fetching the release manifest.
pub const MANIFEST_TIMEOUT: Duration = Duration::from_secs(15);
/// Total timeout for downloading a release installer.
pub const INSTALLER_TIMEOUT: Duration = Duration::from_secs(5 * 60);

const USER_AGENT: &str = concat!("commandeer/", env!("CARGO_PKG_VERSION"));

/// Blocking HTTPS `UpdateSource` backed by `reqwest`.
pub struct HttpUpdateSource {
    client: Client,
    allow_loopback_http: bool,
}

impl HttpUpdateSource {
    /// Build the production HTTPS-only adapter.
    pub fn new() -> Result<Self, String> {
        Self::build(false)
    }

    #[cfg(test)]
    fn for_local_test() -> Result<Self, String> {
        Self::build(true)
    }

    fn build(allow_loopback_http: bool) -> Result<Self, String> {
        let client = Client::builder()
            .user_agent(USER_AGENT)
            .connect_timeout(CONNECT_TIMEOUT)
            .redirect(Policy::custom(move |attempt| {
                redirect_action(attempt, allow_loopback_http)
            }))
            .build()
            .map_err(|error| format!("could not create update HTTP client: {error}"))?;
        Ok(Self {
            client,
            allow_loopback_http,
        })
    }

    fn validate_url(&self, url: &Url) -> Result<(), String> {
        if url.scheme() == "https" {
            return Ok(());
        }
        if self.allow_loopback_http && is_loopback_http(url) {
            return Ok(());
        }
        Err(format!("refusing non-HTTPS update URL: {url}"))
    }

    fn fetch(&self, url: &Url, limit: u64, timeout: Duration) -> Result<Vec<u8>, String> {
        self.validate_url(url)?;
        let response = self
            .client
            .get(url.clone())
            .timeout(timeout)
            .send()
            .map_err(|error| format!("request failed: {error}"))?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!("HTTP status {status}"));
        }
        if let Some(length) = response.content_length()
            && length > limit
        {
            return Err(format!(
                "response of {length} bytes exceeds the {limit}-byte limit"
            ));
        }
        let mut bytes = Vec::new();
        response
            .take(limit.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|error| format!("reading response failed: {error}"))?;
        if bytes.len() as u64 > limit {
            return Err(format!("response exceeds the {limit}-byte limit"));
        }
        Ok(bytes)
    }
}

impl UpdateSource for HttpUpdateSource {
    fn fetch_manifest(&mut self, endpoint: &str) -> Result<Vec<u8>, String> {
        let url =
            Url::parse(endpoint).map_err(|error| format!("invalid update endpoint: {error}"))?;
        self.fetch(&url, MAX_MANIFEST_BYTES, MANIFEST_TIMEOUT)
    }

    fn download(&mut self, url: &Url) -> Result<Vec<u8>, String> {
        self.fetch(url, MAX_INSTALLER_BYTES, INSTALLER_TIMEOUT)
    }
}

fn is_loopback_http(url: &Url) -> bool {
    url.scheme() == "http"
        && matches!(
            url.host_str(),
            Some("127.0.0.1" | "localhost" | "::1" | "[::1]")
        )
}

fn redirect_allowed(url: &Url, allow_loopback_http: bool) -> bool {
    url.scheme() == "https" || (allow_loopback_http && is_loopback_http(url))
}

fn redirect_action(attempt: Attempt<'_>, allow_loopback_http: bool) -> Action {
    if attempt.previous().len() >= MAX_REDIRECTS {
        return attempt.error(format!("too many redirects (limit {MAX_REDIRECTS})"));
    }
    if redirect_allowed(attempt.url(), allow_loopback_http) {
        attempt.follow()
    } else {
        let next = attempt.url().to_string();
        attempt.error(format!("refusing non-HTTPS redirect to {next}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::Write as _,
        net::{TcpListener, TcpStream},
        thread,
    };

    struct Fixture {
        url: String,
        handle: Option<thread::JoinHandle<()>>,
        listener: TcpListener,
    }

    impl Fixture {
        fn once(response: Vec<u8>) -> Self {
            Self::with_handler(move |_request| response.clone())
        }

        fn with_handler(handler: impl Fn(String) -> Vec<u8> + Send + 'static) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind fixture");
            let address = listener.local_addr().expect("fixture address");
            let url = format!("http://127.0.0.1:{}/fixture", address.port());
            let accept_listener = listener.try_clone().expect("clone fixture listener");
            let handle = thread::spawn(move || {
                if let Ok((mut stream, _)) = accept_listener.accept() {
                    let request = read_request(&mut stream);
                    let response = handler(request);
                    let _ = stream.write_all(&response);
                    let _ = stream.flush();
                }
            });
            Self {
                url,
                handle: Some(handle),
                listener,
            }
        }

        fn finish(mut self) {
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            // Wake an accept() that has not run yet so joining cannot hang.
            let address = self.listener.local_addr().ok();
            if let Some(handle) = self.handle.take() {
                if address.is_some() {
                    let _ = TcpStream::connect(self.listener.local_addr().unwrap());
                }
                let _ = handle.join();
            }
        }
    }

    fn read_request(stream: &mut TcpStream) -> String {
        let mut request = Vec::new();
        let mut buffer = [0u8; 512];
        loop {
            match stream.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => {
                    request.extend_from_slice(&buffer[..count]);
                    if request.windows(4).any(|window| window == b"\r\n\r\n") {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        String::from_utf8_lossy(&request).into_owned()
    }

    fn response(status: &str, headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
        let mut out = format!("HTTP/1.1 {status}\r\nConnection: close\r\n");
        for (name, value) in headers {
            out.push_str(name);
            out.push_str(": ");
            out.push_str(value);
            out.push_str("\r\n");
        }
        out.push_str("Content-Length: ");
        out.push_str(&body.len().to_string());
        out.push_str("\r\n\r\n");
        let mut bytes = out.into_bytes();
        bytes.extend_from_slice(body);
        bytes
    }

    #[test]
    fn production_requires_https_before_connecting() {
        let mut source = HttpUpdateSource::new().expect("client");
        let error = source
            .fetch_manifest("http://127.0.0.1:9/latest.json")
            .unwrap_err();
        assert!(error.contains("non-HTTPS"), "{error}");
        let error = source
            .download(&Url::parse("http://example.test/app.exe").unwrap())
            .unwrap_err();
        assert!(error.contains("non-HTTPS"), "{error}");
    }

    #[test]
    fn local_fixture_fetches_manifest_and_downloads_bounded_bodies() {
        let fixture = Fixture::once(response(
            "200 OK",
            &[("Content-Type", "application/json")],
            b"{\"version\":\"1.2.3\"}",
        ));
        let mut source = HttpUpdateSource::for_local_test().expect("client");
        let manifest = source.fetch_manifest(&fixture.url).unwrap();
        assert_eq!(manifest, b"{\"version\":\"1.2.3\"}");
        fixture.finish();

        let fixture = Fixture::once(response("200 OK", &[], b"signed-installer"));
        let mut source = HttpUpdateSource::for_local_test().expect("client");
        let url = Url::parse(&fixture.url).unwrap();
        assert_eq!(source.download(&url).unwrap(), b"signed-installer");
        fixture.finish();
    }

    #[test]
    fn bounded_body_limit_rejects_oversized_and_streamed_responses() {
        let fixture = Fixture::once(response("200 OK", &[], b"123456789"));
        let source = HttpUpdateSource::for_local_test().expect("client");
        let url = Url::parse(&fixture.url).unwrap();
        let error = source.fetch(&url, 8, Duration::from_secs(5)).unwrap_err();
        assert!(error.contains("limit"), "{error}");
        fixture.finish();

        let fixture = Fixture::once(response("200 OK", &[], b"12345678"));
        let source = HttpUpdateSource::for_local_test().expect("client");
        let url = Url::parse(&fixture.url).unwrap();
        assert_eq!(
            source.fetch(&url, 8, Duration::from_secs(5)).unwrap(),
            b"12345678"
        );
        fixture.finish();

        // No Content-Length: the reader still stops at limit + 1 byte.
        let fixture =
            Fixture::once(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n123456789".to_vec());
        let source = HttpUpdateSource::for_local_test().expect("client");
        let url = Url::parse(&fixture.url).unwrap();
        let error = source.fetch(&url, 8, Duration::from_secs(5)).unwrap_err();
        assert!(error.contains("limit"), "{error}");
        fixture.finish();
    }

    #[test]
    fn http_status_errors_and_timeouts_are_reported() {
        let fixture = Fixture::once(response("404 Not Found", &[], b"missing"));
        let mut source = HttpUpdateSource::for_local_test().expect("client");
        let error = source.fetch_manifest(&fixture.url).unwrap_err();
        assert!(error.contains("404"), "{error}");
        fixture.finish();

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind slow fixture");
        let address = listener.local_addr().unwrap();
        let slow = thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let _ = read_request(&mut stream);
                thread::sleep(Duration::from_millis(300));
            }
        });
        let source = HttpUpdateSource::for_local_test().expect("client");
        let url = Url::parse(&format!("http://127.0.0.1:{}/slow", address.port())).unwrap();
        let started = std::time::Instant::now();
        let error = source
            .fetch(&url, 1024, Duration::from_millis(50))
            .unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(error.contains("request failed"), "{error}");
        slow.join().unwrap();
    }

    #[test]
    fn redirects_stay_https_or_loopback_in_tests_only() {
        let https = Url::parse("https://example.test/latest.json").unwrap();
        let http = Url::parse("http://example.test/latest.json").unwrap();
        let loopback = Url::parse("http://127.0.0.1:1234/fixture").unwrap();
        assert!(redirect_allowed(&https, false));
        assert!(!redirect_allowed(&http, false));
        assert!(!redirect_allowed(&loopback, false));
        assert!(redirect_allowed(&loopback, true));
        assert!(!redirect_allowed(&http, true));
    }

    #[test]
    fn follows_local_redirect_and_rejects_non_loopback_redirect() {
        let target = Fixture::once(response("200 OK", &[], b"redirected-body"));
        let target_url = target.url.clone();
        let first = Fixture::with_handler(move |_| {
            response("302 Found", &[("Location", target_url.as_str())], b"")
        });
        let mut source = HttpUpdateSource::for_local_test().expect("client");
        assert_eq!(
            source.fetch_manifest(&first.url).unwrap(),
            b"redirected-body"
        );
        first.finish();
        target.finish();

        let bad = Fixture::once(response(
            "302 Found",
            &[("Location", "http://example.invalid/app.exe")],
            b"",
        ));
        let mut source = HttpUpdateSource::for_local_test().expect("client");
        let error = source.fetch_manifest(&bad.url).unwrap_err();
        assert!(error.contains("redirect"), "{error}");
        bad.finish();
    }
}
