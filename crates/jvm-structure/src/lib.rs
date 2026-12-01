//! Structured control-flow reconstruction.
//!
//! Hybrid strategy:
//! 1. Pattern-match the shapes javac/ECJ emit (pretty output).
//! 2. Fall back to `while (true)` + breaks for irreducible CFGs (robust output).

use std::collections::HashMap;

use jvm_ir::{AssignTarget, BinOp, CmpOp, Const, Const as IConst, Expr, LocalInfo, Stmt, Step};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StructuringMode {
    Pretty,
    Robust,
}

#[derive(Debug, Clone)]
pub enum Node {
    Simple(Vec<Stmt>),
    If {
        condition: Expr,
        then_body: Vec<Node>,
        else_body: Vec<Node>,
        /// `instanceof T t` pattern variable: (local slot, type).
        pattern: Option<(u16, String)>,
    },
    While {
        condition: Expr,
        body: Vec<Node>,
    },
    ForEach {
        variable: u16,
        iterable: Expr,
        body: Vec<Node>,
    },
    Switch {
        key: Expr,
        cases: Vec<(Vec<i32>, Vec<Node>)>,
        default: Vec<Node>,
    },
    Break,
    Continue,
}

fn is_goto(op: u8) -> bool {
    op == 167 || op == 200
}

fn bin_op_from_opcode(op: u8) -> Option<BinOp> {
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

fn is_terminator(op: u8) -> bool {
    (172..=177).contains(&op) || op == 191
}

fn negate(expression: &Expr) -> Expr {
    match expression {
        Expr::Cmp { op, left, right, reference } => Expr::Cmp {
            op: op.negate(),
            left: left.clone(),
            right: right.clone(),
            reference: *reference,
        },
        Expr::Const(Const::Bool(value)) => Expr::Const(Const::Bool(!value)),
        Expr::Const(Const::Int(0)) => Expr::Const(Const::Int(1)),
        Expr::Invoke { .. } | Expr::InstanceOf { .. } | Expr::Local(_) => {
            Expr::Cmp {
                op: CmpOp::Eq,
                left: Box::new(expression.clone()),
                right: Box::new(Expr::Const(Const::Bool(false))),
                reference: false,
            }
        }
        other => Expr::Cmp {
            op: CmpOp::Eq,
            left: Box::new(other.clone()),
            right: Box::new(Expr::Const(Const::Bool(false))),
            reference: false,
        },
    }
}

struct Context<'a> {
    steps: &'a [Step],
    by_offset: HashMap<u16, usize>,
    /// Join points whose emitted assignment should become a ternary expression.
    patches: HashMap<u16, (u16, Expr)>,
}

