//! Stack-based lowering from bytecode to expression/statement IR.
//!
//! Javac emits stack-empty basic-block boundaries, so a linear abstract stack
//! is enough for ordinary (unobfuscated) code. Branch conditions are attached
//! to their instruction for the structuring pass.

use jvm_codec::{ClassFile, Constant, CpEntry, MethodInfo};

use crate::decode::Insn;
use crate::expr::*;
use std::collections::{HashMap, HashSet};

const STATIC: u16 = 0x0008;

#[derive(Clone)]
pub struct Step {
    pub insn: Insn,
    pub cond: Option<Expr>,
    pub emitted: Vec<Stmt>,
    /// Operand consumed by a tableswitch/lookupswitch.
    pub key: Option<Expr>,
    /// Abstract stack after this instruction; used to recover ternaries.
    pub stack_after: Vec<Expr>,
}

fn field_type_at(bytes: &[u8], pos: &mut usize) -> char {
    let mut c = bytes.get(*pos).copied().unwrap_or(b'L') as char;
    while c == '[' {
        *pos += 1;
        c = bytes.get(*pos).copied().unwrap_or(b'L') as char;
    }
    if c == 'L' {
        while bytes.get(*pos).is_some_and(|b| *b != b';') {
            *pos += 1;
        }
        if *pos < bytes.len() {
            *pos += 1;
        }
    } else {
        *pos += 1;
    }
    c
}

fn method_signature_parts(descriptor: &str) -> (Vec<char>, bool) {
    let bytes = descriptor.as_bytes();
    let mut pos = 1;
    let mut parameters = Vec::new();
    while pos < bytes.len() && bytes[pos] != b')' {
        parameters.push(field_type_at(bytes, &mut pos));
    }
    let has_return = bytes.get(pos + 1).is_some_and(|b| *b != b'V');
    (parameters, has_return)
}

fn local_index(insn: &Insn) -> u16 {
    let op = insn.op;
    if (21..=25).contains(&op) || (54..=58).contains(&op) {
        insn.operands.first().copied().unwrap_or(0) as u16
    } else if (26..=29).contains(&op) {
        op as u16 - 26
    } else if (30..=33).contains(&op) {
        op as u16 - 30
    } else if (34..=37).contains(&op) {
        op as u16 - 34
    } else if (38..=41).contains(&op) {
        op as u16 - 38
    } else if (42..=45).contains(&op) {
        op as u16 - 42
    } else if (59..=62).contains(&op) {
        op as u16 - 59
    } else if (63..=66).contains(&op) {
        op as u16 - 63
    } else if (67..=70).contains(&op) {
        op as u16 - 67
    } else if (71..=74).contains(&op) {
        op as u16 - 71
    } else if (75..=78).contains(&op) {
        op as u16 - 75
    } else {
        0
    }
}

fn bin_op(op: u8) -> Option<BinOp> {
    Some(match op {
        96 | 97 | 98 | 99 => BinOp::Add,
        100 | 101 | 102 | 103 => BinOp::Sub,
        104 | 105 | 106 | 107 => BinOp::Mul,
        108 | 109 | 110 | 111 => BinOp::Div,
        112 | 113 | 114 | 115 => BinOp::Rem,
        120 | 121 => BinOp::Shl,
        122 | 123 => BinOp::Shr,
        124 | 125 => BinOp::UShr,
        126 | 127 => BinOp::And,
        128 | 129 => BinOp::Or,
        130 | 131 => BinOp::Xor,
        _ => return None,
    })
}

fn cast_type(op: u8) -> Option<&'static str> {
    Some(match op {
        133 => "long",
        134 => "float",
        135 => "double",
        136 => "int",
        137 => "float",
        138 => "double",
        139 => "int",
        140 => "long",
        141 => "double",
        142 => "int",
        143 => "long",
        144 => "float",
        145 => "byte",
        146 => "char",
        147 => "short",
        _ => return None,
    })
}

/// Fold the integer/null guard shapes that control-flow obfuscators leave
/// behind. This is deliberately local and type-preserving: it never evaluates
/// user code, division by zero, or operations involving non-literals.
fn make_bin(operator: BinOp, left: Expr, right: Expr) -> Expr {
    if let (Expr::Const(Const::Int(a)), Expr::Const(Const::Int(b))) = (&left, &right) {
        let value = match operator {
            BinOp::Add => Some(a.wrapping_add(*b)),
            BinOp::Sub => Some(a.wrapping_sub(*b)),
            BinOp::Mul => Some(a.wrapping_mul(*b)),
            BinOp::Div if *b != 0 => Some(a.wrapping_div(*b)),
            BinOp::Rem if *b != 0 => Some(a.wrapping_rem(*b)),
            BinOp::Shl => Some(a.wrapping_shl(*b as u32)),
            BinOp::Shr => Some(a.wrapping_shr(*b as u32)),
            BinOp::UShr => Some(((*a as u32).wrapping_shr(*b as u32)) as i32),
            BinOp::And => Some(a & b),
            BinOp::Or => Some(a | b),
            BinOp::Xor => Some(a ^ b),
            _ => None,
        };
        if let Some(value) = value {
            return Expr::Const(Const::Int(value));
        }
    }
    Expr::Bin(operator, Box::new(left), Box::new(right))
}

