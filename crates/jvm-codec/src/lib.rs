//! Strict, panic-free Java class file reader (JVMS chapter 4).
//!
//! Keeps raw constant-pool indices where useful so the decompiler can resolve
//! them lazily, and parses every attribute we need for source reconstruction.

pub mod attributes;
pub mod constant_pool;

pub use attributes::{
    Attribute, Code, ExceptionHandler, InnerClass, LocalVariable, MethodParameters, RecordComponent,
};
pub use constant_pool::{Constant, ConstantPool, CpEntry};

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
    #[error("bad constant pool index {0}")]
    BadIndex(u16),
    #[error("{0}")]
    Other(String),
}

pub type Result<T> = std::result::Result<T, DecodeError>;

/// Whether a malformed structure is fatal or merely recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Strictness {
    Strict,
    Lenient,
}

#[derive(Debug, Clone)]
pub struct ClassFile {
    pub minor: u16,
    pub major: u16,
    pub constant_pool: ConstantPool,
    pub access: u16,
    pub signature: Option<String>,
    pub this_class: String,
    pub super_class: Option<String>,
    pub interfaces: Vec<String>,
    pub fields: Vec<FieldInfo>,
    pub methods: Vec<MethodInfo>,
    pub attributes: Vec<Attribute>,
    pub inner_classes: Vec<InnerClass>,
    pub record_components: Vec<RecordComponent>,
    pub source_file: Option<String>,
    pub bootstrap_methods: Vec<BootstrapMethod>,
}

#[derive(Debug, Clone)]
pub struct BootstrapMethod {
    pub method_ref: u16,
    pub arguments: Vec<u16>,
}

#[derive(Debug, Clone)]
pub struct FieldInfo {
    pub access: u16,
    pub name: String,
    pub descriptor: String,
    pub signature: Option<String>,
    pub constant_value: Option<constant_pool::Constant>,
    pub synthetic: bool,
    pub deprecated: bool,
}

#[derive(Debug, Clone)]
pub struct MethodInfo {
    pub access: u16,
    pub name: String,
    pub descriptor: String,
    pub signature: Option<String>,
    pub code: Option<Code>,
    pub exceptions: Vec<String>,
    pub parameters: Option<MethodParameters>,
    pub synthetic: bool,
    pub deprecated: bool,
}

#[derive(Debug, Clone)]
pub struct Reader<'a> {
    pub data: &'a [u8],
    pub pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    pub fn u1(&mut self) -> Result<u8> {
        let b = *self
            .data
            .get(self.pos)
            .ok_or(DecodeError::UnexpectedEof(self.pos))?;
        self.pos += 1;
        Ok(b)
    }

    pub fn u2(&mut self) -> Result<u16> {
        Ok(u16::from_be_bytes([self.u1()?, self.u1()?]))
    }

    pub fn u4(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes([
            self.u1()?,
            self.u1()?,
            self.u1()?,
            self.u1()?,
        ]))
    }

    pub fn take(&mut self, count: usize) -> Result<&'a [u8]> {
        let end = self
            .pos
            .checked_add(count)
            .ok_or(DecodeError::UnexpectedEof(self.pos))?;
        let slice = self
            .data
            .get(self.pos..end)
            .ok_or(DecodeError::UnexpectedEof(self.pos))?;
        self.pos = end;
        Ok(slice)
    }

    pub fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    pub fn skip(&mut self, count: usize) -> Result<()> {
        self.take(count).map(|_| ())
    }
}

pub fn decode_mutf8(bytes: &[u8]) -> Result<String> {
    let mut out = String::new();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == 0 {
            return Err(DecodeError::InvalidUtf8(i));
        }
        if b < 0x80 {
            out.push(b as char);
            i += 1;
        } else if b & 0xE0 == 0xC0 {
            let b2 = *bytes
                .get(i + 1)
                .ok_or(DecodeError::InvalidUtf8(i))?;
            if b2 & 0xC0 != 0x80 {
                return Err(DecodeError::InvalidUtf8(i));
            }
            out.push(char::from_u32(((b & 0x1F) as u32) << 6 | (b2 & 0x3F) as u32).ok_or(DecodeError::InvalidUtf8(i))?);
            i += 2;
        } else if b & 0xF0 == 0xE0 {
            let b2 = *bytes.get(i + 1).ok_or(DecodeError::InvalidUtf8(i))?;
            let b3 = *bytes.get(i + 2).ok_or(DecodeError::InvalidUtf8(i))?;
            if b2 & 0xC0 != 0x80 || b3 & 0xC0 != 0x80 {
                return Err(DecodeError::InvalidUtf8(i));
            }
            let mut code = ((b & 0x0F) as u32) << 12
                | ((b2 & 0x3F) as u32) << 6
                | (b3 & 0x3F) as u32;
            if (0xD800..=0xDBFF).contains(&code) {
                let b4 = *bytes.get(i + 3).ok_or(DecodeError::InvalidUtf8(i))?;
                let b5 = *bytes.get(i + 4).ok_or(DecodeError::InvalidUtf8(i))?;
                if b4 != 0xED || b5 & 0xF0 != 0xB0 {
                    return Err(DecodeError::InvalidUtf8(i));
                }
                let b6 = *bytes.get(i + 5).ok_or(DecodeError::InvalidUtf8(i))?;
                let low = 0xDC00 | (((b5 & 0x3F) as u32) << 6) | (b6 & 0x3F) as u32;
                code = 0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00);
                i += 6;
            } else {
                i += 3;
            }
            out.push(char::from_u32(code).ok_or(DecodeError::InvalidUtf8(i))?);
        } else {
            return Err(DecodeError::InvalidUtf8(i));
        }
    }
    Ok(out)
}

