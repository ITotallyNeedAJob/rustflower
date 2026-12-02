//! Constant pool parsing and resolution.

use crate::{DecodeError, Reader, Result, decode_mutf8};

#[derive(Debug, Clone)]
pub enum CpEntry {
    Utf8(String),
    Integer(i32),
    Float(f32),
    Long(i64),
    Double(f64),
    Class(u16),
    String(u16),
    Fieldref(u16, u16),
    Methodref(u16, u16),
    InterfaceMethodref(u16, u16),
    NameAndType(u16, u16),
    MethodHandle(u8, u16),
    MethodType(u16),
    Dynamic(u16, u16),
    InvokeDynamic(u16, u16),
    Module(u16),
    Package(u16),
    /// Second slot of a long/double, or index zero.
    Placeholder,
}

#[derive(Debug, Clone)]
pub struct ConstantPool {
    entries: Vec<Option<CpEntry>>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Constant {
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    String(String),
}

pub fn parse(reader: &mut Reader<'_>) -> Result<ConstantPool> {
    let count = reader.u2()? as usize;
    let mut entries: Vec<Option<CpEntry>> = Vec::with_capacity(count);
    entries.push(None);

    while entries.len() < count {
        let tag = reader.u1()?;
        let (entry, wide) = match tag {
            1 => {
                let length = reader.u2()? as usize;
                let bytes = reader.take(length)?;
                (CpEntry::Utf8(decode_mutf8(bytes)?), false)
            }
            3 => (CpEntry::Integer(reader.u4()? as i32), false),
            4 => (CpEntry::Float(f32::from_bits(reader.u4()?)), false),
            5 => {
                let value = i64::from_be_bytes(reader.take(8)?.try_into().unwrap());
                (CpEntry::Long(value), true)
            }
            6 => {
                let value = f64::from_bits(u64::from_be_bytes(reader.take(8)?.try_into().unwrap()));
                (CpEntry::Double(value), true)
            }
            7 => (CpEntry::Class(reader.u2()?), false),
            8 => (CpEntry::String(reader.u2()?), false),
            9 => (CpEntry::Fieldref(reader.u2()?, reader.u2()?), false),
            10 => (CpEntry::Methodref(reader.u2()?, reader.u2()?), false),
            11 => (CpEntry::InterfaceMethodref(reader.u2()?, reader.u2()?), false),
            12 => (CpEntry::NameAndType(reader.u2()?, reader.u2()?), false),
            15 => (CpEntry::MethodHandle(reader.u1()?, reader.u2()?), false),
            16 => (CpEntry::MethodType(reader.u2()?), false),
            17 => (CpEntry::Dynamic(reader.u2()?, reader.u2()?), false),
            18 => (CpEntry::InvokeDynamic(reader.u2()?, reader.u2()?), false),
            19 => (CpEntry::Module(reader.u2()?), false),
            20 => (CpEntry::Package(reader.u2()?), false),
            _ => return Err(DecodeError::InvalidTag(tag, entries.len() as u16)),
        };
        entries.push(Some(entry));
        if wide {
            entries.push(Some(CpEntry::Placeholder));
        }
    }

    Ok(ConstantPool { entries })
}

impl ConstantPool {
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.len() <= 1
    }

    pub fn get(&self, index: u16) -> Result<&CpEntry> {
        self.entries
            .get(index as usize)
            .and_then(Option::as_ref)
            .ok_or(DecodeError::BadIndex(index))
    }

    pub fn utf8(&self, index: u16) -> Result<&str> {
        match self.get(index)? {
            CpEntry::Utf8(value) => Ok(value),
            _ => Err(DecodeError::Other(format!(
                "constant pool entry {index} is not Utf8"
            ))),
        }
    }

    pub fn class_name(&self, index: u16) -> Result<String> {
        match self.get(index)? {
            CpEntry::Class(name_index) => Ok(self.utf8(*name_index)?.to_string()),
            _ => Err(DecodeError::Other(format!(
                "constant pool entry {index} is not a Class"
            ))),
        }
    }

    pub fn name_and_type(&self, index: u16) -> Result<(String, String)> {
        match self.get(index)? {
            CpEntry::NameAndType(name, descriptor) => Ok((
                self.utf8(*name)?.to_string(),
                self.utf8(*descriptor)?.to_string(),
            )),
            _ => Err(DecodeError::Other(format!(
                "constant pool entry {index} is not a NameAndType"
            ))),
        }
    }

    /// Resolves Fieldref/Methodref/InterfaceMethodref to (owner, name, descriptor).
    pub fn member_ref(&self, index: u16) -> Result<(String, String, String)> {
        match self.get(index)? {
            CpEntry::Fieldref(class, nat)
            | CpEntry::Methodref(class, nat)
            | CpEntry::InterfaceMethodref(class, nat) => {
                let owner = self.class_name(*class)?;
                let (name, descriptor) = self.name_and_type(*nat)?;
                Ok((owner, name, descriptor))
            }
            _ => Err(DecodeError::Other(format!(
                "constant pool entry {index} is not a member reference"
            ))),
        }
    }

    pub fn invoke_dynamic(&self, index: u16) -> Result<(u16, String, String)> {
        match self.get(index)? {
            CpEntry::InvokeDynamic(bootstrap, nat) => {
                let (name, descriptor) = self.name_and_type(*nat)?;
                Ok((*bootstrap, name, descriptor))
            }
            _ => Err(DecodeError::Other(format!(
                "constant pool entry {index} is not InvokeDynamic"
            ))),
        }
    }

    pub fn constant(&self, index: u16) -> Option<Constant> {
        match self.get(index).ok()? {
            CpEntry::Integer(value) => Some(Constant::Int(*value)),
            CpEntry::Float(value) => Some(Constant::Float(*value)),
            CpEntry::Long(value) => Some(Constant::Long(*value)),
            CpEntry::Double(value) => Some(Constant::Double(*value)),
            CpEntry::String(value) => Some(Constant::String(self.utf8(*value).ok()?.to_string())),
            _ => None,
        }
    }
}