fn make_cmp(operator: CmpOp, left: Expr, right: Expr, reference: bool) -> Expr {
    let value = match (&left, &right) {
        (Expr::Const(Const::Int(a)), Expr::Const(Const::Int(b))) if !reference => {
            Some(match operator {
                CmpOp::Eq => a == b,
                CmpOp::Ne => a != b,
                CmpOp::Lt => a < b,
                CmpOp::Ge => a >= b,
                CmpOp::Gt => a > b,
                CmpOp::Le => a <= b,
            })
        }
        (Expr::Const(Const::Bool(a)), Expr::Const(Const::Bool(b))) if !reference => {
            let a = *a as i32;
            let b = *b as i32;
            Some(match operator {
                CmpOp::Eq => a == b,
                CmpOp::Ne => a != b,
                CmpOp::Lt => a < b,
                CmpOp::Ge => a >= b,
                CmpOp::Gt => a > b,
                CmpOp::Le => a <= b,
            })
        }
        (Expr::Const(Const::Null), Expr::Const(Const::Null)) if reference => {
            Some(matches!(operator, CmpOp::Eq))
        }
        _ => None,
    };
    if let Some(value) = value {
        return Expr::Const(Const::Bool(value));
    }
    Expr::Cmp {
        op: operator,
        left: Box::new(left),
        right: Box::new(right),
        reference,
    }
}

fn array_store_descriptor(op: u8) -> &'static str {
    // 83 is `aastore` (reference), so the primitive stores start at 84.
    // Treating 83 as a byte store and 84 as a char store silently corrupts
    // every reference array write and every boolean[]/char[] write.
    match op {
        79 => "I",
        80 => "J",
        81 => "F",
        82 => "D",
        84 => "B",
        85 => "C",
        86 => "S",
        _ => "Ljava/lang/Object;",
    }
}

fn array_load_descriptor(op: u8) -> &'static str {
    match op {
        46 => "I",
        47 => "J",
        48 => "F",
        49 => "D",
        50 => "Ljava/lang/Object;",
        51 => "B",
        52 => "C",
        53 => "S",
        _ => "Ljava/lang/Object;",
    }
}

fn primitive_array_type(atype: i64) -> &'static str {
    match atype {
        4 => "boolean",
        5 => "char",
        6 => "float",
        7 => "double",
        8 => "byte",
        9 => "short",
        10 => "int",
        11 => "long",
        _ => "int",
    }
}

fn literal(class: &ClassFile, index: u16) -> Expr {
    if let Some(constant) = class.constant_pool.constant(index) {
        return Expr::Const(match constant {
            Constant::Int(value) => Const::Int(value),
            Constant::Long(value) => Const::Long(value),
            Constant::Float(value) => Const::Float(value),
            Constant::Double(value) => Const::Double(value),
            Constant::String(value) => Const::String(value),
        });
    }
    if matches!(class.constant_pool.get(index), Ok(CpEntry::Class(_))) {
        if let Ok(name) = class.constant_pool.class_name(index) {
            return Expr::Const(Const::Class(name));
        }
    }
    Expr::Raw(format!("<ldc {index}>"))
}

fn concat_expression(
    class: &ClassFile,
    bootstrap_index: u16,
    arguments: Vec<Expr>,
) -> Option<Expr> {
    let bootstrap = class.bootstrap_methods.get(bootstrap_index as usize)?;
    let CpEntry::MethodHandle(_, reference) = class.constant_pool.get(bootstrap.method_ref).ok()?
    else {
        return None;
    };
    let (_, name, _) = class.constant_pool.member_ref(*reference).ok()?;
    if name != "makeConcatWithConstants" && name != "makeConcat" {
        return None;
    }
    let recipe = class
        .constant_pool
        .constant(*bootstrap.arguments.first()?)
        .and_then(|value| match value {
            Constant::String(value) => Some(value),
            _ => None,
        });

    let mut pieces: Vec<Expr> = Vec::new();
    let mut literal = String::new();
    let mut argument_index = 0usize;
    let chars: Vec<char> = recipe
        .unwrap_or_else(|| "\u{1}".repeat(arguments.len()))
        .chars()
        .collect();
    for c in chars {
        match c {
            '\u{1}' => {
                if !literal.is_empty() {
                    pieces.push(Expr::Const(Const::String(std::mem::take(&mut literal))));
                }
                if let Some(argument) = arguments.get(argument_index) {
                    pieces.push(argument.clone());
                }
                argument_index += 1;
            }
            '\u{2}' => {
                if !literal.is_empty() {
                    pieces.push(Expr::Const(Const::String(std::mem::take(&mut literal))));
                }
                if let Some(index) = bootstrap.arguments.get(1) {
                    if let Some(value) = class.constant_pool.constant(*index) {
                        if let Constant::String(value) = value {
                            pieces.push(Expr::Const(Const::String(value)));
                        }
                    }
                }
            }
            _ => literal.push(c),
        }
    }
    if !literal.is_empty() {
        pieces.push(Expr::Const(Const::String(literal)));
    }

    let mut iter = pieces.into_iter();
    let mut result = iter.next()?;
    for piece in iter {
        result = Expr::Bin(BinOp::Add, Box::new(result), Box::new(piece));
    }
    Some(result)
}

