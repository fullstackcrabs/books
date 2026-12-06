use laravel::http::client;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AiError {
    #[error("No AI model is set up for {0}")]
    Unconfigured(&'static str),
    #[error("The provider rejected the API key")]
    Auth,
    #[error("The provider rate-limited the request")]
    RateLimited,
    #[error("The provider timed out")]
    Timeout,
    #[error("The provider could not be reached")]
    Unreachable,
    #[error("The provider URL is blocked: {0}")]
    BlockedUrl(String),
    #[error("The model's reply did not match the expected format")]
    SchemaInvalid,
    #[error("The provider or model does not support this request")]
    Unsupported,
    #[error("This workspace has used its AI budget for the month")]
    Budget,
    #[error("The provider returned HTTP {0}")]
    Provider(u16),
}

impl AiError {
    pub fn class(&self) -> &'static str {
        match self {
            Self::Unconfigured(_) => "unconfigured",
            Self::Auth => "auth",
            Self::RateLimited => "rate_limited",
            Self::Timeout => "timeout",
            Self::Unreachable => "unreachable",
            Self::BlockedUrl(_) => "blocked_url",
            Self::SchemaInvalid => "schema_invalid",
            Self::Unsupported => "unsupported",
            Self::Budget => "budget",
            Self::Provider(_) => "provider",
        }
    }

    /// Whether the next model in the fallback chain is worth trying.
    pub fn falls_back(&self) -> bool {
        !matches!(self, Self::Unconfigured(_) | Self::Budget)
    }

    pub(crate) fn from_status(status: u16) -> Self {
        match status {
            401 | 403 => Self::Auth,
            429 => Self::RateLimited,
            400 | 404 | 405 | 415 | 422 => Self::Unsupported,
            408 | 504 => Self::Timeout,
            other => Self::Provider(other),
        }
    }

    pub(crate) fn from_client(error: client::Error) -> Self {
        match error {
            client::Error::Connection(err) if err.is_timeout() => Self::Timeout,
            client::Error::Connection(_) => Self::Unreachable,
            client::Error::Status(response) => Self::from_status(response.status().as_u16()),
            client::Error::Decode(_) => Self::SchemaInvalid,
            _ => Self::Unsupported,
        }
    }
}
