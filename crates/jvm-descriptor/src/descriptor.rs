//! Parsing and rendering of JVM field/method descriptors (JVMS 4.3).

use crate::{Result, SignatureError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BaseType {
    Boolean,
    Byte,
    Char,
    Short,
    Int,
    Long,
    Float,
    Double,
}

impl BaseType {
    pub fn from_byte(b: u8) -> Option<Self> {
        Some(match b {
            b'Z' => Self::Boolean,
            b'B' => Self::Byte,
            b'C' => Self::Char,
            b'S' => Self::Short,
            b'I' => Self::Int,
            b'J' => Self::Long,
            b'F' => Self::Float,
            b'D' => Self::Double,
            _ => return None,
        })
    }

    pub fn as_byte(self) -> u8 {
        match self {
            Self::Boolean => b'Z',
            Self::Byte => b'B',
            Self::Char => b'C',
            Self::Short => b'S',
            Self::Int => b'I',
            Self::Long => b'J',
            Self::Float => b'F',
            Self::Double => b'D',
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldType {
    Base(BaseType),
    /// Internal name, e.g. `java/util/List`.
    Object(String),
    Array(Box<FieldType>),
}

impl FieldType {
    pub fn as_descriptor(&self) -> String {
        match self {
            Self::Base(b) => (b.as_byte() as char).to_string(),
            Self::Object(name) => format!("L{name};"),
            Self::Array(inner) => format!("[{}", inner.as_descriptor()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReturnType {
    Void,
    Value(FieldType),
}

impl ReturnType {
    pub fn as_descriptor(&self) -> String {
        match self {
            Self::Void => "V".to_string(),
            Self::Value(t) => t.as_descriptor(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MethodDescriptor {
    pub parameters: Vec<FieldType>,
    pub return_type: ReturnType,
}

impl MethodDescriptor {
    pub fn as_descriptor(&self) -> String {
        let params = self
            .parameters
            .iter()
            .map(FieldType::as_descriptor)
            .collect::<String>();
        format!("({}){}", params, self.return_type.as_descriptor())
    }
}

fn parse_field_type(bytes: &[u8], pos: &mut usize) -> Result<FieldType> {
    let b = *bytes
        .get(*pos)
        .ok_or_else(|| SignatureError::Malformed("unexpected end of descriptor".into()))?;

    if let Some(base) = BaseType::from_byte(b) {
        *pos += 1;
        return Ok(FieldType::Base(base));
    }

    match b {
        b'[' => {
            *pos += 1;
            let inner = parse_field_type(bytes, pos)?;
            Ok(FieldType::Array(Box::new(inner)))
        }
        b'L' => {
            *pos += 1;
            let start = *pos;
            while *pos < bytes.len() && bytes[*pos] != b';' {
                *pos += 1;
            }
            if *pos == bytes.len() {
                return Err(SignatureError::Malformed(
                    "unterminated object type in descriptor".into(),
                ));
            }
            let raw = &bytes[start..*pos];
            if raw.is_empty()
                || raw.iter().any(|b| matches!(b, b'.' | b'[' | b'<' | b'>' | b':'))
            {
                return Err(SignatureError::Malformed(
                    "invalid internal class name in descriptor".into(),
                ));
            }
            let name = std::str::from_utf8(raw)
                .map_err(|_| SignatureError::Malformed("non-UTF-8 class name".into()))?;
            *pos += 1;
            Ok(FieldType::Object(name.to_string()))
        }
        _ => Err(SignatureError::Malformed(format!(
            "invalid descriptor character '{}'",
            b as char
        ))),
    }
}

pub fn parse_field_descriptor(input: &str) -> Result<FieldType> {
    let bytes = input.as_bytes();
    let mut pos = 0;
    let parsed = parse_field_type(bytes, &mut pos)?;
    if pos != bytes.len() {
        return Err(SignatureError::Malformed(
            "trailing characters in field descriptor".into(),
        ));
    }
    Ok(parsed)
}

pub fn parse_method_descriptor(input: &str) -> Result<MethodDescriptor> {
    let bytes = input.as_bytes();
    if bytes.first() != Some(&b'(') {
        return Err(SignatureError::Malformed(
            "method descriptor must start with '('".into(),
        ));
    }
    let mut pos = 1;
    let mut parameters = Vec::new();
    while bytes.get(pos) != Some(&b')') {
        if pos >= bytes.len() {
            return Err(SignatureError::Malformed(
                "unterminated method parameter list".into(),
            ));
        }
        parameters.push(parse_field_type(bytes, &mut pos)?);
    }
    pos += 1;

    let return_type = match bytes.get(pos) {
        Some(b'V') => {
            pos += 1;
            ReturnType::Void
        }
        Some(_) => ReturnType::Value(parse_field_type(bytes, &mut pos)?),
        None => {
            return Err(SignatureError::Malformed(
                "missing method return type".into(),
            ))
        }
    };

    if pos != bytes.len() {
        return Err(SignatureError::Malformed(
            "trailing characters in method descriptor".into(),
        ));
    }

    Ok(MethodDescriptor {
        parameters,
        return_type,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nested_generic_descriptor() {
        let d = parse_method_descriptor("(Ljava/util/List;[Ljava/lang/String;I)V").unwrap();
        assert_eq!(d.parameters.len(), 3);
        assert_eq!(d.as_descriptor(), "(Ljava/util/List;[Ljava/lang/String;I)V");
    }

    #[test]
    fn rejects_void_parameter() {
        assert!(parse_method_descriptor("(V)V").is_err());
    }
}