fn lambda_expression(
    class: &ClassFile,
    bootstrap_index: u16,
    sam_desc: &str,
    captures: Vec<Expr>,
) -> Option<Expr> {
    let bootstrap = class.bootstrap_methods.get(bootstrap_index as usize)?;
    let CpEntry::MethodHandle(_, reference) = class.constant_pool.get(bootstrap.method_ref).ok()?
    else {
        return None;
    };
    let (owner, name, _) = class.constant_pool.member_ref(*reference).ok()?;
    if owner != "java/lang/invoke/LambdaMetafactory" || name != "metafactory" {
        return None;
    }

    // LambdaMetafactory arguments are: erased SAM type, implementation handle,
    // instantiated SAM type. Only direct static implementation methods are
    // represented here; instance methods and method references need extra
    // receiver adaptation.
    let implementation = bootstrap.arguments.get(1)?;
    let CpEntry::MethodHandle(kind, reference) = class.constant_pool.get(*implementation).ok()?
    else {
        return None;
    };
    if !(5..=9).contains(kind) {
        return None;
    }
    let (owner, name, desc) = class.constant_pool.member_ref(*reference).ok()?;
    Some(Expr::Lambda {
        owner,
        name,
        desc,
        sam_desc: sam_desc.to_string(),
        kind: *kind,
        captures,
    })
}

fn pop(stack: &mut Vec<Expr>) -> Expr {
    stack.pop().unwrap_or(Expr::Raw("<stack-underflow>".into()))
}

fn opcode_local_category(op: u8) -> Option<u8> {
    Some(match op {
        21 | 54 | 26..=29 | 59..=62 | 132 => 1,
        22 | 55 | 30..=33 | 63..=66 => 2,
        23 | 56 | 34..=37 | 67..=70 => 3,
        24 | 57 | 38..=41 | 71..=74 => 4,
        25 | 58 | 42..=45 | 75..=78 => 5,
        _ => return None,
    })
}

fn parameter_slots(method: &MethodInfo) -> HashSet<u16> {
    let mut result = HashSet::new();
    let Some(code) = &method.code else {
        return result;
    };
    let _ = code;
    let mut slot = if method.access & STATIC != 0 { 0 } else { 1 };
    let bytes = method.descriptor.as_bytes();
    let mut pos = 1usize;
    while pos < bytes.len() && bytes[pos] != b')' {
        let start = pos;
        while bytes.get(pos) == Some(&b'[') {
            pos += 1;
        }
        if bytes.get(pos) == Some(&b'L') {
            while pos < bytes.len() && bytes[pos] != b';' {
                pos += 1;
            }
        }
        pos += 1;
        let wide = matches!(bytes.get(start), Some(b'J') | Some(b'D'))
            && !bytes.get(start).is_some_and(|b| *b == b'[');
        result.insert(slot);
        slot += if wide { 2 } else { 1 };
    }
    result
}

fn version_key(
    method: &MethodInfo,
    insn: &Insn,
    slot: u16,
    category: u8,
    parameters: &HashSet<u16>,
) -> u16 {
    if parameters.contains(&slot) {
        return 0;
    }
    let Some(code) = &method.code else {
        return 30_000 + category as u16;
    };
    let pc = insn.offset;
    let end = insn.offset.saturating_add(insn.size as u16);
    let mut selected = None;
    for (index, variable) in code.local_variables.iter().enumerate() {
        if variable.index != slot || variable.name == "this" {
            continue;
        }
        let variable_end = variable.start_pc.saturating_add(variable.length);
        let active = pc >= variable.start_pc && pc < variable_end;
        let initialized_here = (54..=78).contains(&effective_op(insn))
            && variable.start_pc >= pc
            && variable.start_pc <= end;
        if active || initialized_here {
            match selected {
                Some((_, previous_start)) if variable.start_pc <= previous_start => {}
                _ => selected = Some((index, variable.start_pc)),
            }
        }
    }
    if let Some((index, _)) = selected {
        let selected_variable = &code.local_variables[index];
        let canonical = code
            .local_variables
            .iter()
            .position(|variable| {
                variable.index == slot
                    && variable.name == selected_variable.name
                    && variable.descriptor == selected_variable.descriptor
                    && variable.signature == selected_variable.signature
            })
            .unwrap_or(index);
        if canonical + 1 < 30_000 {
            return canonical as u16 + 1;
        }
    }
    30_000 + category as u16
}