impl<'a> Context<'a> {
    fn step(&self, offset: u16) -> Option<&'a Step> {
        self.by_offset.get(&offset).map(|index| &self.steps[*index])
    }

    fn last_before(&self, end: u16) -> Option<&'a Step> {
        self.steps
            .iter()
            .filter(|step| step.insn.offset < end)
            .max_by_key(|step| step.insn.offset)
    }

    fn build(&mut self, start: u16, end: u16, depth: usize) -> Vec<Node> {
        if depth > 64 || start >= end {
            return Vec::new();
        }

        let mut nodes = Vec::new();
        let mut pending: Vec<Stmt> = Vec::new();
        let mut pc = start;
        let mut guard = 0usize;

        while pc < end && guard < 10_000 {
            guard += 1;
            let Some(step) = self.step(pc) else { break };
            let next_pc = pc.saturating_add(step.insn.size as u16);
            if let Some((slot, value)) = self.patches.remove(&pc) {
                pending.push(Stmt::Assign {
                    target: AssignTarget::Local(slot),
                    value,
                });
                pc = next_pc;
                continue;
            }
            pending.extend(step.emitted.iter().cloned());

            if let Some(condition) = &step.cond {
                flush(&mut nodes, &mut pending);
                let target = step.insn.target.unwrap_or(next_pc);

                if target > pc {
                    let trailing_goto = self
                        .last_before(target)
                        .filter(|last| last.insn.offset >= next_pc && is_goto(effective_op(last)))
                        .filter(|last| last.insn.offset < target);

                    if let Some(goto) = trailing_goto {
                        let goto_target = goto.insn.target.unwrap_or(pc);
                        if goto_target <= pc {
                            // javac `while (cond) { ... }`: condition at the top,
                            // unconditional branch back at the bottom.
                            let body = self.build(next_pc, goto.insn.offset, depth + 1);
                            nodes.push(Node::While {
                                condition: negate(condition),
                                body,
                            });
                            pc = target;
                            continue;
                        }
                        if goto_target > target {
                            let then_value = goto.stack_after.last().cloned();
                            let else_value = self
                                .steps
                                .iter()
                                .filter(|candidate| {
                                    candidate.insn.offset >= target && candidate.insn.offset < goto_target
                                })
                                .max_by_key(|candidate| candidate.insn.offset)
                                .and_then(|candidate| candidate.stack_after.last().cloned());
                            if let (Some(then_value), Some(else_value)) = (then_value, else_value) {
                                let (condition, then_value, else_value) =
                                    branch_values(condition, then_value, else_value);
                                let mut value = Expr::Ternary {
                                    condition: Box::new(condition),
                                    then: Box::new(then_value),
                                    otherwise: Box::new(else_value),
                                };
                                let mut assign_pc = goto_target;
                                // javac often computes `base + (a ? x : y)` at the join.
                                if let Some(join) = self.step(goto_target) {
                                    let join_op = effective_op(join);
                                    if let (Some(operator), Some(base)) =
                                        (bin_op_from_opcode(join_op), step.stack_after.last().cloned())
                                    {
                                        value = Expr::Bin(
                                            operator,
                                            Box::new(base),
                                            Box::new(value),
                                        );
                                        assign_pc = goto_target.saturating_add(join.insn.size as u16);
                                    }
                                }
                                if let Some(final_slot) = self.step(assign_pc).and_then(|join| {
                                    join.emitted.iter().find_map(|statement| match statement {
                                        Stmt::Assign {
                                            target: AssignTarget::Local(slot),
                                            ..
                                        } => Some(*slot),
                                        _ => None,
                                    })
                                }) {
                                    self.patches.insert(assign_pc, (final_slot, value));
                                    pc = assign_pc;
                                    continue;
                                }
                            }

                            let then_body = self.build(next_pc, goto.insn.offset, depth + 1);
                            let else_body = self.build(target, goto_target, depth + 1);
                            nodes.push(make_if(condition.clone(), then_body, else_body));
                            pc = goto_target;
                            continue;
                        }
                    }

                    let then_body = self.build(next_pc, target, depth + 1);
                    nodes.push(make_if(condition.clone(), then_body, Vec::new()));
                    pc = target;
                    continue;
                }

                // Backward conditional branch: do/while, or a break-like exit.
                if target == start {
                    let body = self.build(next_pc, pc, depth + 1);
                    nodes.push(Node::While {
                        condition: condition.clone(),
                        body,
                    });
                } else {
                    nodes.push(Node::Break);
                }
                pc = next_pc;
                continue;
            }

            let op = effective_op(step);
            if is_goto(op) {
                flush(&mut nodes, &mut pending);
                let target = step.insn.target.unwrap_or(pc);
                if target > pc {
                    break;
                }
                let body = self.build(target, pc, depth + 1);
                nodes.push(Node::While {
                    condition: Expr::Const(Const::Bool(true)),
                    body,
                });
                break;
            }

            if op == 170 || op == 171 {
                flush(&mut nodes, &mut pending);
                let mut cases: Vec<(i32, u16)> = step.insn.switch_cases.clone();
                cases.sort_by_key(|(key, _)| *key);
                let default = step.insn.switch_default.unwrap_or(next_pc);
                let mut targets: Vec<u16> = cases.iter().map(|(_, target)| *target).collect();
                targets.push(default);
                targets.sort_unstable();
                targets.dedup();
                targets.push(end.max(default));

                let mut structured_cases = Vec::new();
                let mut case_index = 0usize;
                while case_index < cases.len() {
                    let target = cases[case_index].1;
                    let case_end = targets
                        .iter()
                        .copied()
                        .find(|candidate| *candidate > target)
                        .unwrap_or(end);
                    let mut keys = vec![cases[case_index].0];
                    let mut next = case_index + 1;
                    while next < cases.len() && cases[next].1 == target {
                        keys.push(cases[next].0);
                        next += 1;
                    }
                    structured_cases.push((keys, self.build(target, case_end, depth + 1)));
                    case_index = next;
                }
                let default_end = targets
                    .iter()
                    .copied()
                    .find(|candidate| *candidate > default)
                    .unwrap_or(end);
                let default_body = self.build(default, default_end, depth + 1);
                nodes.push(Node::Switch {
                    key: step.key.clone().unwrap_or(Expr::Raw("null".into())),
                    cases: structured_cases,
                    default: default_body,
                });
                break;
            }

            if is_terminator(op) && step.emitted.iter().any(|stmt| matches!(stmt, Stmt::Return(_) | Stmt::Throw(_))) {
                pc = next_pc;
                continue;
            }

            if next_pc <= pc {
                break;
            }
            pc = next_pc;
        }

        flush(&mut nodes, &mut pending);
        nodes
    }
}

