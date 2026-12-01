//! Attribute parsing. Unknown attributes are retained as raw bytes.

use crate::constant_pool::{Constant, ConstantPool};
use crate::{DecodeError, Reader, Result};

#[derive(Debug, Clone)]
pub struct Attribute {
    pub name: String,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct ExceptionHandler {
    pub start_pc: u16,
    pub end_pc: u16,
    pub handler_pc: u16,
    pub catch_type: Option<String>,
}

#[derive(Debug, Clone)]
pub struct LocalVariable {
    pub start_pc: u16,
    pub length: u16,
    pub name: String,
    pub descriptor: String,
    pub signature: Option<String>,
    pub index: u16,
}

#[derive(Debug, Clone)]
pub struct MethodParameters {
    pub parameters: Vec<Option<String>>,
    pub access_flags: Vec<u16>,
}

#[derive(Debug, Clone)]
pub struct Code {
    pub max_stack: u16,
    pub max_locals: u16,
    pub bytes: Vec<u8>,
    pub exception_table: Vec<ExceptionHandler>,
    pub line_numbers: Vec<(u16, u16)>,
    pub local_variables: Vec<LocalVariable>,
    pub attributes: Vec<Attribute>,
}

#[derive(Debug, Clone)]
pub struct InnerClass {
    pub inner_class: String,
    pub outer_class: Option<String>,
    pub inner_name: Option<String>,
    pub access: u16,
}

#[derive(Debug, Clone)]
pub struct RecordComponent {
    pub name: String,
    pub descriptor: String,
    pub signature: Option<String>,
}

pub fn parse_all(reader: &mut Reader<'_>, cp: &ConstantPool) -> Result<Vec<Attribute>> {
    let count = reader.u2()? as usize;
    let mut attributes = Vec::with_capacity(count);
    for _ in 0..count {
        let name = cp.utf8(reader.u2()?)?.to_string();
        let length = reader.u4()? as usize;
        let data = reader.take(length)?.to_vec();
        attributes.push(Attribute { name, data });
    }
    Ok(attributes)
}

fn find<'a>(attributes: &'a [Attribute], name: &str) -> Option<&'a Attribute> {
    attributes.iter().find(|attribute| attribute.name == name)
}

pub fn signature(attributes: &[Attribute], cp: &ConstantPool) -> Result<Option<String>> {
    match find(attributes, "Signature") {
        None => Ok(None),
        Some(attribute) => {
            let mut reader = Reader::new(&attribute.data);
            Ok(Some(cp.utf8(reader.u2()?)?.to_string()))
        }
    }
}

pub fn constant_value(attributes: &[Attribute], cp: &ConstantPool) -> Option<Constant> {
    let attribute = find(attributes, "ConstantValue")?;
    let mut reader = Reader::new(&attribute.data);
    cp.constant(reader.u2().ok()?).or(None)
}

pub fn exceptions(attributes: &[Attribute], cp: &ConstantPool) -> Result<Vec<String>> {
    let Some(attribute) = find(attributes, "Exceptions") else {
        return Ok(Vec::new());
    };
    let mut reader = Reader::new(&attribute.data);
    let count = reader.u2()? as usize;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(cp.class_name(reader.u2()?)?);
    }
    Ok(out)
}

pub fn method_parameters(attributes: &[Attribute], cp: &ConstantPool) -> Option<MethodParameters> {
    let attribute = find(attributes, "MethodParameters")?;
    let mut reader = Reader::new(&attribute.data);
    let count = reader.u1().ok()? as usize;
    let mut parameters = Vec::with_capacity(count);
    let mut access_flags = Vec::with_capacity(count);
    for _ in 0..count {
        let name_index = reader.u2().ok()?;
        parameters.push(if name_index == 0 {
            None
        } else {
            cp.utf8(name_index).ok().map(str::to_string)
        });
        access_flags.push(reader.u2().ok()?);
    }
    Some(MethodParameters {
        parameters,
        access_flags,
    })
}