pub fn local_versions(method: &MethodInfo, insns: &[Insn]) -> HashMap<(u16, u16), u16> {
    let parameters = parameter_slots(method);
    let mut keys: HashMap<u16, HashSet<u16>> = HashMap::new();
    for insn in insns {
        let op = effective_op(insn);
        let Some(category) = opcode_local_category(op) else {
            continue;
        };
        let slot = if op == 132 {
            insn.operands.first().copied().unwrap_or(0) as u16
        } else {
            local_index(insn)
        };
        let key = version_key(method, insn, slot, category, &parameters);
        keys.entry(slot).or_default().insert(key);
    }
    let mut versions = HashMap::new();
    let mut next = 0x8000u16;
    for (slot, keys) in keys {
        if keys.len() <= 1 {
            continue;
        }
        for key in keys {
            if key == 0 {
                continue;
            }
            versions.insert((slot, key), next);
            next = next.saturating_add(1);
            if next == u16::MAX {
                break;
            }
        }
    }
    versions
}

fn versioned_local(method: &MethodInfo, insn: &Insn, versions: &HashMap<(u16, u16), u16>) -> u16 {
    let op = effective_op(insn);
    let slot = if op == 132 {
        // `wide iinc` stores the operand bytes as [opcode, slot, delta].
        let index = if insn.op == 196 { 1 } else { 0 };
        insn.operands.get(index).copied().unwrap_or(0) as u16
    } else {
        local_index(insn)
    };
    let Some(category) = opcode_local_category(op) else {
        return slot;
    };
    let parameters = parameter_slots(method);
    let key = version_key(method, insn, slot, category, &parameters);
    versions.get(&(slot, key)).copied().unwrap_or(slot)
}

