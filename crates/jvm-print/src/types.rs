//! Java source type rendering from JVM descriptors and generic signatures.

use std::collections::BTreeMap;

use jvm_descriptor::{
    FieldType, JavaTypeSignature, ReferenceTypeSignature, TypeArgument, TypeParameter,
};

#[derive(Debug, Clone)]
pub struct Imports {
    current_package: String,
    names: BTreeMap<String, String>,
}

fn anonymous_source_name(outer: &str, inner: &str) -> Option<String> {
    if !inner.is_empty() && inner.bytes().all(|byte| byte.is_ascii_digit()) {
        let outer = outer.replace('$', "");
        Some(format!("{outer}Anonymous{inner}"))
    } else {
        None
    }
}

impl Imports {
    pub fn new(current_package: &str) -> Self {
        Self {
            current_package: current_package.replace('.', "/"),
            names: BTreeMap::new(),
        }
    }

    pub fn simple(&mut self, internal: &str) -> String {
        let internal = internal.replace('.', "/");
        if internal.starts_with('[') {
            let dimensions = internal.bytes().take_while(|byte| *byte == b'[').count();
            let element = &internal[dimensions..];
            let base = if let Some(object) = element
                .strip_prefix('L')
                .and_then(|value| value.strip_suffix(';'))
            {
                self.simple(object)
            } else {
                primitive(element.as_bytes().first().copied().unwrap_or(b'V'))
            };
            return format!("{}{}", base, "[]".repeat(dimensions));
        }
        if internal.rsplit_once('/').map(|(package, _)| package) == Some("java/lang") {
            return internal
                .rsplit('/')
                .next()
                .unwrap_or(&internal)
                .replace('$', ".");
        }

        let (package, tail) = match internal.rsplit_once('/') {
            Some((package, tail)) => (package, tail),
            None => ("", internal.as_str()),
        };

        // A `$` can be part of the identifier rather than a nesting separator:
        // gson's `$Gson$Preconditions` is a *top-level* class. Names whose
        // simple part starts with `$` are treated as literal identifiers.
        let literal_dollar = tail.starts_with('$');

        if let Some((outer, inner)) = (!literal_dollar).then(|| tail.rsplit_once('$')).flatten() {
            if let Some(anonymous) = anonymous_source_name(outer, inner) {
                if package != self.current_package && !package.is_empty() {
                    let source_name = format!("{}.{}", package.replace('/', "."), anonymous);
                    self.names
                        .entry(source_name)
                        .or_insert_with(|| anonymous.clone());
                }
                return anonymous;
            }
            let outer_internal = if package.is_empty() {
                outer.to_string()
            } else {
                format!("{package}/{outer}")
            };
            let outer_simple = self.simple(&outer_internal);
            if package == self.current_package {
                return format!("{outer_simple}.{inner}");
            }
            let dotted = source_class_name(&internal);
            self.names
                .entry(dotted)
                .or_insert_with(|| inner.to_string());
            return inner.to_string();
        }

        if package == self.current_package || package.is_empty() {
            return tail.to_string();
        }
        let dotted = source_class_name(&internal);
        self.names.entry(dotted).or_insert_with(|| tail.to_string());
        tail.to_string()
    }

    pub fn lines(&self) -> Vec<String> {
        // Nested classes are stored with their binary `$` name; imports use
        // source-level dots (`java.util.Map.Entry`).
        self.names.keys().cloned().collect()
    }
}

pub fn render_descriptor(descriptor: &str, imports: &mut Imports) -> String {
    let Ok(field) = jvm_descriptor::parse_field_descriptor(descriptor) else {
        return source_class_name(descriptor);
    };
    render_field_type(&field, imports)
}

fn render_field_type(field: &FieldType, imports: &mut Imports) -> String {
    match field {
        FieldType::Base(base) => primitive(base.as_byte()),
        FieldType::Object(name) => imports.simple(name.as_str()),
        FieldType::Array(inner) => format!("{}[]", render_field_type(inner, imports)),
    }
}

pub fn render_signature(signature: &str, imports: &mut Imports) -> String {
    match jvm_descriptor::parse_field_signature(signature) {
        Ok(reference) => render_reference(&reference, imports),
        Err(_) => {
            if signature.contains('/') && !signature.starts_with('L') {
                imports.simple(signature)
            } else {
                render_descriptor(signature, imports)
            }
        }
    }
}

fn render_java_type(java: &JavaTypeSignature, imports: &mut Imports) -> String {
    match java {
        JavaTypeSignature::Base(base) => primitive(base.as_byte()),
        JavaTypeSignature::Reference(reference) => render_reference(reference, imports),
    }
}