pub fn code(attributes: &[Attribute], cp: &ConstantPool) -> Result<Option<Code>> {
    let Some(attribute) = find(attributes, "Code") else {
        return Ok(None);
    };
    let mut reader = Reader::new(&attribute.data);
    let max_stack = reader.u2()?;
    let max_locals = reader.u2()?;
    let code_length = reader.u4()? as usize;
    let bytes = reader.take(code_length)?.to_vec();

    let handler_count = reader.u2()? as usize;
    let mut exception_table = Vec::with_capacity(handler_count);
    for _ in 0..handler_count {
        let start_pc = reader.u2()?;
        let end_pc = reader.u2()?;
        let handler_pc = reader.u2()?;
        let catch_type = reader.u2()?;
        exception_table.push(ExceptionHandler {
            start_pc,
            end_pc,
            handler_pc,
            catch_type: if catch_type == 0 {
                None
            } else {
                Some(cp.class_name(catch_type)?)
            },
        });
    }

    let nested = parse_all(&mut reader, cp)?;
    let mut line_numbers = Vec::new();
    let mut local_variables = Vec::new();
    for attribute in &nested {
        match attribute.name.as_str() {
            "LineNumberTable" => {
                let mut sub = Reader::new(&attribute.data);
                let count = sub.u2()? as usize;
                for _ in 0..count {
                    line_numbers.push((sub.u2()?, sub.u2()?));
                }
            }
            "LocalVariableTable" | "LocalVariableTypeTable" => {
                let mut sub = Reader::new(&attribute.data);
                let count = sub.u2()? as usize;
                for _ in 0..count {
                    let start_pc = sub.u2()?;
                    let length = sub.u2()?;
                    let name = cp.utf8(sub.u2()?)?.to_string();
                    let descriptor = cp.utf8(sub.u2()?)?.to_string();
                    let index = sub.u2()?;
                    if attribute.name == "LocalVariableTable" {
                        local_variables.push(LocalVariable {
                            start_pc,
                            length,
                            name,
                            descriptor,
                            signature: None,
                            index,
                        });
                    } else if let Some(variable) = local_variables
                        .iter_mut()
                        .find(|v| v.index == index && v.start_pc == start_pc)
                    {
                        variable.signature = Some(descriptor);
                    }
                }
            }
            _ => {}
        }
    }

    Ok(Some(Code {
        max_stack,
        max_locals,
        bytes,
        exception_table,
        line_numbers,
        local_variables,
        attributes: nested,
    }))
}

pub fn inner_classes(attributes: &[Attribute], cp: &ConstantPool) -> Result<Vec<InnerClass>> {
    let Some(attribute) = find(attributes, "InnerClasses") else {
        return Ok(Vec::new());
    };
    let mut reader = Reader::new(&attribute.data);
    let count = reader.u2()? as usize;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let inner = reader.u2()?;
        let outer = reader.u2()?;
        let name = reader.u2()?;
        let access = reader.u2()?;
        out.push(InnerClass {
            inner_class: cp.class_name(inner)?,
            outer_class: if outer == 0 {
                None
            } else {
                Some(cp.class_name(outer)?)
            },
            inner_name: if name == 0 {
                None
            } else {
                Some(cp.utf8(name)?.to_string())
            },
            access,
        });
    }
    Ok(out)
}

pub fn record_components(attributes: &[Attribute], cp: &ConstantPool) -> Result<Vec<RecordComponent>> {
    let Some(attribute) = find(attributes, "Record") else {
        return Ok(Vec::new());
    };
    let mut reader = Reader::new(&attribute.data);
    let count = reader.u2()? as usize;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let name = cp.utf8(reader.u2()?)?.to_string();
        let descriptor = cp.utf8(reader.u2()?)?.to_string();
        let nested = parse_all(&mut reader, cp)?;
        out.push(RecordComponent {
            name,
            descriptor,
            signature: signature(&nested, cp)?,
        });
    }
    Ok(out)
}

pub fn source_file(attributes: &[Attribute], cp: &ConstantPool) -> Result<Option<String>> {
    let Some(attribute) = find(attributes, "SourceFile") else {
        return Ok(None);
    };
    let mut reader = Reader::new(&attribute.data);
    Ok(Some(cp.utf8(reader.u2()?)?.to_string()))
}

pub fn bootstrap_methods(attributes: &[Attribute]) -> Result<Vec<crate::BootstrapMethod>> {
    let Some(attribute) = find(attributes, "BootstrapMethods") else {
        return Ok(Vec::new());
    };
    let mut reader = Reader::new(&attribute.data);
    let count = reader.u2()? as usize;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let method_ref = reader.u2()?;
        let argument_count = reader.u2()? as usize;
        let mut arguments = Vec::with_capacity(argument_count);
        for _ in 0..argument_count {
            arguments.push(reader.u2()?);
        }
        out.push(crate::BootstrapMethod {
            method_ref,
            arguments,
        });
    }
    Ok(out)
}

#[allow(dead_code)]
fn expect_length(actual: usize, expected: usize) -> Result<()> {
    if actual == expected {
        Ok(())
    } else {
        Err(DecodeError::AttributeLength {
            expected,
            got: actual,
        })
    }
}
