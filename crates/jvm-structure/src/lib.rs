//! Structured control-flow reconstruction.
//!
//! Hybrid strategy:
//! 1. Pattern-match the shapes javac/ECJ emit (pretty output).
//! 2. Fall back to `while (true)` + breaks for irreducible CFGs (robust output).

use std::collections::HashMap;

use jvm_ir::{AssignTarget, BinOp, CmpOp, Const, Const as IConst, Expr, LocalInfo, Step, Stmt};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StructuringMode {
    Pretty,
    Robust,
}

#[derive(Debug, Clone)]
pub struct ExceptionRange {
    pub start_pc: u16,
    pub end_pc: u16,
    pub handler_pc: u16,
    pub catch_type: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CatchClause {
    pub catch_type: Option<String>,
    pub variable: u16,
    pub body: Vec<Node>,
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
    TryCatch {
        body: Vec<Node>,
        catches: Vec<CatchClause>,
        finally_body: Vec<Node>,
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
    if let Expr::Cmp {
        op: CmpOp::Eq,
        left,
        right,
        ..
    } = expression
    {
        if matches!(&**right, Expr::Const(Const::Bool(false))) {
            return (**left).clone();
        }
    }
    match expression {
        Expr::Cmp {
            op,
            left,
            right,
            reference,
        } => Expr::Cmp {
            op: op.negate(),
            left: left.clone(),
            right: right.clone(),
            reference: *reference,
        },
        Expr::Const(Const::Bool(value)) => Expr::Const(Const::Bool(!value)),
        Expr::Const(Const::Int(0)) => Expr::Const(Const::Int(1)),
        Expr::Invoke { .. } | Expr::InstanceOf { .. } | Expr::Local(_) => Expr::Cmp {
            op: CmpOp::Eq,
            left: Box::new(expression.clone()),
            right: Box::new(Expr::Const(Const::Bool(false))),
            reference: false,
        },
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
    /// Exception table, used to rebuild `try`/`catch` in the middle of a body.
    exceptions: &'a [ExceptionRange],
    /// Join points whose emitted assignment should become a ternary expression.
    patches: HashMap<u16, (u16, Expr)>,
    loop_headers: Vec<u16>,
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
            // A `try` starting here is a region, not a branch: rebuild it before
            // anything else consumes the protected block.
            if let Some((node, continuation)) = self.try_region(pc, end) {
                flush(&mut nodes, &mut pending);
                nodes.push(node);
                self.patches.retain(|offset, _| *offset >= continuation);
                pc = continuation;
                continue;
            }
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
                    // A forward edge out of the region currently being structured is
                    // a break-like escape, not a nested if. Treating it as a normal
                    // branch makes the recursive interval builder re-read the outer
                    // loop backedge and can duplicate the remaining CFG exponentially.
                    if target >= end {
                        // ...unless the region *is* the loop: when an if/else body
                        // holds `for (int i = 0; ...)` javac emits the test at the
                        // top of the body, exiting straight to the join that ends
                        // the body, and puts the back edge at the very bottom. The
                        // escape test is then the loop condition, not a `break`.
                        // Distinguish the two by where the bottom `goto` goes: a
                        // loop test jumps to a header *inside* this region, a
                        // break's back edge jumps to one outside it.
                        let back_edge = self
                            .last_before(end)
                            .filter(|last| last.insn.offset >= next_pc)
                            .filter(|last| is_goto(effective_op(last)));
                        if let Some(back_edge) = back_edge {
                            let header = back_edge.insn.target.unwrap_or(start);
                            // The back edge must be the region's last step, and
                            // everything from the region start to the test must
                            // be straight-line code -- otherwise the `goto` is
                            // some nested loop's back edge and this branch is a
                            // genuine escape, not a loop condition.
                            let back_edge_is_last = self
                                .steps
                                .iter()
                                .all(|other| {
                                    other.insn.offset <= back_edge.insn.offset
                                        || other.insn.offset >= end
                                });
                            let test_is_straight_line = self.steps.iter().all(|other| {
                                other.insn.offset < header
                                    || other.insn.offset >= pc
                                    || (other.cond.is_none() && other.emitted.is_empty())
                            });
                            let preheader_is_straight_line = self
                                .steps
                                .iter()
                                .all(|other| {
                                    other.insn.offset < start
                                        || other.insn.offset >= header
                                        || other.cond.is_none()
                                });
                            if header >= start
                                && header <= pc
                                && back_edge_is_last
                                && test_is_straight_line
                                && preheader_is_straight_line
                            {
                                let body = self.build(next_pc, back_edge.insn.offset, depth + 1);
                                nodes.push(Node::While {
                                    condition: negate(condition),
                                    body,
                                });
                                flush(&mut nodes, &mut pending);
                                pc = end;
                                continue;
                            }
                        }
                        // Inside a loop body the escape is a guarded `break`;
                        // emitting it unconditionally would drop the guard (and
                        // the body after it, which reads as unreachable).
                        if self.loop_headers.is_empty() {
                            // Nothing to break out of: the branch simply skips
                            // the rest of this block (the region's exit is an
                            // enclosing join), so guard the remainder with the
                            // inverse condition instead of dropping it.
                            let rest = self.build(next_pc, end, depth + 1);
                            nodes.push(Node::If {
                                condition: negate(condition),
                                then_body: rest,
                                else_body: Vec::new(),
                                pattern: None,
                            });
                            pc = end;
                            continue;
                        } else {
                            nodes.push(Node::If {
                                condition: condition.clone(),
                                then_body: vec![Node::Break],
                                else_body: Vec::new(),
                                pattern: None,
                            });
                        }
                        pc = next_pc;
                        continue;
                    }
                    // Loop-exit shape: the fall-through path is an unconditional
                    // jump out of this region, while the conditional branch target
                    // is the loop/continuation path.
                    if let Some(fallthrough) = self.step(next_pc) {
                        let fallthrough_end = fallthrough
                            .insn
                            .offset
                            .saturating_add(fallthrough.insn.size as u16);
                        if fallthrough_end <= target
                            && is_goto(effective_op(fallthrough))
                            && fallthrough.insn.target.unwrap_or(fallthrough_end) >= end
                        {
                            nodes.push(make_if(condition.clone(), vec![Node::Break], Vec::new()));
                            pc = target;
                            continue;
                        }
                    }
                    let trailing_goto = self
                        .last_before(target)
                        .filter(|last| last.insn.offset >= next_pc && is_goto(effective_op(last)))
                        .filter(|last| last.insn.offset < target);

                    if let Some(goto) = trailing_goto {
                        let goto_target = goto.insn.target.unwrap_or(pc);
                        // `if (cond) ...; else continue;` -- the fall-through is
                        // the loop's own back edge, so the conditional is a
                        // guarded `continue` and not a nested loop.
                        if goto_target <= pc && goto.insn.offset <= next_pc {
                            if !self.loop_headers.is_empty() {
                                nodes.push(make_if(
                                    condition.clone(),
                                    vec![Node::Continue],
                                    Vec::new(),
                                ));
                                pc = target;
                                continue;
                            }
                        }
                        if goto_target <= pc {
                            // javac `while (cond) { ... }`: condition at the top,
                            // unconditional branch back at the bottom.
                            self.loop_headers.push(goto_target);
                            let body = self.build(next_pc, goto.insn.offset, depth + 1);
                            self.loop_headers.pop();
                            nodes.push(Node::While {
                                condition: negate(condition),
                                body,
                            });
                            pc = target;
                            continue;
                        }
                        if goto_target > target && goto_target > end {
                            // The fall-through arm escapes the region being built
                            // (commonly a loop exit in short-circuit logic). Its
                            // counterpart is the continuation, not an else branch:
                            // structuring it as an if/else re-reads the continuation
                            // and can duplicate a loop body exponentially.
                            let mut then_body = self.build(next_pc, goto.insn.offset, depth + 1);
                            then_body.push(Node::Break);
                            nodes.push(make_if(condition.clone(), then_body, Vec::new()));
                            pc = target;
                            continue;
                        }
                        if goto_target > target {
                            let then_value = goto.stack_after.last().cloned();
                            let else_value = self
                                .steps
                                .iter()
                                .filter(|candidate| {
                                    candidate.insn.offset >= target
                                        && candidate.insn.offset < goto_target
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
                                    if let (Some(operator), Some(base)) = (
                                        bin_op_from_opcode(join_op),
                                        step.stack_after.last().cloned(),
                                    ) {
                                        value =
                                            Expr::Bin(operator, Box::new(base), Box::new(value));
                                        assign_pc =
                                            goto_target.saturating_add(join.insn.size as u16);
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
                                let returns_folded_value =
                                    self.step(assign_pc).is_some_and(|join| {
                                        join.emitted.iter().any(|statement| {
                                            matches!(
                                                statement,
                                                Stmt::Return(Some(Expr::Ternary { .. }))
                                            )
                                        })
                                    });
                                if returns_folded_value {
                                    // The return at the join already contains this diamond's
                                    // condition. Emitting the now-empty branch as well would
                                    // evaluate a side-effecting condition twice.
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

                    // `a || b || c` short-circuiting into one shared body: every
                    // test up to the body jumps *to* it, and the last one jumps
                    // *past* it.  Fold the whole chain into a single condition,
                    // otherwise each test's escape reads as a separate guard and
                    // the shared body is emitted once per test.
                    if let Some((combined, body_end)) = self.short_circuit_chain(pc, next_pc, target)
                    {
                        let body = self.build(target, body_end, depth + 1);
                        nodes.push(Node::If {
                            condition: combined,
                            then_body: body,
                            else_body: Vec::new(),
                            pattern: None,
                        });
                        pc = body_end;
                        continue;
                    }

                    let then_body = self.build(next_pc, target, depth + 1);
                    nodes.push(make_if(condition.clone(), then_body, Vec::new()));
                    pc = target;
                    continue;
                }

                // Backward conditional branch: do/while, or a break-like exit.
                if target == start {
                    self.loop_headers.push(target);
                    let body = self.build(next_pc, pc, depth + 1);
                    self.loop_headers.pop();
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
                if self.loop_headers.last().copied() == Some(target) {
                    nodes.push(Node::Continue);
                    break;
                }
                self.loop_headers.push(target);
                let body = self.build(target, pc, depth + 1);
                self.loop_headers.pop();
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
                // Where the switch ends is where its case bodies jump to, not
                // the end of the enclosing region: javac emits code after the
                // switch (a trailing `return`, typically) that a `break` skips.
                // The default target is excluded here because javac routinely
                // points it *at* that trailing code.
                let last_case = targets
                    .iter()
                    .copied()
                    .filter(|target| *target < end)
                    .max()
                    .unwrap_or(end);
                targets.push(default);
                targets.sort_unstable();
                targets.dedup();
                // The merge point is where the case bodies end up: take the
                // last branch of each body and pick the target they share.
                let mut case_starts: Vec<u16> = targets.clone();
                case_starts.push(default);
                case_starts.sort_unstable();
                case_starts.dedup();
                let mut exits: HashMap<u16, usize> = HashMap::new();
                for (index, case_start) in case_starts.iter().enumerate() {
                    let case_limit = case_starts
                        .get(index + 1)
                        .copied()
                        .unwrap_or(end)
                        .min(end);
                    let last_branch = self
                        .steps
                        .iter()
                        .filter(|candidate| candidate.insn.offset >= *case_start)
                        .filter(|candidate| candidate.insn.offset < case_limit)
                        .filter(|candidate| {
                            is_goto(effective_op(candidate)) || candidate.cond.is_some()
                        })
                        .max_by_key(|candidate| candidate.insn.offset);
                    if let Some(target) = last_branch.and_then(|candidate| candidate.insn.target) {
                        if target > last_case && target <= end {
                            *exits.entry(target).or_default() += 1;
                        }
                    }
                }
                let merge = exits
                    .into_iter()
                    .max_by_key(|(target, count)| (*count, std::cmp::Reverse(*target)))
                    .map(|(target, _)| target)
                    .unwrap_or(end);
                targets.push(merge.max(default));

                let mut structured_cases = Vec::new();
                let mut switch_end = 0u16;
                let mut case_index = 0usize;
                while case_index < cases.len() {
                    let target = cases[case_index].1;
                    let case_end = targets
                        .iter()
                        .copied()
                        .find(|candidate| *candidate > target)
                        .unwrap_or(merge);
                    let mut keys = vec![cases[case_index].0];
                    let mut next = case_index + 1;
                    while next < cases.len() && cases[next].1 == target {
                        keys.push(cases[next].0);
                        next += 1;
                    }
                    structured_cases.push((keys, self.build(target, case_end, depth + 1)));
                    switch_end = switch_end.max(case_end);
                    case_index = next;
                }
                // javac often points the default target straight at the code
                // after the switch. In that case the default body is *empty*
                // and control simply falls into that trailing code, which is
                // emitted once after the switch rather than duplicated.
                let next_target = targets
                    .iter()
                    .copied()
                    .find(|candidate| *candidate > default)
                    .unwrap_or(end);
                let default_end = if merge == default {
                    merge
                } else if merge > default {
                    next_target.min(merge)
                } else {
                    next_target
                };
                let default_body = self.build(default, default_end, depth + 1);
                nodes.push(Node::Switch {
                    key: step.key.clone().unwrap_or(Expr::Raw("null".into())),
                    cases: structured_cases,
                    default: default_body,
                });
                // Code after the switch is the merge point of all the case
                // bodies, not unreachable: `break` here dropped the method's
                // trailing `return`.  javac often makes that tail *be* the
                // default body (it jumps straight to the shared `return`), in
                // which case it still has to be emitted after the switch for
                // the cases that `break` out of it.
                let switch_end = if merge > step.insn.offset && merge <= end && merge >= default_end
                {
                    merge
                } else {
                    switch_end.max(default_end)
                };
                if switch_end <= pc {
                    break;
                }
                pc = switch_end;
                continue;
            }

            if is_terminator(op)
                && step
                    .emitted
                    .iter()
                    .any(|stmt| matches!(stmt, Stmt::Return(_) | Stmt::Throw(_)))
            {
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

impl Context<'_> {
    /// Rebuild `try { ... } catch (E e) { ... }` from the exception table.
    ///
    /// javac lays a mid-method try out as
    ///
    /// ```text
    /// protected:            <- [start_pc, end_pc)
    ///     ...
    /// end_pc: goto cont     <- skip the handlers
    /// handler_0: ...        <- [handler_pc, cont)
    /// cont: ...
    /// ```
    ///
    /// Several handlers may share one protected range (one clause each). The
    /// previously supported shape only matched a try that covers the whole
    /// method and whose handler runs to the end, which real code rarely does.
    fn try_region(&mut self, start: u16, end: u16) -> Option<(Node, u16)> {
        let mut ranges: Vec<&ExceptionRange> = self
            .exceptions
            .iter()
            .filter(|range| range.start_pc == start && range.catch_type.is_some())
            .collect();
        if ranges.is_empty() {
            return None;
        }
        ranges.sort_by_key(|range| range.handler_pc);
        let protected_end = ranges[0].end_pc;
        if ranges.iter().any(|range| range.end_pc != protected_end) {
            return None;
        }
        if protected_end > end {
            return None;
        }

        // The protected block must be followed by an unconditional jump past the
        // handlers; that jump names the continuation both arms resume at.
        let boundary = self.step(protected_end)?;
        if !is_goto(effective_op(boundary)) {
            return None;
        }
        let continuation = boundary.insn.target?;
        if continuation <= protected_end || continuation > end {
            return None;
        }

        // Each handler opens with `astore <slot>`; that store names the catch
        // parameter and its size gives the body's real start.
        let mut handlers: Vec<(u16, u16, Option<String>, u16)> = Vec::new();
        for (index, range) in ranges.iter().enumerate() {
            let store = self.step(range.handler_pc)?;
            let variable = store.emitted.iter().find_map(|statement| match statement {
                Stmt::Assign {
                    target: AssignTarget::Local(slot),
                    ..
                } => Some(*slot),
                _ => None,
            })?;
            let handler_start = range.handler_pc.saturating_add(store.insn.size as u16);
            let handler_end = match ranges.get(index + 1) {
                Some(next) => next.handler_pc,
                None => continuation,
            };
            if handler_end <= handler_start || handler_end > continuation {
                return None;
            }
            handlers.push((handler_start, handler_end, range.catch_type.clone(), variable));
        }

        let mut catches = Vec::new();
        for (handler_start, handler_end, catch_type, variable) in handlers {
            let body = self.build(handler_start, handler_end, 1);
            catches.push(CatchClause {
                catch_type,
                variable,
                body,
            });
        }

        let protected = self.build(start, protected_end, 1);
        Some((
            Node::TryCatch {
                body: protected,
                catches,
                finally_body: Vec::new(),
            },
            continuation,
        ))
    }
}

impl Context<'_> {
    /// Recognise `a || b || ...` compiled as a chain of tests that all jump to
    /// one shared body, the last of them jumping past it.
    ///
    /// Returns the disjunction of the tests and the offset where the body ends.
    fn short_circuit_chain(&self, pc: u16, next_pc: u16, body: u16) -> Option<(Expr, u16)> {
        let mut terms: Vec<Expr> = vec![self.step(pc)?.cond.clone()?];
        let mut scan = next_pc;
        let mut body_end = None;
        let mut guard = 0usize;
        while scan < body && guard < 4096 {
            guard += 1;
            let step = self.step(scan)?;
            let step_next = scan.checked_add(step.insn.size as u16)?;
            match &step.cond {
                Some(condition) => {
                    let target = step.insn.target.unwrap_or(step_next);
                    if target == body {
                        terms.push(condition.clone());
                    } else if step_next == body && target > body {
                        // Last test: falls into the body when it is not taken.
                        terms.push(negate(condition));
                        body_end = Some(target);
                    } else {
                        return None;
                    }
                }
                // Operands feeding the next test; anything with an effect means
                // this is not a plain condition chain.
                None => {
                    if !step.emitted.is_empty() {
                        return None;
                    }
                }
            }
            scan = step_next;
        }
        let body_end = body_end?;
        Some((terms.into_iter().reduce(|left, right| Expr::Bin(BinOp::CondOr, Box::new(left), Box::new(right)))?, body_end))
    }
}

/// Turn a forward conditional branch into a Java `if`.
///
/// Bytecode branches to `target` when `condition` is true. javac uses that
/// branch to skip the source-level `then` body, so the natural Java condition
/// is the inverse and the fall-through code is the `then` body.
fn make_if(condition: Expr, fallthrough: Vec<Node>, target: Vec<Node>) -> Node {
    Node::If {
        condition: negate(&condition),
        then_body: fallthrough,
        else_body: target,
        pattern: None,
    }
}

/// Pick the ternary branches that line up with the source-level condition.
/// The branch target is the bytecode-level `else` value, while fall-through is
/// the value selected when the inverse of the jump condition holds.
fn branch_values(condition: &Expr, fallthrough: Expr, target: Expr) -> (Expr, Expr, Expr) {
    (negate(condition), fallthrough, target)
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
    structure_inner(steps, locals, code_length, &[])
}

fn structure_inner(
    steps: &[Step],
    locals: &[LocalInfo],
    code_length: u16,
    exceptions: &[ExceptionRange],
) -> Vec<Node> {
    let by_offset = steps
        .iter()
        .enumerate()
        .map(|(index, step)| (step.insn.offset, index))
        .collect();
    let mut context = Context {
        steps,
        by_offset,
        exceptions,
        patches: HashMap::new(),
        loop_headers: Vec::new(),
    };
    let mut nodes = context.build(0, code_length, 0);
    prune_empty_conditionals(&mut nodes);
    recognize_for_each(&mut nodes, locals);
    recognize_instanceof_patterns(&mut nodes);
    collapse_return_ternaries(&mut nodes);
    nodes
}

/// Structure the one-protected-region, all-paths-return shape javac emits for
/// simple `try`/`catch` methods. More complicated regions deliberately fall
/// back to linear control flow rather than risking an incorrect rewrite.
pub fn structure_with_exceptions(
    steps: &[Step],
    locals: &[LocalInfo],
    code_length: u16,
    exceptions: &[ExceptionRange],
) -> Vec<Node> {
    if let Some(mut nodes) = simple_try_catch(steps, code_length, exceptions)
        .or_else(|| simple_try_finally(steps, code_length, exceptions))
    {
        recognize_for_each(&mut nodes, locals);
        recognize_instanceof_patterns(&mut nodes);
        collapse_return_ternaries(&mut nodes);
        return nodes;
    }
    structure_inner(steps, locals, code_length, exceptions)
}

fn simple_try_catch(
    steps: &[Step],
    code_length: u16,
    exceptions: &[ExceptionRange],
) -> Option<Vec<Node>> {
    if exceptions.len() != 1 {
        return None;
    }
    let range = exceptions.first()?;
    if range.start_pc != 0 || range.catch_type.is_none() {
        return None;
    }

    let by_offset: HashMap<u16, usize> = steps
        .iter()
        .enumerate()
        .map(|(index, step)| (step.insn.offset, index))
        .collect();
    let handler_index = *by_offset.get(&range.handler_pc)?;
    let handler = steps.get(handler_index)?;
    if handler.insn.offset != range.handler_pc {
        return None;
    }
    let variable = handler
        .emitted
        .iter()
        .find_map(|statement| match statement {
            Stmt::Assign {
                target: AssignTarget::Local(slot),
                ..
            } => Some(*slot),
            _ => None,
        })?;

    // In the simple shape the protected region ends in a return/throw, and the
    // handler starts immediately after that instruction. javac commonly makes
    // the exception range end at the return opcode rather than after it.
    let mut try_end = range.end_pc;
    if let Some(index) = by_offset.get(&range.end_pc) {
        let boundary = &steps[*index];
        if is_terminator(effective_op(boundary)) {
            try_end = boundary
                .insn
                .offset
                .saturating_add(boundary.insn.size as u16);
        }
    }
    if try_end != range.handler_pc {
        return None;
    }

    // This initial matcher intentionally requires the handler to reach the end
    // of the method. Shared continuations and finally duplication need a real
    // CFG-region analysis and are left to the fallback.
    let last = steps.last()?;
    if last.insn.offset.saturating_add(last.insn.size as u16) != code_length
        || !last
            .emitted
            .iter()
            .any(|statement| matches!(statement, Stmt::Return(_) | Stmt::Throw(_)))
    {
        return None;
    }

    let mut context = Context {
        steps,
        by_offset,
        exceptions: &[],
        patches: HashMap::new(),
        loop_headers: Vec::new(),
    };
    let body = context.build(range.start_pc, try_end, 0);
    let handler_start = handler.insn.offset.saturating_add(handler.insn.size as u16);
    let catch_body = context.build(handler_start, code_length, 0);
    if catch_body.is_empty() {
        return None;
    }

    Some(vec![Node::TryCatch {
        body,
        catches: vec![CatchClause {
            catch_type: range.catch_type.clone(),
            variable,
            body: catch_body,
        }],
        finally_body: Vec::new(),
    }])
}

/// Recognize javac's straight-line `finally` duplication:
///
/// ```text
/// try-body
/// finally-copy
/// continuation
/// catch-all: store throwable; finally-copy; rethrow
/// ```
///
/// The byte-for-byte copy check keeps this conservative. Finally regions with
/// their own branches or nested exception handlers remain on the fallback path.
fn simple_try_finally(
    steps: &[Step],
    code_length: u16,
    exceptions: &[ExceptionRange],
) -> Option<Vec<Node>> {
    if exceptions.len() != 1 {
        return None;
    }
    let range = exceptions.first()?;
    if range.start_pc != 0 || range.catch_type.is_some() {
        return None;
    }

    let by_offset: HashMap<u16, usize> = steps
        .iter()
        .enumerate()
        .map(|(index, step)| (step.insn.offset, index))
        .collect();
    let handler_index = *by_offset.get(&range.handler_pc)?;
    let handler = steps.get(handler_index)?;
    let variable = handler
        .emitted
        .iter()
        .find_map(|statement| match statement {
            Stmt::Assign {
                target: AssignTarget::Local(slot),
                ..
            } => Some(*slot),
            _ => None,
        })?;

    let throw_index = steps.len().checked_sub(1)?;
    let throw = steps.get(throw_index)?;
    if throw.insn.offset.saturating_add(throw.insn.size as u16) != code_length
        || !throw.emitted.iter().any(|statement| {
            matches!(
                statement,
                Stmt::Throw(value) if matches!(value, Expr::Local(slot) if *slot == variable)
            )
        })
    {
        return None;
    }
    let load_index = throw_index.checked_sub(1)?;
    if load_index <= handler_index {
        return None;
    }

    let copy_start = handler_index + 1;
    let copy_len = load_index.checked_sub(copy_start)?;
    if copy_len == 0 {
        return None;
    }
    let normal_start = *by_offset.get(&range.end_pc)?;
    if normal_start.checked_add(copy_len)? > steps.len() {
        return None;
    }

    for offset in 0..copy_len {
        let normal = &steps[normal_start + offset];
        let copied = &steps[copy_start + offset];
        if normal.insn.op != copied.insn.op
            || normal.insn.operands != copied.insn.operands
            || normal.insn.size != copied.insn.size
            || normal.insn.target.is_some()
            || copied.insn.target.is_some()
            || !normal.insn.switch_cases.is_empty()
            || !copied.insn.switch_cases.is_empty()
        {
            return None;
        }
    }

    let last_copy = &steps[normal_start + copy_len - 1];
    let normal_finally_end = last_copy
        .insn
        .offset
        .saturating_add(last_copy.insn.size as u16);
    if normal_finally_end > range.handler_pc {
        return None;
    }

    let mut context = Context {
        steps,
        by_offset,
        exceptions: &[],
        patches: HashMap::new(),
        loop_headers: Vec::new(),
    };
    let mut body = context.build(range.start_pc, range.end_pc, 0);
    let finally_body = context.build(range.end_pc, normal_finally_end, 0);
    let continuation = context.build(normal_finally_end, range.handler_pc, 0);
    if finally_body.is_empty() {
        return None;
    }

    // javac stores a returned value before the inlined finally copy and loads
    // it afterwards. Moving a bare `return local` back into the try is both
    // semantics-preserving and necessary for the local declaration to be in
    // scope in the emitted Java.
    let returned_local = match continuation.as_slice() {
        [Node::Simple(statements)] => match statements.as_slice() {
            [Stmt::Return(Some(Expr::Local(slot)))] => Some(*slot),
            _ => None,
        },
        _ => None,
    };
    let tail_assigns_return = returned_local.is_some_and(|slot| {
        matches!(
            body.last(),
            Some(Node::Simple(statements))
                if matches!(
                    statements.last(),
                    Some(Stmt::Assign {
                        target: AssignTarget::Local(local),
                        ..
                    }) if *local == slot
                )
        )
    });
    let mut continuation = continuation;
    if tail_assigns_return {
        let return_value = body.last().and_then(|node| match node {
            Node::Simple(statements) => statements.last().and_then(|statement| match statement {
                Stmt::Assign { value, .. } => Some(value.clone()),
                _ => None,
            }),
            _ => None,
        });
        if let (Some(Node::Simple(statements)), Some(return_value)) =
            (body.last_mut(), return_value)
        {
            if let Some(statement) = statements.last_mut() {
                *statement = Stmt::Return(Some(return_value));
            }
        } else {
            body.extend(std::mem::take(&mut continuation));
        }
        continuation = Vec::new();
    }

    let mut nodes = vec![Node::TryCatch {
        body,
        catches: Vec::new(),
        finally_body,
    }];
    nodes.extend(continuation);
    Some(nodes)
}

/// Drop `if (cond) {}` shells.
///
/// When a branch diamond folds into an expression, the two arms are consumed by
/// the ternary and the interval builder is left with a conditional whose both
/// bodies are empty.  The condition is still evaluated by the ternary, so the
/// shell carries no meaning and only renders as an empty block.
fn prune_empty_conditionals(nodes: &mut Vec<Node>) {
    for node in nodes.iter_mut() {
        match node {
            Node::If {
                then_body,
                else_body,
                ..
            } => {
                prune_empty_conditionals(then_body);
                prune_empty_conditionals(else_body);
            }
            Node::While { body, .. } | Node::ForEach { body, .. } => {
                prune_empty_conditionals(body);
            }
            Node::Switch {
                cases, default, ..
            } => {
                for (_, body) in cases.iter_mut() {
                    prune_empty_conditionals(body);
                }
                prune_empty_conditionals(default);
            }
            Node::TryCatch {
                body,
                catches,
                finally_body,
            } => {
                prune_empty_conditionals(body);
                for catch in catches.iter_mut() {
                    prune_empty_conditionals(&mut catch.body);
                }
                prune_empty_conditionals(finally_body);
            }
            _ => {}
        }
    }
    nodes.retain(|node| {
        !matches!(
            node,
            Node::If {
                then_body,
                else_body,
                ..
            } if then_body.is_empty() && else_body.is_empty()
        )
    });
}

fn recognize_for_each(nodes: &mut Vec<Node>, locals: &[LocalInfo]) {
    // Rewrite inner loops first. Nested enhanced-for loops place the inner
    // iterator initialization inside the outer loop body.
    for node in nodes.iter_mut() {
        match node {
            Node::While { body, .. } | Node::ForEach { body, .. } => {
                recognize_for_each(body, locals)
            }
            Node::If {
                then_body,
                else_body,
                ..
            } => {
                recognize_for_each(then_body, locals);
                recognize_for_each(else_body, locals);
            }
            Node::TryCatch {
                body,
                catches,
                finally_body,
            } => {
                recognize_for_each(body, locals);
                for catch in catches {
                    recognize_for_each(&mut catch.body, locals);
                }
                recognize_for_each(finally_body, locals);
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

    let mut index = 0usize;
    while index < nodes.len() {
        let candidate = match &nodes[index] {
            Node::While { condition, body } => {
                foreach_parts(condition, body, locals).map(|(iterator, variable)| {
                    (iterator, variable, iterator_used_in_body(body, iterator))
                })
            }
            _ => None,
        };

        let mut converted = false;
        if let Some((iterator, variable, used_in_body)) = candidate {
            if !used_in_body
                && !iterator_used_after(nodes, index, iterator)
                && let Some(iterable) = take_iterator_initializer(nodes, index, iterator)
            {
                let old = std::mem::replace(&mut nodes[index], Node::Break);
                if let Node::While { mut body, .. } = old {
                    if let Some(Node::Simple(statements)) = body.first_mut() {
                        statements.remove(0);
                    }
                    body.retain(
                        |node| !matches!(node, Node::Simple(statements) if statements.is_empty()),
                    );
                    nodes[index] = Node::ForEach {
                        variable,
                        iterable,
                        body,
                    };
                    converted = true;
                }
            }
        }

        if !converted {
            let array_candidate = match &nodes[index] {
                Node::While { condition, body } => array_foreach_parts(condition, body),
                _ => None,
            };
            if let Some((array, bound, loop_index, variable, reduced_body)) = array_candidate {
                let temporaries_used = [array, bound, loop_index, variable]
                    .iter()
                    .any(|slot| iterator_used_after(nodes, index, *slot));
                if !temporaries_used
                    && let Some(iterable) =
                        take_array_initializer(nodes, index, array, bound, loop_index)
                {
                    nodes[index] = Node::ForEach {
                        variable,
                        iterable,
                        body: reduced_body,
                    };
                }
            }
        }
        index += 1;
    }

    nodes.retain(|node| !matches!(node, Node::Simple(statements) if statements.is_empty()));
}

fn foreach_parts(condition: &Expr, body: &[Node], locals: &[LocalInfo]) -> Option<(u16, u16)> {
    let condition = match condition {
        Expr::Cmp { left, right, .. } if matches!(&**right, Expr::Const(IConst::Bool(false))) => {
            &**left
        }
        other => other,
    };
    let iterator = match invocation_receiver(strip_casts(condition), "hasNext") {
        Some(Expr::Local(index)) => *index,
        _ => return None,
    };

    let first = match body.first() {
        Some(Node::Simple(statements)) => statements.first(),
        _ => None,
    };
    let variable = match first {
        Some(Stmt::Assign {
            target: AssignTarget::Local(index),
            value,
        }) => {
            let mut descriptors = locals
                .iter()
                .filter(|variable| variable.index == *index)
                .map(|variable| variable.descriptor.as_str())
                .collect::<Vec<_>>();
            descriptors.sort_unstable();
            descriptors.dedup();
            let value = descriptors
                .iter()
                .find_map(|descriptor| strip_foreach_value_wrappers(value, descriptor))?;
            match invocation_receiver(value, "next") {
                Some(Expr::Local(next_iterator)) if *next_iterator == iterator => *index,
                _ => return None,
            }
        }
        _ => return None,
    };
    Some((iterator, variable))
}

/// Match javac's array enhanced-for shape and return a body with the element
/// load and index increment removed. The returned tuple is
/// `(array temp, bound temp, index temp, element variable, reduced body)`.
fn array_foreach_parts(condition: &Expr, body: &[Node]) -> Option<(u16, u16, u16, u16, Vec<Node>)> {
    let (loop_index, bound) = match condition {
        Expr::Cmp {
            op: CmpOp::Lt,
            left,
            right,
            ..
        } => match (&**left, &**right) {
            (Expr::Local(index), Expr::Local(bound)) => (*index, *bound),
            _ => return None,
        },
        _ => return None,
    };

    let first = match body.first() {
        Some(Node::Simple(statements)) => statements.first(),
        _ => None,
    };
    let (variable, array) = match first {
        Some(Stmt::Assign {
            target: AssignTarget::Local(variable),
            value: Expr::ArrayLoad { array, index, .. },
        }) => match (&**array, &**index) {
            (Expr::Local(array), Expr::Local(index)) if *index == loop_index => (*variable, *array),
            _ => return None,
        },
        _ => return None,
    };

    let last = body.iter().rev().find_map(|node| match node {
        Node::Simple(statements) => statements.last(),
        _ => None,
    });
    if !matches!(
        last,
        Some(Stmt::Increment { local, delta: 1 }) if *local == loop_index
    ) {
        return None;
    }

    let mut reduced = body.to_vec();
    if let Some(Node::Simple(statements)) = reduced.first_mut() {
        statements.remove(0);
    }
    for node in reduced.iter_mut().rev() {
        if let Node::Simple(statements) = node {
            if !statements.is_empty() {
                statements.pop();
                break;
            }
        }
    }
    reduced.retain(|node| !matches!(node, Node::Simple(statements) if statements.is_empty()));

    if nodes_use_local(&reduced, array)
        || nodes_use_local(&reduced, bound)
        || nodes_use_local(&reduced, loop_index)
        || nodes_assign_local(&reduced, array)
        || nodes_assign_local(&reduced, bound)
        || nodes_assign_local(&reduced, loop_index)
    {
        return None;
    }
    Some((array, bound, loop_index, variable, reduced))
}

/// Remove the three initializer statements javac emits before an array
/// enhanced-for loop: array copy, cached length, and zero index.
fn take_array_initializer(
    nodes: &mut [Node],
    while_index: usize,
    array: u16,
    bound: u16,
    loop_index: u16,
) -> Option<Expr> {
    for prior_index in (0..while_index).rev() {
        match &mut nodes[prior_index] {
            Node::Simple(statements) if statements.is_empty() => continue,
            Node::Simple(statements) => {
                if statements.len() < 3 {
                    return None;
                }
                let start = statements.len() - 3;
                let matches_shape = match &statements[start..] {
                    [copy, length, zero] => {
                        let copies_array = matches!(
                            copy,
                            Stmt::Assign {
                                target: AssignTarget::Local(slot),
                                ..
                            } if *slot == array
                        );
                        let length_matches = matches!(
                            length,
                            Stmt::Assign {
                                target: AssignTarget::Local(slot),
                                value: Expr::ArrayLength(inner),
                            } if *slot == bound && matches!(&**inner, Expr::Local(local) if *local == array)
                        );
                        let zero_matches = matches!(
                            zero,
                            Stmt::Assign {
                                target: AssignTarget::Local(slot),
                                value: Expr::Const(IConst::Int(0)),
                            } if *slot == loop_index
                        );
                        copies_array && length_matches && zero_matches
                    }
                    _ => false,
                };
                if !matches_shape {
                    return None;
                }
                let Some(Stmt::Assign {
                    value: iterable, ..
                }) = statements.get(start).cloned()
                else {
                    return None;
                };
                statements.truncate(start);
                return Some(iterable);
            }
            _ => return None,
        }
    }
    None
}

fn invocation_receiver<'a>(expression: &'a Expr, expected: &str) -> Option<&'a Expr> {
    match expression {
        Expr::Invoke {
            name,
            receiver: Some(receiver),
            args,
            ..
        } if name == expected && args.is_empty() => Some(receiver),
        _ => None,
    }
}

fn strip_casts(mut expression: &Expr) -> &Expr {
    while let Expr::Cast { expr, .. } = expression {
        expression = expr;
    }
    expression
}

/// Strip only the wrappers javac adds for the loop variable's own type.
/// A cast to another type can be an explicit user downcast and must keep the
/// loop in indexed/iterator form rather than changing its runtime behavior.
fn strip_foreach_value_wrappers<'a>(
    mut expression: &'a Expr,
    mut expected_descriptor: &str,
) -> Option<&'a Expr> {
    loop {
        if let Expr::Cast { expr, ty } = expression {
            let cast_descriptor = if ty.starts_with('[') {
                ty.clone()
            } else {
                format!("L{ty};")
            };
            if cast_descriptor != expected_descriptor {
                return None;
            }
            expression = expr;
            continue;
        }

        let unboxing = match expression {
            Expr::Invoke {
                name,
                args,
                receiver: Some(receiver),
                ..
            } if args.is_empty() => match name.as_str() {
                "intValue" => Some(("I", "Ljava/lang/Integer;", receiver)),
                "longValue" => Some(("J", "Ljava/lang/Long;", receiver)),
                "doubleValue" => Some(("D", "Ljava/lang/Double;", receiver)),
                "floatValue" => Some(("F", "Ljava/lang/Float;", receiver)),
                "booleanValue" => Some(("Z", "Ljava/lang/Boolean;", receiver)),
                "byteValue" => Some(("B", "Ljava/lang/Byte;", receiver)),
                "charValue" => Some(("C", "Ljava/lang/Character;", receiver)),
                "shortValue" => Some(("S", "Ljava/lang/Short;", receiver)),
                _ => None,
            },
            _ => None,
        };
        let Some((primitive, wrapper, receiver)) = unboxing else {
            return Some(expression);
        };
        if primitive != expected_descriptor {
            return None;
        }
        expected_descriptor = wrapper;
        expression = receiver;
    }
}

/// Remove the immediately preceding `iterator = iterable.iterator()` statement.
/// javac keeps it in the same linear statement group as earlier setup code, so
/// only the final statement of a preceding simple node is eligible.
fn take_iterator_initializer(
    nodes: &mut [Node],
    while_index: usize,
    iterator: u16,
) -> Option<Expr> {
    for prior_index in (0..while_index).rev() {
        match &mut nodes[prior_index] {
            Node::Simple(statements) if statements.is_empty() => continue,
            Node::Simple(statements) => {
                let is_initializer = matches!(
                    statements.last(),
                    Some(Stmt::Assign {
                        target: AssignTarget::Local(slot),
                        value: Expr::Invoke { name, args, .. },
                    }) if *slot == iterator && name == "iterator" && args.is_empty()
                );
                if !is_initializer {
                    return None;
                }
                let Some(Stmt::Assign { value, .. }) = statements.pop() else {
                    return None;
                };
                let Expr::Invoke {
                    receiver: Some(receiver),
                    ..
                } = value
                else {
                    return None;
                };
                return Some(*receiver);
            }
            _ => return None,
        }
    }
    None
}

fn iterator_used_in_body(body: &[Node], iterator: u16) -> bool {
    let mut skipped_next_assignment = false;
    for node in body {
        if !skipped_next_assignment {
            if let Node::Simple(statements) = node {
                skipped_next_assignment = true;
                if statements
                    .iter()
                    .skip(1)
                    .any(|statement| statement_uses_local(statement, iterator))
                {
                    return true;
                }
                continue;
            }
        }
        if node_uses_local(node, iterator) {
            return true;
        }
    }
    false
}

/// A hidden enhanced-for iterator cannot be referenced after the loop. Scan
/// following siblings, stopping at a reassignment because javac may reuse the
/// same slot for a later, independent loop.
fn iterator_used_after(nodes: &[Node], index: usize, iterator: u16) -> bool {
    for node in &nodes[index + 1..] {
        if node_uses_local(node, iterator) {
            return true;
        }
        if node_overwrites_local(node, iterator) {
            return false;
        }
    }
    false
}

fn node_overwrites_local(node: &Node, slot: u16) -> bool {
    match node {
        Node::Simple(statements) => statements.iter().any(|statement| {
            matches!(
                statement,
                Stmt::Assign {
                    target: AssignTarget::Local(index),
                    ..
                } if *index == slot
            )
        }),
        _ => false,
    }
}

fn nodes_assign_local(nodes: &[Node], slot: u16) -> bool {
    nodes.iter().any(|node| node_assigns_local(node, slot))
}

/// Slots whose declaration must be hoisted out of a `try` block.
///
/// A local assigned inside `try { ... }` is printed as a declaration of that
/// block, but javac's scope for it is the whole method: when a handler is the
/// only path that skips the assignment, the code after the `try` still reads
/// it.  Declaring those outside keeps the output compiling.
pub fn try_scoped_declarations(nodes: &[Node]) -> Vec<u16> {
    let mut slots = std::collections::HashSet::new();
    collect_try_assigned_slots(nodes, &mut slots);
    let mut result: Vec<u16> = slots
        .into_iter()
        .filter(|slot| nodes_use_local(nodes, *slot))
        .collect();
    result.sort_unstable();
    result
}

fn collect_try_assigned_slots(nodes: &[Node], slots: &mut std::collections::HashSet<u16>) {
    for node in nodes {
        match node {
            Node::TryCatch {
                body,
                catches,
                finally_body,
            } => {
                collect_assigned_slots(body, slots);
                for catch in catches {
                    collect_assigned_slots(&catch.body, slots);
                }
                collect_assigned_slots(finally_body, slots);
            }
            Node::If {
                then_body,
                else_body,
                ..
            } => {
                collect_try_assigned_slots(then_body, slots);
                collect_try_assigned_slots(else_body, slots);
            }
            Node::While { body, .. } | Node::ForEach { body, .. } => {
                collect_try_assigned_slots(body, slots);
            }
            Node::Switch { cases, default, .. } => {
                for (_, body) in cases {
                    collect_try_assigned_slots(body, slots);
                }
                collect_try_assigned_slots(default, slots);
            }
            _ => {}
        }
    }
}

fn collect_assigned_slots(nodes: &[Node], slots: &mut std::collections::HashSet<u16>) {
    for node in nodes {
        match node {
            Node::Simple(statements) => {
                for statement in statements {
                    if let Stmt::Assign {
                        target: AssignTarget::Local(slot),
                        ..
                    } = statement
                    {
                        slots.insert(*slot);
                    }
                }
            }
            Node::If {
                then_body,
                else_body,
                ..
            } => {
                collect_assigned_slots(then_body, slots);
                collect_assigned_slots(else_body, slots);
            }
            Node::While { body, .. } | Node::ForEach { body, .. } => {
                collect_assigned_slots(body, slots);
            }
            Node::Switch { cases, default, .. } => {
                for (_, body) in cases {
                    collect_assigned_slots(body, slots);
                }
                collect_assigned_slots(default, slots);
            }
            Node::TryCatch {
                body,
                catches,
                finally_body,
            } => {
                collect_assigned_slots(body, slots);
                for catch in catches {
                    collect_assigned_slots(&catch.body, slots);
                }
                collect_assigned_slots(finally_body, slots);
            }
            _ => {}
        }
    }
}

fn node_assigns_local(node: &Node, slot: u16) -> bool {
    match node {
        Node::Simple(statements) => statements.iter().any(|statement| {
            matches!(
                statement,
                Stmt::Assign {
                    target: AssignTarget::Local(index),
                    ..
                } if *index == slot
            ) || matches!(
                statement,
                Stmt::Increment { local, .. } if *local == slot
            )
        }),
        Node::If {
            then_body,
            else_body,
            ..
        } => nodes_assign_local(then_body, slot) || nodes_assign_local(else_body, slot),
        Node::While { body, .. } | Node::ForEach { body, .. } => nodes_assign_local(body, slot),
        Node::TryCatch {
            body,
            catches,
            finally_body,
        } => {
            nodes_assign_local(body, slot)
                || catches
                    .iter()
                    .any(|catch| nodes_assign_local(&catch.body, slot))
                || nodes_assign_local(finally_body, slot)
        }
        Node::Switch { cases, default, .. } => {
            cases.iter().any(|(_, body)| nodes_assign_local(body, slot))
                || nodes_assign_local(default, slot)
        }
        Node::Break | Node::Continue => false,
    }
}

fn node_uses_local(node: &Node, slot: u16) -> bool {
    match node {
        Node::Simple(statements) => statements
            .iter()
            .any(|statement| statement_uses_local(statement, slot)),
        Node::If {
            condition,
            then_body,
            else_body,
            ..
        } => {
            expr_uses_local(condition, slot)
                || nodes_use_local(then_body, slot)
                || nodes_use_local(else_body, slot)
        }
        Node::While { condition, body } => {
            expr_uses_local(condition, slot) || nodes_use_local(body, slot)
        }
        Node::ForEach {
            variable,
            iterable,
            body,
        } => *variable == slot || expr_uses_local(iterable, slot) || nodes_use_local(body, slot),
        Node::TryCatch {
            body,
            catches,
            finally_body,
        } => {
            nodes_use_local(body, slot)
                || catches
                    .iter()
                    .any(|catch| catch.variable == slot || nodes_use_local(&catch.body, slot))
                || nodes_use_local(finally_body, slot)
        }
        Node::Switch {
            key,
            cases,
            default,
        } => {
            expr_uses_local(key, slot)
                || cases.iter().any(|(_, body)| nodes_use_local(body, slot))
                || nodes_use_local(default, slot)
        }
        Node::Break | Node::Continue => false,
    }
}

fn nodes_use_local(nodes: &[Node], slot: u16) -> bool {
    nodes.iter().any(|node| node_uses_local(node, slot))
}

fn statement_uses_local(statement: &Stmt, slot: u16) -> bool {
    match statement {
        Stmt::Expression(expression) | Stmt::Throw(expression) => expr_uses_local(expression, slot),
        Stmt::Assign { target, value } => {
            let target_uses = match target {
                AssignTarget::Local(_) => false,
                AssignTarget::Field { receiver, .. } => receiver
                    .as_deref()
                    .is_some_and(|receiver| expr_uses_local(receiver, slot)),
                AssignTarget::Array { array, index, .. } => {
                    expr_uses_local(array, slot) || expr_uses_local(index, slot)
                }
            };
            target_uses || expr_uses_local(value, slot)
        }
        Stmt::Increment { local, .. } => *local == slot,
        Stmt::Return(value) => value
            .as_ref()
            .is_some_and(|value| expr_uses_local(value, slot)),
        Stmt::MonitorEnter(expression) | Stmt::MonitorExit(expression) => {
            expr_uses_local(expression, slot)
        }
        Stmt::Nop => false,
    }
}

fn expr_uses_local(expression: &Expr, slot: u16) -> bool {
    match expression {
        Expr::Const(_) | Expr::Raw(_) => false,
        Expr::Local(index) => *index == slot,
        Expr::PostIncrement(index) => *index == slot,
        Expr::Field { receiver, .. } => receiver
            .as_deref()
            .is_some_and(|receiver| expr_uses_local(receiver, slot)),
        Expr::ArrayLoad { array, index, .. } => {
            expr_uses_local(array, slot) || expr_uses_local(index, slot)
        }
        Expr::ArrayLength(array) => expr_uses_local(array, slot),
        Expr::Bin(_, left, right) => expr_uses_local(left, slot) || expr_uses_local(right, slot),
        Expr::Cmp { left, right, .. } => {
            expr_uses_local(left, slot) || expr_uses_local(right, slot)
        }
        Expr::Truthy(inner) | Expr::Neg(inner) | Expr::BitNot(inner) => {
            expr_uses_local(inner, slot)
        }
        Expr::Cast { expr, .. } | Expr::InstanceOf { expr, .. } => expr_uses_local(expr, slot),
        Expr::New { args, .. } => args.iter().any(|argument| expr_uses_local(argument, slot)),
        Expr::NewArray { dimensions, .. } => dimensions
            .iter()
            .any(|dimension| expr_uses_local(dimension, slot)),
        Expr::ArrayInitializer { values, .. } => {
            values.iter().any(|value| expr_uses_local(value, slot))
        }
        Expr::Invoke { receiver, args, .. } => {
            receiver
                .as_deref()
                .is_some_and(|receiver| expr_uses_local(receiver, slot))
                || args.iter().any(|argument| expr_uses_local(argument, slot))
        }
        Expr::Lambda { captures, .. } => captures
            .iter()
            .any(|capture| expr_uses_local(capture, slot)),
        Expr::Ternary {
            condition,
            then,
            otherwise,
        } => {
            expr_uses_local(condition, slot)
                || expr_uses_local(then, slot)
                || expr_uses_local(otherwise, slot)
        }
    }
}

fn returned_expression(node: &Node) -> Option<Expr> {
    match node {
        Node::Simple(statements) => match statements.as_slice() {
            [Stmt::Return(Some(expression))] => Some(expression.clone()),
            _ => None,
        },
        _ => None,
    }
}

fn collapse_return_ternaries(nodes: &mut Vec<Node>) {
    for node in nodes.iter_mut() {
        match node {
            Node::While { body, .. } | Node::ForEach { body, .. } => {
                collapse_return_ternaries(body);
            }
            Node::TryCatch {
                body,
                catches,
                finally_body,
            } => {
                collapse_return_ternaries(body);
                for catch in catches {
                    collapse_return_ternaries(&mut catch.body);
                }
                collapse_return_ternaries(finally_body);
            }
            Node::Switch { cases, default, .. } => {
                for (_, body) in cases {
                    collapse_return_ternaries(body);
                }
                collapse_return_ternaries(default);
            }
            Node::If {
                then_body,
                else_body,
                ..
            } => {
                collapse_return_ternaries(then_body);
                collapse_return_ternaries(else_body);
            }
            Node::Simple(_) | Node::Break | Node::Continue => {}
        }
    }

    let mut index = 0usize;
    while index + 1 < nodes.len() {
        let replacement = match (&nodes[index], &nodes[index + 1]) {
            (
                Node::If {
                    condition,
                    then_body,
                    else_body,
                    pattern: None,
                },
                tail,
            ) if else_body.is_empty() && then_body.len() == 1 => {
                let then = returned_expression(&then_body[0]);
                let otherwise = returned_expression(tail);
                then.zip(otherwise).and_then(|(then, otherwise)| {
                    if !matches!(then, Expr::Const(_)) || !matches!(otherwise, Expr::Const(_)) {
                        return None;
                    }
                    Some(Node::Simple(vec![Stmt::Return(Some(Expr::Ternary {
                        condition: Box::new(condition.clone()),
                        then: Box::new(then),
                        otherwise: Box::new(otherwise),
                    }))]))
                })
            }
            _ => None,
        };
        if let Some(replacement) = replacement {
            nodes[index] = replacement;
            nodes.remove(index + 1);
        } else {
            index += 1;
        }
    }
}

fn recognize_instanceof_patterns(nodes: &mut Vec<Node>) {
    for node in nodes.iter_mut() {
        match node {
            Node::While { body, .. } | Node::ForEach { body, .. } => {
                recognize_instanceof_patterns(body);
            }
            Node::TryCatch {
                body,
                catches,
                finally_body,
            } => {
                recognize_instanceof_patterns(body);
                for catch in catches {
                    recognize_instanceof_patterns(&mut catch.body);
                }
                recognize_instanceof_patterns(finally_body);
            }
            Node::Switch { cases, default, .. } => {
                for (_, body) in cases {
                    recognize_instanceof_patterns(body);
                }
                recognize_instanceof_patterns(default);
            }
            Node::If {
                then_body,
                else_body,
                ..
            } => {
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
                value:
                    Expr::Cast {
                        expr: casted,
                        ty: cast_type,
                    },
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
