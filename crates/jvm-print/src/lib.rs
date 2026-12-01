//! Java AST and pretty printer.
//!
//! The correctness bar is mechanical: generated source must recompile with
//! javac. That is the primary differential-test metric against Vineflower.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndentStyle {
    Spaces(usize),
    Tab,
}

pub struct PrinterOptions {
    pub indent: IndentStyle,
    pub emit_line_numbers: bool,
}

impl Default for PrinterOptions {
    fn default() -> Self {
        Self {
            indent: IndentStyle::Spaces(4),
            emit_line_numbers: false,
        }
    }
}