fn transfer(
    class: &ClassFile,
    method: &MethodInfo,
    insn: &Insn,
    stack: &mut Vec<Expr>,
    versions: &HashMap<(u16, u16), u16>,
) -> (Vec<Stmt>, Option<Expr>, Option<Expr>) {
    let op = if insn.op == 196 {
        insn.operands.first().copied().unwrap_or(0) as u8
    } else {
        insn.op
    };
    let index = insn.operands.first().copied().unwrap_or(0) as u16;
    let mut emitted = Vec::new();
    let mut cond = None;
    let mut key = None;
    let exception_handler_start = method.code.as_ref().is_some_and(|code| {
        code.exception_table
            .iter()
            .any(|handler| handler.handler_pc == insn.offset)
    });
    if exception_handler_start {
        stack.clear();
        if (54..=78).contains(&op) {
            stack.push(Expr::Local(versioned_local(method, insn, versions)));
        }
    }

    match op {
        0 => {}
        1 => stack.push(Expr::Const(Const::Null)),
        2..=8 => stack.push(Expr::Const(Const::Int(op as i32 - 3))),
        9 => stack.push(Expr::Const(Const::Long(0))),
        10 => stack.push(Expr::Const(Const::Long(1))),
        11 => stack.push(Expr::Const(Const::Float(0.0))),
        12 => stack.push(Expr::Const(Const::Float(1.0))),
        13 => stack.push(Expr::Const(Const::Float(2.0))),
        14 => stack.push(Expr::Const(Const::Double(0.0))),
        15 => stack.push(Expr::Const(Const::Double(1.0))),
        16 => stack.push(Expr::Const(Const::Int(index as i8 as i32))),
        17 => stack.push(Expr::Const(Const::Int(index as i16 as i32))),
        18 | 19 | 20 => stack.push(literal(class, index)),
        21..=45 => stack.push(Expr::Local(versioned_local(method, insn, versions))),
        46..=53 => {
            let index = pop(stack);
            let array = pop(stack);
            stack.push(Expr::ArrayLoad {
                array: Box::new(array),
                index: Box::new(index),
                desc: array_load_descriptor(op).to_string(),
            });
        }
        54..=78 => {
            let value = pop(stack);
            emitted.push(Stmt::Assign {
                target: AssignTarget::Local(versioned_local(method, insn, versions)),
                value,
            });
        }
        79..=86 => {
            let value = pop(stack);
            let index = pop(stack);
            let array = pop(stack);
            emitted.push(Stmt::Assign {
                target: AssignTarget::Array {
                    array: Box::new(array),
                    index: Box::new(index),
                    desc: array_store_descriptor(op).to_string(),
                },
                value,
            });
        }
        87 => {
            let value = pop(stack);
            if matches!(value, Expr::Invoke { .. }) {
                emitted.push(Stmt::Expression(value));
            }
        }
        88 => {
            for _ in 0..2 {
                let value = pop(stack);
                if matches!(value, Expr::Invoke { .. }) {
                    emitted.push(Stmt::Expression(value));
                }
            }
        }
        89 => {
            let top = pop(stack);
            stack.push(top.clone());
            stack.push(top);
        }
        90 => {
            let a = pop(stack);
            let b = pop(stack);
            stack.push(a.clone());
            stack.push(b);
            stack.push(a);
        }
        91 => {
            let a = pop(stack);
            let b = pop(stack);
            let c = pop(stack);
            stack.push(a.clone());
            stack.push(c);
            stack.push(b);
            stack.push(a);
        }
        92 => {
            let a = pop(stack);
            let b = pop(stack);
            stack.push(b.clone());
            stack.push(a.clone());
            stack.push(b);
            stack.push(a);
        }
        93 => {
            let a = pop(stack);
            let b = pop(stack);
            let c = pop(stack);
            stack.push(b.clone());
            stack.push(a.clone());
            stack.push(c);
            stack.push(b);
            stack.push(a);
        }
        94 => {
            let a = pop(stack);
            let b = pop(stack);
            let c = pop(stack);
            let d = pop(stack);
            stack.push(b.clone());
            stack.push(a.clone());
            stack.push(d);
            stack.push(c);
            stack.push(b);
            stack.push(a);
        }
        95 => {
            let a = pop(stack);
            let b = pop(stack);
            stack.push(a);
            stack.push(b);
        }
        96..=131 => {
            if let Some(operator) = bin_op(op) {
                let right = pop(stack);
                let left = pop(stack);
                stack.push(make_bin(operator, left, right));
            } else {
                let value = pop(stack);
                stack.push(Expr::BitNot(Box::new(value)));
            }
        }
        132 => {
            // `wide iinc` stores the operand bytes as [opcode, slot, delta].
            let delta_index = if insn.op == 196 { 2 } else { 1 };
            emitted.push(Stmt::Increment {
                local: versioned_local(method, insn, versions),
                delta: insn.operands.get(delta_index).copied().unwrap_or(1) as i32,
            });
        }
        133..=147 => {
            let value = pop(stack);
            stack.push(Expr::Cast {
                expr: Box::new(value),
                ty: cast_type(op).unwrap_or("int").to_string(),
            });
        }
        148..=152 => {
            let right = pop(stack);
            let left = pop(stack);
            stack.push(make_bin(BinOp::Sub, left, right));
        }
        153..=158 => {
            let value = pop(stack);
            let boolean_value = match &value {
                Expr::InstanceOf { .. } | Expr::Cmp { .. } => true,
                Expr::Invoke { desc, .. } => desc.ends_with(")Z"),
                _ => false,
            };
            let operator = match op {
                153 => CmpOp::Eq,
                154 => CmpOp::Ne,
                155 => CmpOp::Lt,
                156 => CmpOp::Ge,
                157 => CmpOp::Gt,
                _ => CmpOp::Le,
            };
            cond = Some(if boolean_value && (op == 153 || op == 154) {
                if op == 153 {
                    make_cmp(CmpOp::Eq, value, Expr::Const(Const::Bool(false)), false)
                } else {
                    value
                }
            } else {
                make_cmp(operator, value, Expr::Const(Const::Int(0)), false)
            });
        }
        159..=166 => {
            let right = pop(stack);
            let left = pop(stack);
            let operator = match op {
                159 | 165 => CmpOp::Eq,
                160 | 166 => CmpOp::Ne,
                161 => CmpOp::Lt,
                162 => CmpOp::Ge,
                163 => CmpOp::Gt,
                _ => CmpOp::Le,
            };
            cond = Some(make_cmp(operator, left, right, op >= 165));
        }
        167 | 200 => {}
        168 | 169 | 201 => {
            emitted.push(Stmt::Nop);
        }
        170 | 171 => {
            key = Some(pop(stack));
        }
        172..=176 => {
            let value = pop(stack);
            emitted.push(Stmt::Return(Some(value)));
        }
        177 => emitted.push(Stmt::Return(None)),
        178 | 180 => {
            let (owner, name, desc) = class.constant_pool.member_ref(index).unwrap_or_default();
            let receiver = if op == 180 {
                Some(Box::new(pop(stack)))
            } else {
                None
            };
            stack.push(Expr::Field {
                owner,
                name,
                desc,
                is_static: op == 178,
                receiver,
            });
        }
        179 | 181 => {
            let value = pop(stack);
            let (owner, name, desc) = class.constant_pool.member_ref(index).unwrap_or_default();
            let receiver = if op == 181 {
                Some(Box::new(pop(stack)))
            } else {
                None
            };
            let target = AssignTarget::Field {
                owner,
                name,
                desc,
                is_static: op == 179,
                receiver,
            };
            emitted.push(Stmt::Assign { target, value });
        }
        182..=186 => {
            let (owner, name, desc, bootstrap) = if op == 186 {
                let (bootstrap, dyn_name, dyn_desc) = class
                    .constant_pool
                    .invoke_dynamic(index)
                    .unwrap_or((0, "<indy>".into(), "()V".into()));
                ("<indy>".to_string(), dyn_name, dyn_desc, Some(bootstrap))
            } else {
                let (owner, name, desc) = class.constant_pool.member_ref(index).unwrap_or_default();
                (owner, name, desc, None)
            };
            let (parameters, has_return) = method_signature_parts(&desc);
            let mut args = Vec::new();
            for _ in parameters {
                args.push(pop(stack));
            }
            args.reverse();
            let is_static = op == 184 || op == 186;
            let receiver = if is_static { None } else { Some(pop(stack)) };

            let expression = if let Some(bootstrap) = bootstrap {
                concat_expression(class, bootstrap, args.clone())
                    .or_else(|| lambda_expression(class, bootstrap, &desc, args.clone()))
                    .unwrap_or_else(|| Expr::Invoke {
                        owner: owner.clone(),
                        name: name.clone(),
                        desc: desc.clone(),
                        args: args.clone(),
                        is_static,
                        receiver: receiver.clone().map(Box::new),
                    })
            } else {
                Expr::Invoke {
                    owner: owner.clone(),
                    name: name.clone(),
                    desc: desc.clone(),
                    args: args.clone(),
                    is_static,
                    receiver: receiver.clone().map(Box::new),
                }
            };

            let implicit_constructor_call = op == 183
                && name == "<init>"
                && args.is_empty()
                && matches!(receiver, Some(Expr::Local(0)))
                && owner != class.this_class;

            // `new X; dup; ...; invokespecial <init>` collapses into one New expression.
            let mut consumed = false;
            if op == 183 && name == "<init>" {
                if let Some(Expr::New { ty, .. }) = receiver {
                    if let Some(top) = stack.last_mut() {
                        if matches!(top, Expr::New { .. }) {
                            *top = Expr::New { ty, desc, args };
                            consumed = true;
                        }
                    }
                }
            }

            // A no-arg `super()` call is implicit in Java source. Keep
            // constructor chains and super calls with arguments as real
            // statements so constructors are not accidentally dropped.
            if !consumed && !implicit_constructor_call {
                if has_return {
                    // A returned value is used as an expression. If bytecode drops
                    // it with `pop`, that instruction emits the statement instead.
                    stack.push(expression);
                } else if !matches!(expression, Expr::Bin(..) | Expr::Const(_)) {
                    emitted.push(Stmt::Expression(expression));
                }
            }
        }
        187 => stack.push(Expr::New {
            ty: class.constant_pool.class_name(index).unwrap_or_default(),
            desc: String::new(),
            args: Vec::new(),
        }),
        188 => {
            let count = pop(stack);
            stack.push(Expr::NewArray {
                ty: primitive_array_type(index as i64).to_string(),
                dimensions: vec![count],
            });
        }
        189 | 197 => {
            let dimensions_count = if op == 197 {
                insn.operands.get(1).copied().unwrap_or(1) as usize
            } else {
                1
            };
            let mut dimensions = Vec::new();
            for _ in 0..dimensions_count {
                dimensions.push(pop(stack));
            }
            dimensions.reverse();
            stack.push(Expr::NewArray {
                ty: class.constant_pool.class_name(index).unwrap_or_default(),
                dimensions,
            });
        }
        190 => {
            let array = pop(stack);
            stack.push(Expr::ArrayLength(Box::new(array)));
        }
        191 => {
            let value = pop(stack);
            emitted.push(Stmt::Throw(value));
        }
        192 => {
            let value = pop(stack);
            stack.push(Expr::Cast {
                expr: Box::new(value),
                ty: class.constant_pool.class_name(index).unwrap_or_default(),
            });
        }
        193 => {
            let value = pop(stack);
            stack.push(Expr::InstanceOf {
                expr: Box::new(value),
                ty: class.constant_pool.class_name(index).unwrap_or_default(),
            });
        }
        194 | 195 => {
            let value = pop(stack);
            emitted.push(if op == 194 {
                Stmt::MonitorEnter(value)
            } else {
                Stmt::MonitorExit(value)
            });
        }
        196 => {}
        198 => {
            let value = pop(stack);
            cond = Some(make_cmp(CmpOp::Eq, value, Expr::Const(Const::Null), true));
        }
        199 => {
            let value = pop(stack);
            cond = Some(make_cmp(CmpOp::Ne, value, Expr::Const(Const::Null), true));
        }
        _ => {}
    }

    (emitted, cond, key)
}

