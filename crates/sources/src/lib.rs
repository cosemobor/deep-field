//! Where images come from: NASA Image of the Day (default), the curated
//! catalogue, the NASA Image Library, and APOD (optional; broken upstream).

pub mod apod;
pub mod catalogue;
pub mod http;
pub mod image_library;
pub mod iotd;
pub mod model;
pub mod scenery;
pub mod validate;

pub use catalogue::Catalogue;
pub use http::Http;
pub use model::{Candidate, Credit, Rights, SourceKind};

#[derive(Debug, thiserror::Error)]
pub enum SourceError {
    #[error("network error: {0}")]
    Network(String),
    #[error("HTTP {status} from {url}")]
    Http { status: u16, url: String },
    #[error("rate limited; retry in {retry_after_secs}s")]
    RateLimited { retry_after_secs: u64 },
    #[error("NASA API said: {0}")]
    Api(String),
    #[error("could not parse response: {0}")]
    Parse(String),
    #[error("image rejected: {0}")]
    Rejected(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}
