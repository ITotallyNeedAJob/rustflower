//! Java AST and pretty printer.
//!
//! The correctness bar is mechanical: generated source must recompile with
//! javac. That is the primary differential-test metric against Vineflower.

pub mod decompile;
pub mod types;

pub use decompile::{print_class, print_class_with_unknown, referenced_class_names, watermark};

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
            indent: IndentStyle::Spaces(3),
            emit_line_numbers: false,
        }
    }
}