fn effective_op(insn: &Insn) -> u8 {
    if insn.op == 196 {
        insn.operands.first().copied().unwrap_or(0) as u8
    } else {
        insn.op
    }
}

fn successors(insns: &[Insn], index: usize, method: &MethodInfo) -> Vec<usize> {
    let insn = &insns[index];
    let op = effective_op(insn);
    let mut result = Vec::new();
    fn push_target(insns: &[Insn], result: &mut Vec<usize>, target: Option<u16>) {
        if let Some(target) = target {
            if let Some(target_index) = insns
                .iter()
                .position(|candidate| candidate.offset == target)
            {
                if !result.contains(&target_index) {
                    result.push(target_index);
                }
            }
        }
    }

    if (172..=177).contains(&op) || op == 191 {
        return result;
    }
    if op == 167 || op == 200 {
        push_target(insns, &mut result, insn.target);
    } else if op == 170 || op == 171 {
        for (_, target) in &insn.switch_cases {
            push_target(insns, &mut result, Some(*target));
        }
        push_target(insns, &mut result, insn.switch_default);
    } else if (153..=166).contains(&op) || matches!(op, 198 | 199) {
        push_target(insns, &mut result, insn.target);
        if index + 1 < insns.len() {
            result.push(index + 1);
        }
    } else if index + 1 < insns.len() {
        result.push(index + 1);
    }

    if let Some(code) = &method.code {
        for handler in &code.exception_table {
            if insn.offset >= handler.start_pc && insn.offset < handler.end_pc {
                push_target(insns, &mut result, Some(handler.handler_pc));
            }
        }
    }
    result
}