fn render_reference(reference: &ReferenceTypeSignature, imports: &mut Imports) -> String {
    match reference {
        ReferenceTypeSignature::Class(class) => {
            let base = imports.simple(&class.name);
            let segment = class.segments.last().expect("class type has a segment");
            let arguments = render_arguments(&segment.type_arguments, imports);
            format!("{base}{arguments}")
        }
        ReferenceTypeSignature::TypeVar(name) => name.clone(),
        ReferenceTypeSignature::Array(inner) => format!("{}[]", render_java_type(inner, imports)),
    }
}

fn render_arguments(arguments: &[TypeArgument], imports: &mut Imports) -> String {
    if arguments.is_empty() {
        return String::new();
    }
    let rendered = arguments
        .iter()
        .map(|argument| match argument {
            TypeArgument::Unbounded => "?".to_string(),
            TypeArgument::Extends(reference) => {
                format!("? extends {}", render_reference(reference, imports))
            }
            TypeArgument::Super(reference) => {
                format!("? super {}", render_reference(reference, imports))
            }
            TypeArgument::Concrete(reference) => render_reference(reference, imports),
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!("<{rendered}>")
}

pub fn render_type_parameters(parameters: &[TypeParameter], imports: &mut Imports) -> String {
    if parameters.is_empty() {
        return String::new();
    }
    let rendered = parameters
        .iter()
        .map(|parameter| render_type_parameter(parameter, imports))
        .collect::<Vec<_>>()
        .join(", ");
    format!("<{rendered}>")
}

fn render_type_parameter(parameter: &TypeParameter, imports: &mut Imports) -> String {
    let mut bounds = Vec::new();
    if let Some(bound) = &parameter.class_bound {
        bounds.push(render_reference(bound, imports));
    }
    for bound in &parameter.interface_bounds {
        bounds.push(render_reference(bound, imports));
    }
    bounds.retain(|bound| bound != "Object");
    if bounds.is_empty() {
        parameter.name.clone()
    } else {
        format!("{} extends {}", parameter.name, bounds.join(" & "))
    }
}

pub fn render_method_signature(
    signature: &str,
    imports: &mut Imports,
) -> Option<(String, String, String, Vec<String>)> {
    let parsed = jvm_descriptor::parse_method_signature(signature).ok()?;
    let type_parameters = render_type_parameters(&parsed.type_parameters, imports);
    let parameters = parsed
        .parameters
        .iter()
        .map(|parameter| render_java_type(parameter, imports))
        .collect::<Vec<_>>()
        .join(", ");
    let result = match &parsed.result {
        None => "void".to_string(),
        Some(result) => render_java_type(result, imports),
    };
    let throws = parsed
        .throws
        .iter()
        .map(|thrown| match thrown {
            jvm_descriptor::ThrowsSignature::Class(class) => imports.simple(&class.name),
            jvm_descriptor::ThrowsSignature::TypeVar(name) => name.clone(),
        })
        .collect();
    Some((type_parameters, parameters, result, throws))
}

pub fn render_signature_from_class_type(
    class: &jvm_descriptor::ClassTypeSignature,
    imports: &mut Imports,
) -> String {
    let base = imports.simple(&class.name);
    let segment = class.segments.last().expect("class type has a segment");
    format!(
        "{base}{}",
        render_arguments(&segment.type_arguments, imports)
    )
}

pub fn render_method_parameter_types(
    signature: &str,
    imports: &mut Imports,
) -> Option<Vec<String>> {
    let parsed = jvm_descriptor::parse_method_signature(signature).ok()?;
    Some(
        parsed
            .parameters
            .iter()
            .map(|parameter| render_java_type(parameter, imports))
            .collect(),
    )
}

pub fn render_class_signature(signature: &str, imports: &mut Imports) -> Option<String> {
    let parsed = jvm_descriptor::parse_class_signature(signature).ok()?;
    Some(render_type_parameters(&parsed.type_parameters, imports))
}

pub fn primitive(byte: u8) -> String {
    match byte {
        b'Z' => "boolean".into(),
        b'B' => "byte".into(),
        b'C' => "char".into(),
        b'S' => "short".into(),
        b'I' => "int".into(),
        b'J' => "long".into(),
        b'F' => "float".into(),
        b'D' => "double".into(),
        b'V' => "void".into(),
        _ => "Object".into(),
    }
}

pub fn has_type_arguments(java_type: &str) -> bool {
    java_type.contains('<')
}

/// Binary class name to source form.
///
/// `Outer$Inner` is `Outer.Inner`, but a `$` can also be part of the identifier
/// itself -- gson ships `$Gson$Types` and `$Gson$Preconditions`, whose source
/// names contain the dollar signs literally. A name that *starts* with `$` is
/// one of those, so keep every `$` in it.
pub fn source_class_name(binary: &str) -> String {
    let name = binary.replace('/', ".");
    match name.rsplit('.').next() {
        Some(simple) if simple.starts_with('$') => name,
        _ => name.replace('$', "."),
    }
}
