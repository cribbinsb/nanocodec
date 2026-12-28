//! Why a container could not be written.

use std::fmt;
use std::io;

use nc_common::decode::DecodeError;

/// Why a packet, a track or a file was refused.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The packets or the track description are malformed, contradict each
    /// other, or need something the container or this crate does not have.
    /// The message says what. A refused packet leaves the writer as it was.
    Invalid(String),
    /// The output failed.
    Io(io::Error),
}

/// Result type of this crate.
pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(reason) => f.write_str(reason),
            Self::Io(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Invalid(_) => None,
            Self::Io(error) => Some(error),
        }
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<DecodeError> for Error {
    fn from(error: DecodeError) -> Self {
        Self::Invalid(error.to_string())
    }
}

/// An [`Error::Invalid`] with its reason.
pub(crate) fn invalid(reason: impl Into<String>) -> Error {
    Error::Invalid(reason.into())
}