fn conditional_op(op: u8) -> bool {
    (153..=166).contains(&op) || matches!(op, 198 | 199)
}

fn goto_op(op: u8) -> bool {
    op == 167 || op == 200
}

fn leaf_value(insns: &[Insn], steps: &[Option<Step>], start: usize, end: usize) -> Option<Expr> {
    let mut value = None;
    for index in start..end {
        if goto_op(effective_op(&insns[index])) {
            continue;
        }
        if conditional_op(effective_op(&insns[index])) {
            return None;
        }
        let step = steps.get(index)?.as_ref()?;
        if step.emitted.is_empty() {
            value = step.stack_after.last().cloned().or(value);
            continue;
        }
        if step.emitted.len() == 1 {
            if let Stmt::Increment { local, delta: 1 } = step.emitted[0] {
                if matches!(&value, Some(Expr::Local(slot)) if *slot == local) {
                    value = Some(Expr::PostIncrement(local));
                    continue;
                }
            }
        }
        return None;
    }
    value
}

/// Fold the ordered conditional regions that javac emits for a value diamond.
///
/// Bytecode lays nested ternaries out as nested forward intervals: the branch
/// target is the bytecode-true arm and the fall-through interval before it is
/// the bytecode-false arm. Rebuilding the whole tree at once avoids treating
/// an inner condition as the condition for an outer arm.
fn fold_value_region(
    insns: &[Insn],
    steps: &[Option<Step>],
    start: usize,
    end: usize,
) -> Option<Expr> {
    if start >= end {
        return None;
    }
    let mut branch = None;
    for index in start..end {
        let op = effective_op(&insns[index]);
        if conditional_op(op) {
            branch = Some(index);
            break;
        }
    }
    let Some(branch_index) = branch else {
        return leaf_value(insns, steps, start, end);
    };
    let target = insns[branch_index].target?;
    let true_index = insns.iter().position(|insn| insn.offset == target)?;
    if true_index <= branch_index + 1 || true_index >= end {
        return None;
    }
    let condition = steps.get(branch_index)?.as_ref()?.cond.clone()?;
    let when_true = fold_value_region(insns, steps, true_index, end)?;
    let when_false = fold_value_region(insns, steps, branch_index + 1, true_index)?;
    Some(Expr::Ternary {
        condition: Box::new(condition),
        then: Box::new(when_true),
        otherwise: Box::new(when_false),
    })
}

/// Replace the heuristic pair-wise merge at a return with the complete ordered
/// conditional tree when the method region is a pure expression diamond. This
/// both preserves nested outer conditions and keeps each condition in exactly
/// one evaluation context.
fn rewrite_return_diamonds(insns: &[Insn], steps: &mut [Option<Step>]) {
    for index in 0..insns.len() {
        let op = effective_op(&insns[index]);
        if !(172..=176).contains(&op) {
            continue;
        }
        let mut replacement = None;
        for branch_index in 0..index {
            let branch_op = effective_op(&insns[branch_index]);
            if !conditional_op(branch_op) {
                continue;
            }
            let Some(target) = insns[branch_index].target else {
                continue;
            };
            if target <= insns[branch_index].offset || target >= insns[index].offset {
                continue;
            }
            if let Some(value) = fold_value_region(insns, steps, branch_index, index) {
                replacement = Some(value);
                break;
            }
        }
        if let Some(value) = replacement {
            if let Some(step) = steps[index].as_mut() {
                for statement in &mut step.emitted {
                    if let Stmt::Return(Some(current)) = statement {
                        *current = value;
                        break;
                    }
                }
            }
        }
    }
}

