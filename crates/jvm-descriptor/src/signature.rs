//! Strict parser for JVMS 4.7.9 generic signatures.
//!
//! Unlike lenient hand-rolled parsers, this rejects unbalanced `<`/`>`,
//! empty identifiers, and trailing garbage instead of guessing. Every error
//! carries the byte offset so the sanitizer can report exactly what was wrong.

use crate::descriptor::BaseType;
use crate::{Result, SignatureError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeParameter {
    pub name: String,
    pub class_bound: Option<ReferenceTypeSignature>,
    pub interface_bounds: Vec<ReferenceTypeSignature>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimpleClassTypeSignature {
    pub name: String,
    pub type_arguments: Vec<TypeArgument>,
    pub is_inner: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassTypeSignature {
    /// Full internal name, with `$` joining inner-class segments.
    pub name: String,
    pub segments: Vec<SimpleClassTypeSignature>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeArgument {
    Unbounded,
    Extends(ReferenceTypeSignature),
    Super(ReferenceTypeSignature),
    Concrete(ReferenceTypeSignature),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReferenceTypeSignature {
    Class(ClassTypeSignature),
    TypeVar(String),
    Array(Box<JavaTypeSignature>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JavaTypeSignature {
    Base(BaseType),
    Reference(ReferenceTypeSignature),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThrowsSignature {
    Class(ClassTypeSignature),
    TypeVar(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassSignature {
    pub type_parameters: Vec<TypeParameter>,
    pub superclass: ClassTypeSignature,
    pub interfaces: Vec<ClassTypeSignature>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MethodSignature {
    pub type_parameters: Vec<TypeParameter>,
    pub parameters: Vec<JavaTypeSignature>,
    /// `None` means `V` (void).
    pub result: Option<JavaTypeSignature>,
    pub throws: Vec<ThrowsSignature>,
}

pub type FieldSignature = ReferenceTypeSignature;

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn expect(&mut self, expected: u8, what: &str) -> Result<()> {
        if self.peek() == Some(expected) {
            self.pos += 1;
            Ok(())
        } else {
            let found = self
                .peek()
                .map(|b| (b as char).to_string())
                .unwrap_or_else(|| "<eof>".to_string());
            Err(SignatureError::Malformed(format!(
                "at offset {}: expected {} ('{}'), found '{}'",
                self.pos, what, expected as char, found
            )))
        }
    }

    fn fail<T>(&self, what: &str) -> Result<T> {
        Err(SignatureError::Malformed(format!(
            "at offset {}: {}{}",
            self.pos,
            what,
            self.peek()
                .map(|b| format!(", found '{}'", b as char))
                .unwrap_or_else(|| ", found <eof>".to_string())
        )))
    }

    fn finish(&self) -> Result<()> {
        if self.pos == self.bytes.len() {
            Ok(())
        } else {
            Err(SignatureError::Malformed(format!(
                "at offset {}: trailing characters in signature",
                self.pos
            )))
        }
    }
}

/// Identifiers may not contain `. ; [ / < > :` (JVMS 4.2.2).
fn identifier(cursor: &mut Cursor<'_>) -> Result<String> {
    let start = cursor.pos;
    while let Some(b) = cursor.peek() {
        if matches!(b, b'.' | b';' | b'[' | b'/' | b'<' | b'>' | b':') {
            break;
        }
        cursor.pos += 1;
    }
    if cursor.pos == start {
        return cursor.fail("empty identifier");
    }
    let raw = &cursor.bytes[start..cursor.pos];
    std::str::from_utf8(raw)
        .map(str::to_string)
        .map_err(|_| SignatureError::Malformed("non-UTF-8 identifier".into()))
}

fn parse_type_parameter(cursor: &mut Cursor<'_>) -> Result<TypeParameter> {
    let name = identifier(cursor)?;
    cursor.expect(b':', "':' after type parameter name")?;

    let class_bound = if matches!(cursor.peek(), Some(b':') | Some(b'>')) {
        None
    } else {
        Some(parse_reference_type(cursor)?)
    };

    let mut interface_bounds = Vec::new();
    while cursor.peek() == Some(b':') {
        cursor.pos += 1;
        interface_bounds.push(parse_reference_type(cursor)?);
    }

    Ok(TypeParameter {
        name,
        class_bound,
        interface_bounds,
    })
}

fn parse_type_parameters(cursor: &mut Cursor<'_>) -> Result<Vec<TypeParameter>> {
    if cursor.peek() != Some(b'<') {
        return Ok(Vec::new());
    }
    cursor.pos += 1;
    let mut parameters = Vec::new();
    loop {
        if cursor.peek() == Some(b'>') {
            return cursor.fail("empty type parameter section");
        }
        parameters.push(parse_type_parameter(cursor)?);
        if cursor.peek() == Some(b'>') {
            cursor.pos += 1;
            return Ok(parameters);
        }
    }
}

fn parse_type_arguments(cursor: &mut Cursor<'_>) -> Result<Vec<TypeArgument>> {
    if cursor.peek() != Some(b'<') {
        return Ok(Vec::new());
    }
    cursor.pos += 1;
    let mut arguments = Vec::new();
    loop {
        let argument = match cursor.peek() {
            Some(b'*') => {
                cursor.pos += 1;
                TypeArgument::Unbounded
            }
            Some(b'+') => {
                cursor.pos += 1;
                TypeArgument::Extends(parse_reference_type(cursor)?)
            }
            Some(b'-') => {
                cursor.pos += 1;
                TypeArgument::Super(parse_reference_type(cursor)?)
           
            }
            _ => TypeArgument::Concrete(parse_reference_type(cursor)?),
        };
        arguments.push(argument);
        if cursor.peek() == Some(b'>') {
            cursor.pos += 1;
            return Ok(arguments);
        }
    }
}

fn parse_class_type(cursor: &mut Cursor<'_>) -> Result<ClassTypeSignature> {
    cursor.expect(b'L', "class type signature")?;

    let mut path = Vec::new();
    path.push(identifier(cursor)?);
    while cursor.peek() == Some(b'/') {
        cursor.pos += 1;
        path.push(identifier(cursor)?);
    }

    let simple_name = path.pop().expect("at least one identifier was parsed");
    let mut segments = vec![SimpleClassTypeSignature {
        name: simple_name,
        type_arguments: parse_type_arguments(cursor)?,
        is_inner: false,
    }];

    while cursor.peek() == Some(b'.') {
        cursor.pos += 1;
        let name = identifier(cursor)?;
        let type_arguments = parse_type_arguments(cursor)?;
        segments.push(SimpleClassTypeSignature {
            name,
            type_arguments,
            is_inner: true,
        });
    }

    cursor.expect(b';', "';' after class type signature")?;

    let mut name = path.join("/");
    if !name.is_empty() {
        name.push('/');
    }
    name.push_str(
        &segments
            .iter()
            .map(|segment| segment.name.as_str())
            .collect::<Vec<_>>()
            .join("$"),
    );

    Ok(ClassTypeSignature { name, segments })
}

fn parse_reference_type(cursor: &mut Cursor<'_>) -> Result<ReferenceTypeSignature> {
    match cursor.peek() {
        Some(b'L') => Ok(ReferenceTypeSignature::Class(parse_class_type(cursor)?)),
        Some(b'T') => {
            cursor.pos += 1;
            let name = identifier(cursor)?;
            cursor.expect(b';', "';' after type variable signature")?;
            Ok(ReferenceTypeSignature::TypeVar(name))
        }
        Some(b'[') => {
            cursor.pos += 1;
            Ok(ReferenceTypeSignature::Array(Box::new(parse_java_type(
                cursor,
            )?)))
        }
        _ => cursor.fail("expected a reference type signature"),
    }
}

fn parse_java_type(cursor: &mut Cursor<'_>) -> Result<JavaTypeSignature> {
    match cursor.peek() {
        Some(b'L' | b'T' | b'[') => {
            Ok(JavaTypeSignature::Reference(parse_reference_type(cursor)?))
        }
        Some(b) => match BaseType::from_byte(b) {
            Some(base) => {
                cursor.pos += 1;
                Ok(JavaTypeSignature::Base(base))
            }
            None => cursor.fail("expected a Java type signature"),
        },
        None => cursor.fail("expected a Java type signature"),
    }
}

fn parse_throws_signature(cursor: &mut Cursor<'_>) -> Result<ThrowsSignature> {
    match cursor.peek() {
        Some(b'T') => {
            cursor.pos += 1;
            let name = identifier(cursor)?;
            cursor.expect(b';', "';' after thrown type variable")?;
            Ok(ThrowsSignature::TypeVar(name))
        }
        Some(b'L') => Ok(ThrowsSignature::Class(parse_class_type(cursor)?)),
        _ => cursor.fail("expected '^' target"),
    }
}

pub fn parse_class_signature(input: &str) -> Result<ClassSignature> {
    let mut cursor = Cursor::new(input);
    let type_parameters = parse_type_parameters(&mut cursor)?;
    let superclass = parse_class_type(&mut cursor)?;
    let mut interfaces = Vec::new();
    while cursor.peek() == Some(b'L') {
        interfaces.push(parse_class_type(&mut cursor)?);
    }
    cursor.finish()?;
    Ok(ClassSignature {
        type_parameters,
        superclass,
        interfaces,
    })
}

pub fn parse_method_signature(input: &str) -> Result<MethodSignature> {
    let mut cursor = Cursor::new(input);
    let type_parameters = parse_type_parameters(&mut cursor)?;
    cursor.expect(b'(', "method signature parameter list")?;
    let mut parameters = Vec::new();
    while cursor.peek() != Some(b')') {
        parameters.push(parse_java_type(&mut cursor)?);
    }
    cursor.pos += 1;

    let result = if cursor.peek() == Some(b'V') {
        cursor.pos += 1;
        None
    } else {
        Some(parse_java_type(&mut cursor)?)
    };

    let mut throws = Vec::new();
    while cursor.peek() == Some(b'^') {
        cursor.pos += 1;
        throws.push(parse_throws_signature(&mut cursor)?);
    }

    cursor.finish()?;
    Ok(MethodSignature {
        type_parameters,
        parameters,
        result,
        throws,
    })
}

pub fn parse_field_signature(input: &str) -> Result<FieldSignature> {
    let mut cursor = Cursor::new(input);
    let parsed = parse_reference_type(&mut cursor)?;
    cursor.finish()?;
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bounded_type_parameters() {
        let sig = parse_class_signature(
            "<T:Ljava/lang/Comparable<TT;>;:Ljava/io/Serializable;>Ljava/lang/Object;",
        )
        .unwrap();
        assert_eq!(sig.type_parameters.len(), 1);
        assert_eq!(sig.type_parameters[0].name, "T");
        assert_eq!(sig.type_parameters[0].interface_bounds.len(), 1);
    }

    #[test]
    fn parses_nested_wildcards() {
        let sig = parse_field_signature("Ljava/util/Map<Ljava/lang/String;Ljava/util/List<+TT;>;>;")
            .unwrap();
        match sig {
            ReferenceTypeSignature::Class(class) => {
                assert_eq!(class.name, "java/util/Map");
                assert_eq!(class.segments[0].type_arguments.len(), 2);
            }
            _ => panic!("expected class type"),
        }
    }

    #[test]
    fn parses_inner_class_suffix() {
        let sig = parse_field_signature("Ljava/util/Map<TK;TV;>.Entry<TK;TV;>;").unwrap();
        match sig {
            ReferenceTypeSignature::Class(class) => {
                assert_eq!(class.name, "java/util/Map$Entry");
                assert_eq!(class.segments.len(), 2);
                assert!(class.segments[1].is_inner);
            }
            _ => panic!("expected class type"),
        }
    }

    #[test]
    fn rejects_unbalanced_angle_brackets() {
        assert!(parse_field_signature("Ljava/util/List<Ljava/lang/String;").is_err());
    }

    #[test]
    fn rejects_trailing_garbage() {
        assert!(parse_field_signature("Ljava/lang/String; junk").is_err());
    }

    #[test]
    fn parses_generic_method() {
        let sig = parse_method_signature(
            "<R:TT;>(Ljava/util/List<TR;>;TT;)Ljava/util/Map<Ljava/lang/String;TR;>;^Ljava/io/IOException;",
        )
        .unwrap();
        assert_eq!(sig.parameters.len(), 2);
        assert_eq!(sig.throws.len(), 1);
    }
}
