//! Error types for [`crate::StateProvider`] implementations.

use std::fmt;

pub type StateResult<T> = Result<T, StateError>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StateError {
    Io(String),
    Serialization(String),
    InvalidInput(String),
}

impl fmt::Display for StateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(msg) => write!(f, "state I/O error: {msg}"),
            Self::Serialization(msg) => write!(f, "state serialization error: {msg}"),
            Self::InvalidInput(msg) => write!(f, "invalid state input: {msg}"),
        }
    }
}

impl std::error::Error for StateError {}