fn is_negated_boolean(condition: &Expr) -> bool {
    matches!(
        condition,
        Expr::Cmp {
            op: CmpOp::Eq,
            right,
            ..
        } if matches!(&**right, Expr::Const(Const::Bool(false)))
    )
}

/// Turn a conditional branch into a Java `if`.
///
/// `condition` is the condition under which the branch to `target` is taken,
/// so `target` is the `then` body and the fall-through code is the `else`
/// body. A boolean test compiled as `ifeq` against `false` is already negated
/// by the lowering pass; unwrap it and keep the fall-through as `then`.
fn make_if(condition: Expr, fallthrough: Vec<Node>, target: Vec<Node>) -> Node {
    if let Expr::Cmp { left, .. } = &condition {
        if is_negated_boolean(&condition) {
            return Node::If {
                condition: (**left).clone(),
                then_body: fallthrough,
                else_body: target,
                pattern: None,
            };
        }
    }
    Node::If {
        condition,
        then_body: target,
        else_body: fallthrough,
        pattern: None,
    }
}

/// Pick the ternary branches that line up with `condition`'s true branch.
fn branch_values(condition: &Expr, fallthrough: Expr, target: Expr) -> (Expr, Expr, Expr) {
    if let Expr::Cmp { left, .. } = condition {
        if is_negated_boolean(condition) {
            return ((**left).clone(), fallthrough, target);
        }
    }
    (condition.clone(), target, fallthrough)
}

fn effective_op(step: &Step) -> u8 {
    if step.insn.op == 196 {
        step.insn.operands.first().copied().unwrap_or(0) as u8
    } else {
        step.insn.op
    }
}

fn flush(nodes: &mut Vec<Node>, pending: &mut Vec<Stmt>) {
    if pending.is_empty() {
        return;
    }
    if pending.len() == 1 {
        nodes.push(Node::Simple(vec![pending.remove(0)]));
    } else {
        nodes.push(Node::Simple(std::mem::take(pending)));
    }
}

pub fn structure(steps: &[Step], locals: &[LocalInfo], code_length: u16) -> Vec<Node> {
    let by_offset = steps
        .iter()
        .enumerate()
        .map(|(index, step)| (step.insn.offset, index))
        .collect();
    let mut context = Context {
        steps,
        by_offset,
        patches: HashMap::new(),
    };
    let mut nodes = context.build(0, code_length, 0);
    recognize_for_each(&mut nodes, locals);
    recognize_instanceof_patterns(&mut nodes);
    nodes
}

