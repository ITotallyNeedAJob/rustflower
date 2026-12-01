//! Stage-0 signature sanitizer.
//!
//! Runs before any decompilation pass so downstream code only ever sees either
//! a verified generic signature or no signature at all.

use jvm_descriptor as jd;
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

#[derive(Debug, Clone)]
pub struct Location {
    pub class: String,
    pub member: Option<String>,
}

/// A single problem found in a `Signature` attribute.
#[derive(Debug, Clone)]
pub struct Diagnostic {
    pub location: Location,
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

fn diagnostic(location: &Location, severity: Severity, message: String, signature: &str) -> Diagnostic {
    Diagnostic {
        location: location.clone(),
        severity,
        message,
        original: signature.as_bytes().to_vec(),
    }
}

/// Parse and verify one `Signature` attribute.
///
/// `descriptor` is the erased descriptor from the class file (required for
/// methods and fields). `class_context` holds `super_class` and `interfaces`
/// for class signatures. `enclosing_type_parameters` carries the class-level
/// type parameter names needed to validate a method or field signature.
pub fn analyze_signature(
    location: &Location,
    kind: jd::SignatureKind,
    signature: &str,
    descriptor: Option<&str>,
    class_context: Option<jd::verify::ClassContext<'_>>,
    enclosing_type_parameters: &[String],
) -> Vec<Diagnostic> {
    match kind {
        jd::SignatureKind::Class => match jd::parse_class_signature(signature) {
            Ok(parsed) => match class_context {
                Some(context) => jd::verify_class_signature(&parsed, &context)
                    .into_iter()
                    .map(|violation| {
                        diagnostic(
                            location,
                            Severity::Warning,
                            violation.to_string(),
                            signature,
                        )
                    })
                    .collect(),
                None => Vec::new(),
            },
            Err(error) => vec![diagnostic(
                location,
                Severity::Error,
                error.to_string(),
                signature,
            )],
        },
        jd::SignatureKind::Method => {
            let descriptor = descriptor.unwrap_or_default();
            match jd::parse_method_signature(signature) {
                Ok(parsed) => jd::verify_method_signature(&parsed, descriptor, enclosing_type_parameters)
                    .into_iter()
                    .map(|violation| {
                        diagnostic(
                            location,
                            Severity::Warning,
                            violation.to_string(),
                            signature,
                        )
                    })
                    .collect(),
                Err(error) => vec![diagnostic(
                    location,
                    Severity::Error,
                    error.to_string(),
                    signature,
                )],
            }
        }
        jd::SignatureKind::Field | jd::SignatureKind::RecordComponent => {
            let descriptor = descriptor.unwrap_or_default();
            match jd::parse_field_signature(signature) {
                Ok(parsed) => {
                    jd::verify_field_signature(&parsed, descriptor, enclosing_type_parameters)
                        .into_iter()
                        .map(|violation| {
                            diagnostic(location, Severity::Warning, violation.to_string(), signature)
                        })
                        .collect()
                }
                Err(error) => vec![diagnostic(
                    location,
                    Severity::Error,
                    error.to_string(),
                    signature,
                )],
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn location() -> Location {
        Location {
            class: "testapp/Generic".into(),
            member: Some("field nested".into()),
        }
    }

    #[test]
    fn flags_unbound_type_variable_from_poisoner() {
        let findings = analyze_signature(
            &location(),
            jd::SignatureKind::Field,
            "Ljava/util/Map<TTX;Ljava/util/List<+TT;>;>;",
            Some("Ljava/util/Map;"),
            None,
            &["T".to_string()],
        );
        assert!(findings.iter().any(|d| d.message.contains("unbound type variable TX")));
    }

    #[test]
    fn flags_truncated_signature() {
        let findings = analyze_signature(
            &location(),
            jd::SignatureKind::Field,
            "Ljava/ut",
            Some("Ljava/util/Map;"),
            None,
            &[],
        );
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].severity, Severity::Error);
    }

    #[test]
    fn accepts_clean_generic_field() {
        let findings = analyze_signature(
            &location(),
            jd::SignatureKind::Field,
            "Ljava/util/Map<Ljava/lang/String;Ljava/util/List<+TT;>;>;",
            Some("Ljava/util/Map;"),
            None,
            &["T".to_string()],
        );
        assert!(findings.is_empty());
    }

    #[test]
    fn flags_erasure_mismatch_from_poisoner() {
        let findings = analyze_signature(
            &location(),
            jd::SignatureKind::Method,
            "(ILjava/lang/String;)V",
            Some("(Ljava/util/List;Ljava/lang/String;)V"),
            None,
            &[],
        );
        assert!(findings.iter().any(|d| d.message.contains("erasure mismatch")));
    }
}