fn simple_diamond(
    insns: &[Insn],
    steps: &[Option<Step>],
    join_index: usize,
) -> Option<(Expr, usize, usize)> {
    let join_offset = insns.get(join_index)?.offset;
    for branch_index in (0..join_index).rev() {
        let branch = &insns[branch_index];
        let op = effective_op(branch);
        if !((153..=166).contains(&op) || matches!(op, 198 | 199)) {
            continue;
        }
        let true_start = branch.target?;
        if true_start <= branch.offset || true_start >= join_offset {
            continue;
        }
        let false_start = insns.get(branch_index + 1)?.offset;
        if false_start >= true_start {
            continue;
        }
        let condition = steps.get(branch_index)?.as_ref()?.cond.clone()?;
        return Some((condition, branch_index, true_start as usize));
    }
    None
}

fn merge_values(
    existing: &Expr,
    incoming: &Expr,
    incoming_predecessor: usize,
    insns: &[Insn],
    steps: &[Option<Step>],
    join_index: usize,
) -> Expr {
    if existing == incoming {
        return existing.clone();
    }
    let join_offset = insns[join_index].offset;
    if let Some((condition, _, true_start)) = simple_diamond(insns, steps, join_index) {
        let predecessor_offset = insns[incoming_predecessor].offset;
        let incoming_is_true = predecessor_offset as usize >= true_start;
        let (when_true, when_false) = if incoming_is_true {
            (incoming.clone(), existing.clone())
        } else {
            (existing.clone(), incoming.clone())
        };
        return Expr::Ternary {
            condition: Box::new(condition),
            then: Box::new(when_true),
            otherwise: Box::new(when_false),
        };
    }
    let _ = join_offset;
    existing.clone()
}

fn join_state(
    existing: Option<&Vec<Expr>>,
    incoming: &Vec<Expr>,
    incoming_predecessor: usize,
    insns: &[Insn],
    steps: &[Option<Step>],
    join_index: usize,
) -> Vec<Expr> {
    let Some(existing) = existing else {
        return incoming.clone();
    };
    if existing == incoming {
        return existing.clone();
    }
    if existing.len() != incoming.len() {
        return if existing.len() >= incoming.len() {
            existing.clone()
        } else {
            incoming.clone()
        };
    }
    existing
        .iter()
        .zip(incoming)
        .map(|(old, new)| merge_values(old, new, incoming_predecessor, insns, steps, join_index))
        .collect()
}

pub fn lower(class: &ClassFile, method: &MethodInfo, insns: &[Insn]) -> Vec<Step> {
    let _ = method.access & STATIC;
    if insns.is_empty() {
        return Vec::new();
    }

    let versions = local_versions(method, insns);
    let edges: Vec<Vec<usize>> = (0..insns.len())
        .map(|index| successors(insns, index, method))
        .collect();
    let predecessors: Vec<Vec<usize>> = {
        let mut result = vec![Vec::new(); insns.len()];
        for (index, targets) in edges.iter().enumerate() {
            for target in targets {
                result[*target].push(index);
            }
        }
        result
    };

    let mut states: Vec<Option<Vec<Expr>>> = vec![None; insns.len()];
    let mut steps: Vec<Option<Step>> = vec![None; insns.len()];
    let mut revisions = vec![0usize; insns.len()];
    states[0] = Some(Vec::new());
    let mut worklist = vec![0usize];
    let mut queued = vec![true];
    queued.resize(insns.len(), false);
    queued[0] = true;

    while let Some(index) = worklist.pop() {
        queued[index] = false;
        if revisions[index] >= 8 {
            continue;
        }
        revisions[index] += 1;
        let Some(mut stack) = states[index].clone() else {
            continue;
        };
        let (emitted, cond, key) = transfer(class, method, &insns[index], &mut stack, &versions);
        steps[index] = Some(Step {
            insn: insns[index].clone(),
            cond,
            emitted,
            key,
            stack_after: stack.clone(),
        });

        for successor in &edges[index] {
            let successor = *successor;
            let joined = if predecessors[successor].len() <= 1 {
                stack.clone()
            } else {
                join_state(
                    states[successor].as_ref(),
                    &stack,
                    index,
                    insns,
                    &steps,
                    successor,
                )
            };
            if states[successor].as_ref() != Some(&joined) {
                states[successor] = Some(joined);
                if !queued[successor] {
                    queued[successor] = true;
                    worklist.push(successor);
                }
            }
        }
        let _ = &predecessors;
    }

    rewrite_return_diamonds(insns, &mut steps);
    steps.into_iter().flatten().collect()
}
