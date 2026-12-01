//! Erasure of generic signatures back to JVM descriptors.
//!
//! This is the primary integrity check: a `Signature` attribute is only
//! trustworthy if its erasure agrees with the descriptor/class file metadata
//! that the JVM actually uses.

use std::collections::HashMap;

use crate::descriptor::{FieldType, MethodDescriptor, ReturnType};
use crate::signature::{
    ClassSignature, FieldSignature, JavaTypeSignature, MethodSignature, ReferenceTypeSignature,
    TypeArgument, TypeParameter,
};

pub const OBJECT: &str = "java/lang/Object";

fn erase_reference_with(
    signature: &ReferenceTypeSignature,
    type_variables: &HashMap<String, FieldType>,
) -> FieldType {
    match signature {
        ReferenceTypeSignature::Class(class) => FieldType::Object(class.name.clone()),
        ReferenceTypeSignature::TypeVar(name) => type_variables
            .get(name)
            .cloned()
            .unwrap_or_else(|| FieldType::Object(OBJECT.to_string())),
        ReferenceTypeSignature::Array(inner) => {
            FieldType::Array(Box::new(erase_java_type_with(inner, type_variables)))
        }
    }
}

fn erase_java_type_with(
    signature: &JavaTypeSignature,
    type_variables: &HashMap<String, FieldType>,
) -> FieldType {
    match signature {
        JavaTypeSignature::Base(base) => FieldType::Base(*base),
        JavaTypeSignature::Reference(reference) => erase_reference_with(reference, type_variables),
    }
}

pub fn type_parameter_erasure(parameter: &TypeParameter) -> FieldType {
    if let Some(bound) = &parameter.class_bound {
        erase_reference_with(bound, &HashMap::new())
    } else if let Some(bound) = parameter.interface_bounds.first() {
        erase_reference_with(bound, &HashMap::new())
    } else {
        FieldType::Object(OBJECT.to_string())
    }
}

fn type_variable_map(parameters: &[TypeParameter]) -> HashMap<String, FieldType> {
    parameters
        .iter()
        .map(|p| (p.name.clone(), type_parameter_erasure(p)))
        .collect()
}

pub fn erase_class_signature(signature: &ClassSignature) -> (String, Vec<String>) {
    (
        signature.superclass.name.clone(),
        signature.interfaces.iter().map(|c| c.name.clone()).collect(),
    )
}

pub fn erase_method_signature(signature: &MethodSignature) -> MethodDescriptor {
    let variables = type_variable_map(&signature.type_parameters);
    let parameters = signature
        .parameters
        .iter()
        .map(|p| erase_java_type_with(p, &variables))
        .collect();
    let return_type = match &signature.result {
        None => ReturnType::Void,
        Some(result) => ReturnType::Value(erase_java_type_with(result, &variables)),
    };
    MethodDescriptor {
        parameters,
        return_type,
    }
}

pub fn erase_field_signature(signature: &FieldSignature) -> FieldType {
    erase_reference_with(signature, &HashMap::new())
}

fn collect_type_vars_from_reference(
    signature: &ReferenceTypeSignature,
    out: &mut Vec<String>,
) {
    match signature {
        ReferenceTypeSignature::Class(class) => {
            for segment in &class.segments {
                for argument in &segment.type_arguments {
                    collect_type_vars_from_argument(argument, out);
                }
            }
        }
        ReferenceTypeSignature::TypeVar(name) => out.push(name.clone()),
        ReferenceTypeSignature::Array(inner) => collect_type_vars_from_java(inner, out),
    }
}

fn collect_type_vars_from_java(signature: &JavaTypeSignature, out: &mut Vec<String>) {
    if let JavaTypeSignature::Reference(reference) = signature {
        collect_type_vars_from_reference(reference, out);
    }
}

fn collect_type_vars_from_argument(argument: &TypeArgument, out: &mut Vec<String>) {
    match argument {
        TypeArgument::Unbounded => {}
        TypeArgument::Extends(sig)
        | TypeArgument::Super(sig)
        | TypeArgument::Concrete(sig) => collect_type_vars_from_reference(sig, out),
    }
}

pub fn type_vars_in_java(signature: &JavaTypeSignature) -> Vec<String> {
    let mut out = Vec::new();
    collect_type_vars_from_java(signature, &mut out);
    out
}

pub fn type_vars_in_reference(signature: &ReferenceTypeSignature) -> Vec<String> {
    let mut out = Vec::new();
    collect_type_vars_from_reference(signature, &mut out);
    out
}

pub fn type_vars_in_type_parameter(parameter: &TypeParameter) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(bound) = &parameter.class_bound {
        collect_type_vars_from_reference(bound, &mut out);
    }
    for bound in &parameter.interface_bounds {
        collect_type_vars_from_reference(bound, &mut out);
    }
    out
}
