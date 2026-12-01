//! Cross-checks a parsed signature against the metadata the JVM actually uses.
//!
//! A signature can be perfectly grammatical and still be poisoned: obfuscators
//! that rename classes rewrite the names inside generic signatures, and a
//! buggy rewriter can leave the signature inconsistent with the erased
//! descriptor. These checks are what catch that class of damage.

use std::collections::HashSet;
use std::fmt;

use crate::descriptor::{parse_field_descriptor, parse_method_descriptor};
use crate::erasure;
use crate::signature::{ClassSignature, FieldSignature, MethodSignature, ThrowsSignature};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Violation {
    ErasureMismatch { expected: String, got: String },
    ArityMismatch { expected: usize, got: usize },
    SuperclassMismatch { expected: String, got: String },
    InterfaceMismatch { expected: Vec<String>, got: Vec<String> },
    UnboundTypeVar(String),
    DuplicateTypeParameter(String),
}

impl fmt::Display for Violation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ErasureMismatch { expected, got } => {
                write!(f, "erasure mismatch: expected {expected}, signature gives {got}")
            }
            Self::ArityMismatch { expected, got } => {
                write!(f, "parameter arity mismatch: descriptor has {expected}, signature has {got}")
            }
            Self::SuperclassMismatch { expected, got } => {
                write!(f, "superclass mismatch: class file says {expected}, signature says {got}")
            }
            Self::InterfaceMismatch { expected, got } => {
                write!(f, "interface mismatch: class file says {expected:?}, signature says {got:?}")
            }
            Self::UnboundTypeVar(name) => write!(f, "unbound type variable {name}"),
            Self::DuplicateTypeParameter(name) => {
                write!(f, "duplicate type parameter {name}")
            }
        }
    }
}

pub struct ClassContext<'a> {
    /// Internal name from the class file's `super_class` entry.
    pub super_class: &'a str,
    /// Internal names from the class file's `interfaces` array, in order.
    pub interfaces: &'a [String],
}

fn check_scope(names: Vec<String>, declared: &HashSet<String>, violations: &mut Vec<Violation>) {
    for name in names {
        if !declared.contains(&name) {
            violations.push(Violation::UnboundTypeVar(name));
        }
    }
}

pub fn verify_class_signature(signature: &ClassSignature, context: &ClassContext<'_>) -> Vec<Violation> {
    let mut violations = Vec::new();

    let declared: HashSet<String> = signature
        .type_parameters
        .iter()
        .map(|p| p.name.clone())
        .collect();

    let mut seen = HashSet::new();
    for parameter in &signature.type_parameters {
        if !seen.insert(parameter.name.clone()) {
            violations.push(Violation::DuplicateTypeParameter(parameter.name.clone()));
        }
        check_scope(
            erasure::type_vars_in_type_parameter(parameter),
            &declared,
            &mut violations,
        );
    }

    let (superclass, interfaces) = erasure::erase_class_signature(signature);
    if superclass != context.super_class {
        violations.push(Violation::SuperclassMismatch {
            expected: context.super_class.to_string(),
            got: superclass,
        });
    }
    if interfaces != context.interfaces {
        violations.push(Violation::InterfaceMismatch {
            expected: context.interfaces.to_vec(),
            got: interfaces,
        });
    }

    violations
}

