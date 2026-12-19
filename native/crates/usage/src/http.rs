//! Injectable blocking HTTP boundary. Production uses reqwest 0.12 blocking
//! with rustls; tests point endpoints at a local `TcpListener`.

use std::{fmt, sync::OnceLock};

use reqwest::StatusCode;

use crate::secret::SecretString;

/// One GET request. Headers are secret-wrapped and redacted from `Debug`.
pub struct HttpRequest {
    url: String,
    headers: Vec<(String, SecretString)>,
}

impl HttpRequest {
    pub fn get(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            headers: Vec::new(),
        }
    }

    pub fn bearer_auth(mut self, token: &SecretString) -> Self {
        self.headers.push((
            "authorization".to_owned(),
            SecretString::new(format!("Bearer {}", token.expose())),
        ));
        self
    }

    pub fn header(mut self, name: &str, value: impl Into<String>) -> Self {
        self.headers
            .push((name.to_owned(), SecretString::new(value.into())));
        self
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn header_value(&self, name: &str) -> Option<&SecretString> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value)
    }

    pub fn headers(&self) -> impl Iterator<Item = (&str, &SecretString)> {
        self.headers
            .iter()
            .map(|(name, value)| (name.as_str(), value))
    }
}

impl fmt::Debug for HttpRequest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&str> = self.headers.iter().map(|(name, _)| name.as_str()).collect();
        formatter
            .debug_struct("HttpRequest")
            .field("url", &self.url)
            .field("headers", &names)
            .finish()
    }
}

pub struct HttpResponse {
    status: StatusCode,
    headers: Vec<(String, String)>,
    body: Result<String, String>,
}

impl HttpResponse {
    pub fn new(
        status: StatusCode,
        headers: Vec<(String, String)>,
        body: Result<String, String>,
    ) -> Self {
        Self {
            status,
            headers,
            body,
        }
    }

    pub fn status(&self) -> StatusCode {
        self.status
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    pub fn into_body(self) -> Result<String, String> {
        self.body
    }
}

pub trait HttpClient: Send + Sync {
    fn get(&self, request: &HttpRequest) -> Result<HttpResponse, String>;
}

/// Builds its client on the first request, which runs on a worker.
#[derive(Default)]
pub struct ReqwestClient {
    client: OnceLock<reqwest::blocking::Client>,
}

impl ReqwestClient {
    pub fn new() -> Self {
        Self::default()
    }
}

impl HttpClient for ReqwestClient {
    fn get(&self, request: &HttpRequest) -> Result<HttpResponse, String> {
        let mut builder = self
            .client
            .get_or_init(reqwest::blocking::Client::new)
            .get(request.url());
        for (name, value) in request.headers() {
            builder = builder.header(name, value.expose());
        }
        let response = builder.send().map_err(|error| error.to_string())?;
        let status = response.status();
        let headers = response
            .headers()
            .iter()
            .filter_map(|(name, value)| {
                value
                    .to_str()
                    .ok()
                    .map(|value| (name.as_str().to_ascii_lowercase(), value.to_owned()))
            })
            .collect();
        let body = response.text().map_err(|error| error.to_string());
        Ok(HttpResponse::new(status, headers, body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_debug_redacts_header_values() {
        let request = HttpRequest::get("http://127.0.0.1/usage")
            .bearer_auth(&SecretString::new("synthetic-token"))
            .header("ChatGPT-Account-Id", "synthetic-account");
        let debug = format!("{request:?}");
        assert!(debug.contains("authorization"));
        assert!(!debug.contains("synthetic-token"));
        assert!(!debug.contains("synthetic-account"));
        assert_eq!(
            request
                .header_value("AUTHORIZATION")
                .map(SecretString::expose),
            Some("Bearer synthetic-token")
        );
    }
}
