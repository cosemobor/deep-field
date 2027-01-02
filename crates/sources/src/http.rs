//! HTTP with sensible timeouts, retries and streamed downloads.
//!
//! * Retries only server errors (5xx) and timeouts/connection errors: up to 3
//!   attempts with jittered backoff.
//! * 429 is surfaced as [`SourceError::RateLimited`] with the server's
//!   `Retry-After`, never retried in a loop.
//! * Downloads stream to `<dest>.part` with a hard size cap and are renamed
//!   into place only when complete, so a half-written file is never used.
//! * Redirects are followed only to https NASA (or GitHub raw) hosts, text
//!   bodies are capped, and a download has an overall deadline.

use std::path::Path;
use std::time::Duration;

use futures_util::StreamExt;
use tokio::io::AsyncWriteExt;
use url::Url;

use crate::SourceError;

const USER_AGENT: &str = concat!(
    "deep-field-unofficial/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/cosemobor/deep-field)"
);

/// Maximum `Retry-After` delay honoured from a 429 response (24 hours).
pub const MAX_RETRY_AFTER_SECS: u64 = 24 * 3600;

/// Maximum time allowed for an image download's initial headers, redirects,
/// and retries before streaming starts.
const DOWNLOAD_HEADER_TIMEOUT: Duration = Duration::from_secs(60);

/// Strip query parameters (such as APOD's `api_key=...`) and userinfo before a
/// URL is placed in an error message or log line.
fn redact_url(url: &Url) -> String {
    let mut u = url.clone();
    u.set_query(None);
    let _ = u.set_username("");
    let _ = u.set_password(None);
    u.to_string()
}

/// Redirect allowlist: requests that started on a NASA host may only redirect
/// within NASA hosts (never to GitHub); other requests may only redirect to
/// trusted hosts (NASA or this project's `raw.githubusercontent.com` prefix).
fn redirect_allowed(initial: Option<&Url>, next: &Url) -> bool {
    if initial.is_some_and(crate::validate::is_nasa_url) {
        crate::validate::is_nasa_url(next)
    } else {
        crate::validate::is_trusted_host(next)
    }
}

#[derive(Clone)]
pub struct Http {
    client: reqwest::Client,
    attempts: u32,
    base_delay: Duration,
}

