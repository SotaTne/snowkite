//! Error types for `snowkite-runtime`.

use std::fmt;

use snowkite_state::StateError;
use snowkite_v8::EvalError;

pub type RuntimeResult<T> = Result<T, RuntimeError>;

#[derive(Debug)]
pub enum RuntimeError {
    InvalidUrl(String),
    Http(String),
    TooManyRedirects { url: String, max: usize },
    State(StateError),
    Js(EvalError),
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUrl(msg) => write!(f, "invalid URL: {msg}"),
            Self::Http(msg) => write!(f, "HTTP error: {msg}"),
            Self::TooManyRedirects { url, max } => {
                write!(
                    f,
                    "too many redirects (limit {max}) while navigating to {url}"
                )
            }
            Self::State(err) => write!(f, "{err}"),
            Self::Js(err) => write!(f, "JS error: {err}"),
        }
    }
}

impl std::error::Error for RuntimeError {}

impl From<StateError> for RuntimeError {
    fn from(err: StateError) -> Self {
        Self::State(err)
    }
}

impl From<EvalError> for RuntimeError {
    fn from(err: EvalError) -> Self {
        Self::Js(err)
    }
}

impl From<url::ParseError> for RuntimeError {
    fn from(err: url::ParseError) -> Self {
        Self::InvalidUrl(err.to_string())
    }
}

impl From<snowkite_io::HttpError> for RuntimeError {
    fn from(err: snowkite_io::HttpError) -> Self {
        Self::Http(err.to_string())
    }
}
