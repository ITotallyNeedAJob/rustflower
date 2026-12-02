//! Debug helper: print the lowered steps and structured node tree for one method.
//!
//! cargo run -p jvm-print --example dump_nodes -- <class-file> <method-name>

use std::fs;

use jvm_codec::{ClassFile, Strictness};
use jvm_ir::LocalInfo;
use jvm_structure::ExceptionRange;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("class file path");
    let wanted = args.next().expect("method name");
    let bytes = fs::read(&path)?;
    let class: ClassFile = jvm_codec::parse(&bytes, Strictness::Lenient)?;
    // Accept `name` or `name(descriptor-prefix)` so overloads can be reached.
    let (wanted_name, wanted_desc) = match wanted.split_once('(') {
        Some((name, rest)) => (name.to_string(), Some(format!("({rest}"))),
        None => (wanted.clone(), None),
    };
    let method = class
        .methods
        .iter()
        .find(|method| {
            method.name == wanted_name
                && wanted_desc
                    .as_ref()
                    .is_none_or(|desc| method.descriptor.starts_with(desc))
        })
        .ok_or("method not found")?
        .clone();
    let Some(code) = &method.code else {
        return Err("method has no code".into());
    };

    let instructions = jvm_ir::decode::decode(&class, &code.bytes)?;
    for (index, insn) in instructions.iter().enumerate() {
        println!(
            "{index:3} @{:<4} op={:<3} target={:?} operands={:?}",
            insn.offset, insn.op, insn.target, insn.operands
        );
    }

    let steps = jvm_ir::lower::lower(&class, &method, &instructions);
    println!("\n--- steps ---");
    for (index, step) in steps.iter().enumerate() {
        println!(
            "{index:3} op={:<3} cond={:?} emitted={:?} stack={:?}",
            step.insn.op, step.cond, step.emitted, step.stack_after
        );
    }

    let local_infos: Vec<LocalInfo> = code
        .local_variables
        .iter()
        .map(|variable| LocalInfo {
            index: variable.index,
            name: variable.name.clone(),
            descriptor: variable.descriptor.clone(),
            signature: variable.signature.clone(),
            start_pc: variable.start_pc,
            length: variable.length,
        })
        .collect();
    let exception_ranges: Vec<ExceptionRange> = code
        .exception_table
        .iter()
        .map(|handler| ExceptionRange {
            start_pc: handler.start_pc,
            end_pc: handler.end_pc,
            handler_pc: handler.handler_pc,
            catch_type: handler.catch_type.clone(),
        })
        .collect();
    let nodes = jvm_structure::structure_with_exceptions(
        &steps,
        &local_infos,
        code.bytes.len() as u16,
        &exception_ranges,
    );
    println!("\n--- nodes ---");
    for node in &nodes {
        println!("{node:#?}");
    }
    Ok(())
}