impl Http {
    pub fn new() -> Result<Self, SourceError> {
        let client = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(60))
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                if attempt.previous().len() >= 10 {
                    attempt.error("too many redirects")
                } else if redirect_allowed(attempt.previous().first(), attempt.url()) {
                    attempt.follow()
                } else {
                    let to = redact_url(attempt.url());
                    attempt.error(format!("redirect to an untrusted host: {to}"))
                }
            }))
            .build()
            .map_err(|e| SourceError::Network(e.without_url().to_string()))?;
        Ok(Self {
            client,
            attempts: 3,
            base_delay: Duration::from_millis(500),
        })
    }

    #[cfg(test)]
    fn fast_retries(mut self) -> Self {
        self.base_delay = Duration::from_millis(1);
        self
    }

    async fn send(
        &self,
        url: &Url,
        timeout: Option<Duration>,
    ) -> Result<reqwest::Response, SourceError> {
        let mut last = SourceError::Network("no attempt made".into());
        for attempt in 0..self.attempts {
            if attempt > 0 {
                let jitter = u64::from(std::process::id() % 250);
                tokio::time::sleep(
                    self.base_delay * 2u32.pow(attempt - 1)
                        + Duration::from_millis(jitter.min(self.base_delay.as_millis() as u64)),
                )
                .await;
            }
            let mut req = self.client.get(url.clone());
            if let Some(t) = timeout {
                req = req.timeout(t);
            }
            match req.send().await {
                Ok(resp) if resp.status().as_u16() == 429 => {
                    let retry_after = resp
                        .headers()
                        .get(reqwest::header::RETRY_AFTER)
                        .and_then(|v| v.to_str().ok())
                        .and_then(|s| s.trim().parse::<u64>().ok())
                        .unwrap_or(3600)
                        .min(MAX_RETRY_AFTER_SECS);
                    return Err(SourceError::RateLimited {
                        retry_after_secs: retry_after,
                    });
                }
                Ok(resp) if resp.status().is_server_error() => {
                    last = SourceError::Http {
                        status: resp.status().as_u16(),
                        url: redact_url(url),
                    };
                }
                Ok(resp) => return Ok(resp),
                Err(e) if e.is_timeout() || e.is_connect() || e.is_request() => {
                    last = SourceError::Network(e.without_url().to_string())
                }
                Err(e) => return Err(SourceError::Network(e.without_url().to_string())),
            }
        }
        Err(last)
    }

    /// GET a text body (JSON, XML). 4xx bodies are returned too, because NASA
    /// APIs explain errors in the body (e.g. the 10,000-result cap).
    pub async fn get_text(&self, url: &Url) -> Result<String, SourceError> {
        let resp = self.send(url, Some(Duration::from_secs(30))).await?;
        let status = resp.status();
        let limit = crate::validate::MAX_TEXT_BYTES;
        if resp.content_length().is_some_and(|n| n > limit as u64) {
            return Err(SourceError::Rejected(format!(
                "response too large: {}",
                redact_url(url)
            )));
        }
        let mut bytes = Vec::new();
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| SourceError::Network(e.without_url().to_string()))?;
            if bytes.len() + chunk.len() > limit {
                return Err(SourceError::Rejected(format!(
                    "response too large: {}",
                    redact_url(url)
                )));
            }
            bytes.extend_from_slice(&chunk);
        }
        let body = String::from_utf8_lossy(&bytes).into_owned();
        if status.is_client_error() && body.trim().is_empty() {
            return Err(SourceError::Http {
                status: status.as_u16(),
                url: redact_url(url),
            });
        }
        Ok(body)
    }

    /// Stream `url` to `dest` (atomically) and return the number of bytes.
    /// Refuses non-image content types and anything over `max_bytes`.
    pub async fn download(
        &self,
        url: &Url,
        dest: &Path,
        max_bytes: u64,
    ) -> Result<u64, SourceError> {
        let deadline = tokio::time::Instant::now() + DOWNLOAD_DEADLINE;
        let resp = tokio::time::timeout(DOWNLOAD_HEADER_TIMEOUT, self.send(url, None))
            .await
            .map_err(|_| SourceError::Network("download took too long to start".into()))??;
        let status = resp.status();
        if !status.is_success() {
            return Err(SourceError::Http {
                status: status.as_u16(),
                url: redact_url(url),
            });
        }
        let ctype = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !ctype.is_empty()
            && !ctype.starts_with("image/")
            && !ctype.starts_with("application/octet-stream")
        {
            return Err(SourceError::Rejected(format!(
                "not an image (content-type {ctype})"
            )));
        }
        if let Some(len) = resp.content_length() {
            crate::validate::check_announced_size(Some(len))?;
            if len > max_bytes {
                return Err(SourceError::Rejected(format!(
                    "file too large ({} MB)",
                    len / 1_048_576
                )));
            }
        }
        if let Some(parent) = dest.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(SourceError::Io)?;
        }
        let part = dest.with_extension("part");
        // A slow trickle is a failure too: the whole transfer shares one deadline.
        let result =
            match tokio::time::timeout_at(deadline, stream_to(resp, &part, max_bytes)).await {
                Ok(r) => r,
                Err(_) => Err(SourceError::Network("download took too long".into())),
            };
        let written = match result {
            Ok(n) => n,
            Err(e) => {
                let _ = tokio::fs::remove_file(&part).await;
                return Err(e);
            }
        };
        if let Err(e) = tokio::fs::rename(&part, dest).await {
            let _ = tokio::fs::remove_file(&part).await;
            return Err(SourceError::Io(e));
        }
        Ok(written)
    }
}

/// Longest a single download may take (the largest image, ~200 MB, needs
/// about 15 minutes at 2 Mbit/s).
const DOWNLOAD_DEADLINE: Duration = Duration::from_secs(30 * 60);

