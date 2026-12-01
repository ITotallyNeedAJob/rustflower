//! Strict + lenient Java class file reading.
//!
//! Planned modules: `constant_pool`, `class_file`, `attributes`, `utf8`.
//
//! The reader must never panic on hostile input. Every parse function returns
//! `Result`, and "lenient" mode records anomalies into a diagnostics bag
//! instead of failing.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum DecodeError {
    #[error("unexpected end of input at offset {0}")]
    UnexpectedEof(usize),
    #[error("invalid constant pool tag {0} at index {1}")]
    InvalidTag(u8, u16),
    #[error("invalid modified UTF-8 at offset {0}")]
    InvalidUtf8(usize),
    #[error("attribute length mismatch: expected {expected}, got {got}")]
    AttributeLength { expected: usize, got: usize },
}

pub type Result<T> = std::result::Result<T, DecodeError>;

/// Whether a malformed structure is fatal or merely recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Strictness {
    /// Reject the class file on the first anomaly.
    Strict,
    /// Record the anomaly and keep parsing where possible.
    Lenient,
}