fn recognize_for_each(nodes: &mut Vec<Node>, locals: &[LocalInfo]) {
    let mut assignments = HashMap::new();
    collect_assignments(nodes, &mut assignments);
    for node in nodes.iter_mut() {
        match node {
            Node::While { condition, body } => {
                recognize_for_each(body, locals);
                let invoker = match &*condition {
                    Expr::Invoke { .. } => Some(&*condition),
                    Expr::Cmp { op: CmpOp::Ne, left, right, .. }
                        if matches!(&**right, Expr::Const(IConst::Bool(false))) =>
                    {
                        Some(&**left)
                    }
                    _ => None,
                };
                let iterator = match invoker {
                    Some(Expr::Invoke { name, receiver, .. }) if name == "hasNext" => {
                        match receiver.as_deref() {
                            Some(Expr::Local(index)) => *index,
                            _ => continue,
                        }
                    }
                    _ => continue,
                };
                let Some(assigned) = assignments.get(&iterator).cloned() else {
                    continue;
                };
                // The collected value is `<expr>.iterator()`; an enhanced `for`
                // needs the iterable itself.
                let iterable = match assigned {
                    Expr::Invoke { name, receiver, .. } if name == "iterator" => match receiver {
                        Some(receiver) => *receiver,
                        None => continue,
                    },
                    other => other,
                };
                let first = match body.first() {
                    Some(Node::Simple(statements)) => statements.first(),
                    _ => None,
                };
                let variable = match first {
                    Some(Stmt::Assign {
                        target: AssignTarget::Local(index),
                        value: Expr::Invoke { name, .. },
                    }) if name == "next" => *index,
                    _ => continue,
                };
                if let Some(Node::Simple(statements)) = body.first_mut() {
                    statements.remove(0);
                }
                let _ = locals;
                *node = Node::ForEach {
                    variable,
                    iterable,
                    body: std::mem::take(body),
                };
            }
            Node::If { then_body, else_body, .. } => {
                recognize_for_each(then_body, locals);
                recognize_for_each(else_body, locals);
            }
            Node::Switch { cases, default, .. } => {
                for (_, body) in cases {
                    recognize_for_each(body, locals);
                }
                recognize_for_each(default, locals);
            }
            _ => {}
        }
    }
}

fn collect_assignments(nodes: &[Node], out: &mut HashMap<u16, Expr>) {
    for node in nodes {
        match node {
            Node::Simple(statements) => {
                for statement in statements {
                    if let Stmt::Assign {
                        target: AssignTarget::Local(index),
                        value,
                    } = statement
                    {
                        out.entry(*index).or_insert_with(|| value.clone());
                    }
                }
            }
            Node::If { then_body, else_body, .. } => {
                collect_assignments(then_body, out);
                collect_assignments(else_body, out);
            }
            Node::While { body, .. } | Node::ForEach { body, .. } => collect_assignments(body, out),
            Node::Switch { cases, default, .. } => {
                for (_, body) in cases {
                    collect_assignments(body, out);
                }
                collect_assignments(default, out);
            }
            _ => {}
        }
    }
}

fn recognize_instanceof_patterns(nodes: &mut Vec<Node>) {
    for node in nodes.iter_mut() {
        match node {
            Node::While { body, .. } | Node::ForEach { body, .. } => {
                recognize_instanceof_patterns(body);
            }
            Node::Switch { cases, default, .. } => {
                for (_, body) in cases {
                    recognize_instanceof_patterns(body);
                }
                recognize_instanceof_patterns(default);
            }
            Node::If { then_body, else_body, .. } => {
                recognize_instanceof_patterns(then_body);
                recognize_instanceof_patterns(else_body);
            }
            Node::Simple(_) | Node::Break | Node::Continue => {}
        }
        let Node::If {
            condition,
            then_body,
            pattern,
            ..
        } = node
        else {
            continue;
        };
        {
            let Expr::InstanceOf { expr, ty } = &*condition else {
                continue;
            };
            let first = match then_body.first() {
                Some(Node::Simple(statements)) => statements.first(),
                _ => None,
            };
            if let Some(Stmt::Assign {
                target: AssignTarget::Local(index),
                value: Expr::Cast { expr: casted, ty: cast_type },
            }) = first
            {
                if casted.as_ref() == expr.as_ref() && cast_type.as_str() == ty.as_str() {
                    *pattern = Some((*index, ty.clone()));
                    if let Some(Node::Simple(statements)) = then_body.first_mut() {
                        statements.remove(0);
                    }
                }
            }
        }
    }
}
