//! Structured control flow reconstruction.
//!
//! Hybrid strategy:
//! 1. Pattern-match the shapes javac/ECJ emit (pretty output).
//! 2. Fall back to Relooper-style decomposition for irreducible CFGs
//!    produced by flow obfuscators (correct output, labeled break/continue).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StructuringMode {
    /// Prefer readable output; may fail on irreducible CFGs.
    Pretty,
    /// Always succeed, at the cost of labels and goto-like artifacts.
    Robust,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatementKind {
    BasicBlock,
    Sequence,
    If,
    DoLoop,
    Switch,
    TryCatch,
    Finally,
    Synchronized,
    Root,
    DummyExit,
}