pub fn parse(data: &[u8], _strictness: Strictness) -> Result<ClassFile> {
    let mut reader = Reader::new(data);
    if reader.u4()? != 0xCAFEBABE {
        return Err(DecodeError::Other("not a class file (bad magic)".into()));
    }
    let minor = reader.u2()?;
    let major = reader.u2()?;
    let constant_pool = constant_pool::parse(&mut reader)?;
    let access = reader.u2()?;
    let this_class = constant_pool.class_name(reader.u2()?)?;
    let super_index = reader.u2()?;
    let super_class = if super_index == 0 {
        None
    } else {
        Some(constant_pool.class_name(super_index)?)
    };

    let interface_count = reader.u2()? as usize;
    let mut interfaces = Vec::with_capacity(interface_count);
    for _ in 0..interface_count {
        interfaces.push(constant_pool.class_name(reader.u2()?)?);
    }

    let field_count = reader.u2()? as usize;
    let mut fields = Vec::with_capacity(field_count);
    for _ in 0..field_count {
        let access = reader.u2()?;
        let name = constant_pool.utf8(reader.u2()?)?.to_string();
        let descriptor = constant_pool.utf8(reader.u2()?)?.to_string();
        let attrs = attributes::parse_all(&mut reader, &constant_pool)?;
        fields.push(FieldInfo {
            access,
            name,
            descriptor,
            signature: attributes::signature(&attrs, &constant_pool)?,
            constant_value: attributes::constant_value(&attrs, &constant_pool),
            synthetic: access & 0x1000 != 0,
            deprecated: attrs.iter().any(|attribute| attribute.name == "Deprecated"),
        });
    }

    let method_count = reader.u2()? as usize;
    let mut methods = Vec::with_capacity(method_count);
    for _ in 0..method_count {
        let access = reader.u2()?;
        let name = constant_pool.utf8(reader.u2()?)?.to_string();
        let descriptor = constant_pool.utf8(reader.u2()?)?.to_string();
        let attrs = attributes::parse_all(&mut reader, &constant_pool)?;
        methods.push(MethodInfo {
            access,
            name,
            descriptor,
            signature: attributes::signature(&attrs, &constant_pool)?,
            code: attributes::code(&attrs, &constant_pool)?,
            exceptions: attributes::exceptions(&attrs, &constant_pool)?,
            parameters: attributes::method_parameters(&attrs, &constant_pool),
            synthetic: access & 0x1000 != 0,
            deprecated: attrs.iter().any(|attribute| attribute.name == "Deprecated"),
        });
    }

    let attributes = attributes::parse_all(&mut reader, &constant_pool)?;
    let class_signature = attributes::signature(&attributes, &constant_pool)?;
    let inner_classes = attributes::inner_classes(&attributes, &constant_pool)?;
    let record_components = attributes::record_components(&attributes, &constant_pool)?;
    let source_file = attributes::source_file(&attributes, &constant_pool)?;
    let bootstrap_methods = attributes::bootstrap_methods(&attributes)?;

    Ok(ClassFile {
        minor,
        major,
        constant_pool,
        access,
        signature: class_signature,
        this_class,
        super_class,
        interfaces,
        fields,
        methods,
        attributes,
        inner_classes,
        record_components,
        source_file,
        bootstrap_methods,
    })
}

impl ClassFile {
    pub fn is_interface(&self) -> bool {
        self.access & 0x0200 != 0
    }
    pub fn is_enum(&self) -> bool {
        self.access & 0x4000 != 0
    }
    pub fn is_record(&self) -> bool {
        self.attributes.iter().any(|attribute| attribute.name == "Record")
    }
    pub fn is_annotation(&self) -> bool {
        self.access & 0x2000 != 0
    }
    pub fn is_synthetic(&self) -> bool {
        self.access & 0x1000 != 0
    }
}
