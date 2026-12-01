//! Bytecode IR, control flow graph, and dataflow analysis.
//!
//! Mirrors the Vineflower pipeline at a high level: flat instruction sequence
//! -> expression stack -> basic blocks -> (in `jvm-structure`) statement graph.

pub mod decode;
pub mod expr;
pub mod lower;

pub use decode::Insn;
pub use expr::*;
pub use lower::Step;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgeKind {
    Fallthrough,
    Jump,
    /// Exceptional edge from a protected range to a handler.
    Exception,
}