/// Write the body to `part`, enforcing the size cap and a per-chunk stall timeout.
async fn stream_to(
    resp: reqwest::Response,
    part: &Path,
    max_bytes: u64,
) -> Result<u64, SourceError> {
    let mut file = tokio::fs::File::create(part)
        .await
        .map_err(SourceError::Io)?;
    let mut stream = resp.bytes_stream();
    let mut written: u64 = 0;
    // A stalled transfer is a failure, not an endless wait.
    while let Some(chunk) = tokio::time::timeout(Duration::from_secs(60), stream.next())
        .await
        .map_err(|_| SourceError::Network("download stalled".into()))?
    {
        let chunk = chunk.map_err(|e| SourceError::Network(e.without_url().to_string()))?;
        written += chunk.len() as u64;
        if written > max_bytes {
            return Err(SourceError::Rejected(format!(
                "file exceeded {} MB",
                max_bytes / 1_048_576
            )));
        }
        file.write_all(&chunk).await.map_err(SourceError::Io)?;
    }
    file.flush().await.map_err(SourceError::Io)?;
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn url(server: &MockServer, p: &str) -> Url {
        Url::parse(&format!("{}{p}", server.uri())).unwrap()
    }

    #[tokio::test]
    async fn retries_server_errors_then_succeeds() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/x"))
            .respond_with(ResponseTemplate::new(503))
            .up_to_n_times(2)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/x"))
            .respond_with(ResponseTemplate::new(200).set_body_string("ok"))
            .mount(&server)
            .await;
        let http = Http::new().unwrap().fast_retries();
        assert_eq!(http.get_text(&url(&server, "/x")).await.unwrap(), "ok");
    }

    #[tokio::test]
    async fn rate_limit_is_not_retried() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "120"))
            .expect(1)
            .mount(&server)
            .await;
        let http = Http::new().unwrap().fast_retries();
        match http.get_text(&url(&server, "/x")).await {
            Err(SourceError::RateLimited { retry_after_secs }) => assert_eq!(retry_after_secs, 120),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn redirects_to_untrusted_hosts_are_refused() {
        let server = MockServer::start().await;
        Mock::given(path("/r"))
            .respond_with(
                ResponseTemplate::new(302).insert_header("location", "https://example.com/x.jpg"),
            )
            .mount(&server)
            .await;
        let http = Http::new().unwrap().fast_retries();
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("x.jpg");
        assert!(http.get_text(&url(&server, "/r")).await.is_err());
        assert!(
            http.download(&url(&server, "/r"), &dest, 10_000)
                .await
                .is_err()
        );
        assert!(!dest.exists() && !dest.with_extension("part").exists());
    }

    #[tokio::test]
    async fn oversized_text_is_refused() {
        let server = MockServer::start().await;
        let big = "x".repeat(crate::validate::MAX_TEXT_BYTES + 1);
        Mock::given(path("/big"))
            .respond_with(ResponseTemplate::new(200).set_body_string(big))
            .mount(&server)
            .await;
        let http = Http::new().unwrap().fast_retries();
        assert!(matches!(
            http.get_text(&url(&server, "/big")).await,
            Err(SourceError::Rejected(_))
        ));
    }

    #[tokio::test]
    async fn download_is_atomic_and_capped() {
        let server = MockServer::start().await;
        let body = vec![7u8; 4096];
        Mock::given(path("/img.png"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "image/png")
                    .set_body_bytes(body.clone()),
            )
            .mount(&server)
            .await;
        Mock::given(path("/page"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/html")
                    .set_body_string("<html>"),
            )
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("a/img.png");
        let http = Http::new().unwrap().fast_retries();

        assert_eq!(
            http.download(&url(&server, "/img.png"), &dest, 10_000)
                .await
                .unwrap(),
            4096
        );
        assert_eq!(std::fs::read(&dest).unwrap(), body);
        assert!(!dest.with_extension("part").exists());

        let small = dir.path().join("small.png");
        assert!(
            http.download(&url(&server, "/img.png"), &small, 1000)
                .await
                .is_err()
        );
        assert!(!small.exists() && !small.with_extension("part").exists());

        assert!(matches!(
            http.download(&url(&server, "/page"), &dir.path().join("p.png"), 10_000)
                .await,
            Err(SourceError::Rejected(_))
        ));
    }

    #[tokio::test]
    async fn rate_limit_retry_after_is_clamped() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(429).insert_header("Retry-After", "9999999999999999999"),
            )
            .expect(1)
            .mount(&server)
            .await;
        let http = Http::new().unwrap().fast_retries();
        match http.get_text(&url(&server, "/x")).await {
            Err(SourceError::RateLimited { retry_after_secs }) => {
                assert_eq!(retry_after_secs, MAX_RETRY_AFTER_SECS);
            }
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn query_strings_are_redacted_from_errors() {
        let server = MockServer::start().await;
        Mock::given(path("/apod"))
            .respond_with(ResponseTemplate::new(503))
            .mount(&server)
            .await;
        Mock::given(path("/empty400"))
            .respond_with(ResponseTemplate::new(400))
            .mount(&server)
            .await;
        Mock::given(path("/big"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_string("x".repeat(crate::validate::MAX_TEXT_BYTES + 1)),
            )
            .mount(&server)
            .await;
        let http = Http::new().unwrap().fast_retries();
        for p in [
            "/apod?api_key=TOPSECRET123",
            "/empty400?api_key=TOPSECRET123",
            "/big?api_key=TOPSECRET123",
        ] {
            let err = http.get_text(&url(&server, p)).await.unwrap_err();
            let msg = err.to_string();
            assert!(!msg.contains("TOPSECRET123"), "leaked secret in {msg:?}");
        }
        assert_eq!(
            redact_url(
                &Url::parse("https://user:pw@api.nasa.gov/planetary/apod?api_key=SECRET").unwrap()
            ),
            "https://api.nasa.gov/planetary/apod"
        );
    }

    #[test]
    fn nasa_redirects_cannot_jump_to_github_raw() {
        let nasa = Url::parse("https://images-api.nasa.gov/asset/PIA14417").unwrap();
        let nasa_cdn = Url::parse("https://images-assets.nasa.gov/image/a/a~orig.jpg").unwrap();
        let own_gh = Url::parse(
            "https://raw.githubusercontent.com/cosemobor/deep-field/main/catalogue/catalogue.json",
        )
        .unwrap();
        let other_gh =
            Url::parse("https://raw.githubusercontent.com/attacker/repo/main/evil.jpg").unwrap();

        assert!(redirect_allowed(Some(&nasa), &nasa_cdn));
        assert!(!redirect_allowed(Some(&nasa), &own_gh));
        assert!(!redirect_allowed(Some(&nasa), &other_gh));
        assert!(redirect_allowed(Some(&own_gh), &own_gh));
        assert!(!redirect_allowed(Some(&own_gh), &other_gh));
    }
}
