//! HTTP with sensible timeouts, retries and streamed downloads.
//!
//! * Retries only server errors (5xx) and timeouts/connection errors: up to 3
//!   attempts with jittered backoff.
//! * 429 is surfaced as [`SourceError::RateLimited`] with the server's
//!   `Retry-After`, never retried in a loop.
//! * Downloads stream to `<dest>.part` with a hard size cap and are renamed
//!   into place only when complete, so a half-written file is never used.

use std::path::Path;
use std::time::Duration;

use futures_util::StreamExt;
use tokio::io::AsyncWriteExt;
use url::Url;

use crate::SourceError;

const USER_AGENT: &str = concat!(
    "nasa-wallpapers-unofficial/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/cosemobor/wallpapers)"
);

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
            .build()
            .map_err(|e| SourceError::Network(e.to_string()))?;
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
                        .and_then(|s| s.parse::<u64>().ok())
                        .unwrap_or(3600);
                    return Err(SourceError::RateLimited {
                        retry_after_secs: retry_after,
                    });
                }
                Ok(resp) if resp.status().is_server_error() => {
                    last = SourceError::Http {
                        status: resp.status().as_u16(),
                        url: url.to_string(),
                    };
                }
                Ok(resp) => return Ok(resp),
                Err(e) if e.is_timeout() || e.is_connect() || e.is_request() => {
                    last = SourceError::Network(e.to_string())
                }
                Err(e) => return Err(SourceError::Network(e.to_string())),
            }
        }
        Err(last)
    }

    /// GET a text body (JSON, XML). 4xx bodies are returned too, because NASA
    /// APIs explain errors in the body (e.g. the 10,000-result cap).
    pub async fn get_text(&self, url: &Url) -> Result<String, SourceError> {
        let resp = self.send(url, Some(Duration::from_secs(30))).await?;
        let status = resp.status();
        let body = resp
            .text()
            .await
            .map_err(|e| SourceError::Network(e.to_string()))?;
        if status.is_client_error() && body.trim().is_empty() {
            return Err(SourceError::Http {
                status: status.as_u16(),
                url: url.to_string(),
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
        let resp = self.send(url, None).await?;
        let status = resp.status();
        if !status.is_success() {
            return Err(SourceError::Http {
                status: status.as_u16(),
                url: url.to_string(),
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
        let mut file = tokio::fs::File::create(&part)
            .await
            .map_err(SourceError::Io)?;
        let mut stream = resp.bytes_stream();
        let mut written: u64 = 0;
        // A stalled transfer is a failure, not an endless wait.
        while let Some(chunk) = tokio::time::timeout(Duration::from_secs(60), stream.next())
            .await
            .map_err(|_| SourceError::Network("download stalled".into()))?
        {
            let chunk = chunk.map_err(|e| SourceError::Network(e.to_string()))?;
            written += chunk.len() as u64;
            if written > max_bytes {
                drop(file);
                let _ = tokio::fs::remove_file(&part).await;
                return Err(SourceError::Rejected(format!(
                    "file exceeded {} MB",
                    max_bytes / 1_048_576
                )));
            }
            file.write_all(&chunk).await.map_err(SourceError::Io)?;
        }
        file.flush().await.map_err(SourceError::Io)?;
        drop(file);
        tokio::fs::rename(&part, dest)
            .await
            .map_err(SourceError::Io)?;
        Ok(written)
    }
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
}
