//! JVM descriptor and generic-signature grammar.
//!
//! This crate is shared by the sanitizer and the decompiler so that neither
//! ever has to implement defensive signature parsing on its own. It is a
//! clean-room implementation of JVMS 4.3 and 4.7.9.

pub mod descriptor;
pub mod erasure;
pub mod signature;
pub mod verify;

pub use descriptor::{
    parse_field_descriptor, parse_method_descriptor, BaseType, FieldType, MethodDescriptor,
    ReturnType,
};
pub use signature::{
    parse_class_signature, parse_field_signature, parse_method_signature, ClassSignature,
    ClassTypeSignature, FieldSignature, JavaTypeSignature, MethodSignature, ReferenceTypeSignature,
    SimpleClassTypeSignature, ThrowsSignature, TypeArgument, TypeParameter,
};
pub use verify::{Violation, verify_class_signature, verify_field_signature, verify_method_signature};

use thiserror::Error;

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