pub fn verify_method_signature(
    signature: &MethodSignature,
    descriptor: &str,
    enclosing_type_parameters: &[String],
) -> Vec<Violation> {
    let mut violations = Vec::new();

    let declared_descriptor = match parse_method_descriptor(descriptor) {
        Ok(descriptor) => descriptor,
        Err(_) => {
            violations.push(Violation::ErasureMismatch {
                expected: descriptor.to_string(),
                got: "<unparseable descriptor>".to_string(),
            });
            return violations;
        }
    };

    let erased = erasure::erase_method_signature(signature);
    if erased.parameters.len() != declared_descriptor.parameters.len() {
        violations.push(Violation::ArityMismatch {
            expected: declared_descriptor.parameters.len(),
            got: erased.parameters.len(),
        });
    } else {
        for (from_signature, from_descriptor) in erased
            .parameters
            .iter()
            .zip(&declared_descriptor.parameters)
        {
            if from_signature != from_descriptor {
                violations.push(Violation::ErasureMismatch {
                    expected: from_descriptor.as_descriptor(),
                    got: from_signature.as_descriptor(),
                });
            }
        }
    }

    if erased.return_type != declared_descriptor.return_type {
        violations.push(Violation::ErasureMismatch {
            expected: declared_descriptor.return_type.as_descriptor(),
            got: erased.return_type.as_descriptor(),
        });
    }

    let mut declared: HashSet<String> = enclosing_type_parameters.iter().cloned().collect();
    for parameter in &signature.type_parameters {
        declared.insert(parameter.name.clone());
    }

    let mut seen = HashSet::new();
    for parameter in &signature.type_parameters {
        if !seen.insert(parameter.name.clone()) {
            violations.push(Violation::DuplicateTypeParameter(parameter.name.clone()));
        }
        check_scope(
            erasure::type_vars_in_type_parameter(parameter),
            &declared,
            &mut violations,
        );
    }
    for parameter in &signature.parameters {
        check_scope(
            erasure::type_vars_in_java(parameter),
            &declared,
            &mut violations,
        );
    }
    if let Some(result) = &signature.result {
        check_scope(
            erasure::type_vars_in_java(result),
            &declared,
            &mut violations,
        );
    }
    for thrown in &signature.throws {
        if let ThrowsSignature::TypeVar(name) = thrown {
            check_scope(vec![name.clone()], &declared, &mut violations);
        }
    }

    violations
}

pub fn verify_field_signature(
    signature: &FieldSignature,
    descriptor: &str,
    enclosing_type_parameters: &[String],
) -> Vec<Violation> {
    let mut violations = Vec::new();

    let declared = match parse_field_descriptor(descriptor) {
        Ok(descriptor) => descriptor,
        Err(_) => {
            violations.push(Violation::ErasureMismatch {
                expected: descriptor.to_string(),
                got: "<unparseable descriptor>".to_string(),
            });
            return violations;
        }
    };

    let erased = erasure::erase_field_signature(signature);
    if erased != declared {
        violations.push(Violation::ErasureMismatch {
            expected: declared.as_descriptor(),
            got: erased.as_descriptor(),
        });
    }

    let declared: HashSet<String> = enclosing_type_parameters.iter().cloned().collect();
    check_scope(
        erasure::type_vars_in_reference(signature),
        &declared,
        &mut violations,
    );

    violations
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signature::{parse_class_signature, parse_field_signature, parse_method_signature};

    #[test]
    fn detects_unbound_type_variable() {
        let sig = parse_field_signature("Ljava/util/List<TTX;>;").unwrap();
        let violations = verify_field_signature(&sig, "Ljava/util/List;", &[]);
        assert!(violations.contains(&Violation::UnboundTypeVar("TX".to_string())));
    }

    #[test]
    fn detects_erasure_mismatch() {
        let sig = parse_field_signature("Ljava/lang/String;").unwrap();
        let violations = verify_field_signature(&sig, "I", &[]);
        assert!(violations.iter().any(|v| matches!(v, Violation::ErasureMismatch { .. })));
    }

    #[test]
    fn detects_superclass_mismatch() {
        let sig = parse_class_signature("Ljava/lang/Number;").unwrap();
        let context = ClassContext {
            super_class: "java/lang/Object",
            interfaces: &[],
        };
        assert!(verify_class_signature(&sig, &context)
            .iter()
            .any(|v| matches!(v, Violation::SuperclassMismatch { .. })));
    }

    #[test]
    fn detects_arity_mismatch() {
        let sig = parse_method_signature("(Ljava/lang/String;)V").unwrap();
        let violations = verify_method_signature(&sig, "(Ljava/lang/String;I)V", &[]);
        assert!(violations.iter().any(|v| matches!(v, Violation::ArityMismatch { .. })));
    }

    #[test]
    fn accepts_consistent_signature() {
        let sig = parse_method_signature("(Ljava/util/List<Ljava/lang/String;>;)V").unwrap();
        assert!(verify_method_signature(&sig, "(Ljava/util/List;)V", &[]).is_empty());
    }
}
