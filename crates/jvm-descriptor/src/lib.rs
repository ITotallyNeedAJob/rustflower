//! JVM descriptor and generic-signature grammar.
//!
//! This crate is shared by the sanitizer and the decompiler so that neither
//! ever has to implement defensive signature parsing on its own.

use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Primitive {
    Boolean,
    Byte,
    Char,
    Short,
    Int,
    Long,
    Float,
    Double,
    Void,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldType {
    Primitive(Primitive),
    Object(String),
    Array(Box<FieldType>),
    TypeVar(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureKind {
    Class,
    Method,
    Field,
    RecordComponent,
}

#[derive(Debug, Error)]
pub enum SignatureError {
    #[error("malformed signature: {0}")]
    Malformed(String),
    #[error("signature erasure does not match descriptor: expected {expected}, got {got}")]
    ErasureMismatch { expected: String, got: String },
    #[error("unbound type variable {0}")]
    UnboundTypeVar(String),
    #[error("wrong number of type parameters: expected {expected}, got {got}")]
    TypeParamCount { expected: usize, got: usize },
}

pub type Result<T> = std::result::Result<T, SignatureError>;
