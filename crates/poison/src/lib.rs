//! Stage-0 signature sanitizer.
//!
//! Runs before any decompilation pass so downstream code only ever sees either
//! a verified generic signature or no signature at all.

use thiserror::Error;

/// How aggressively to repair a problem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    /// Never modify the class file; emit diagnostics only.
    Report,
    /// Remove the attribute entirely and fall back to erased types. Always safe.
    Strip,
    /// Keep a parseable prefix when the rest is provably inconsistent.
    Truncate,
    /// Synthesize generic arguments from bytecode usage. Experimental.
    Reconstruct,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Info,
    Warning,
    Error,
}

/// A single problem found in a `Signature` attribute.
#[derive(Debug, Clone)]
pub struct Diagnostic {
    pub class: String,
    pub member: Option<String>,
    pub severity: Severity,
    pub message: String,
    /// Original attribute bytes, kept as evidence for audit reports.
    pub original: Vec<u8>,
}

#[derive(Debug, Error)]
pub enum SanitizeError {
    #[error("cannot sanitize: {0}")]
    Failed(String),
}
