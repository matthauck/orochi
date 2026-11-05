use orch_core::Timestamp;

#[derive(Debug, thiserror::Error)]
pub enum ForgeError {
    #[error("http transport error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("unexpected status {status} from {url}: {body}")]
    Status {
        status: u16,
        url: String,
        body: String,
    },
    #[error("rate limited (resets at {reset:?})")]
    RateLimited { reset: Option<Timestamp> },
    #[error("authentication failed: {0}")]
    Auth(String),
    #[error("could not parse forge response: {0}")]
    Parse(String),
    #[error("graphql error: {0}")]
    Graphql(String),
    #[error("configuration error: {0}")]
    Config(String),
    /// The repo owner is on the forge's `exclude_owners` list; no request was sent.
    #[error("owner {0:?} is excluded (exclude_owners); refusing to contact the forge")]
    Excluded(String),
}

pub type Result<T> = std::result::Result<T, ForgeError>;
