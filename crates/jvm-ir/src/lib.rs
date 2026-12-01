//! Bytecode IR, control flow graph, and dataflow analysis.
//!
//! Mirrors the Vineflower pipeline at a high level: flat instruction sequence
//! -> basic blocks -> CFG -> (later, in `jvm-structure`) statement graph.

/// A decoded instruction before dataflow analysis.
#[derive(Debug, Clone)]
pub struct Instruction {
    pub offset: u16,
    pub opcode: u8,
    /// Decoded operands, already endian-normalized.
    pub operands: Vec<i64>,
}

/// A maximal run of instructions with a single entry and exit.
#[derive(Debug, Clone)]
pub struct BasicBlock {
    pub start: u16,
    pub end: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgeKind {
    Fallthrough,
    Jump,
    /// Exceptional edge from a protected range to a handler.
    Exception,
}
