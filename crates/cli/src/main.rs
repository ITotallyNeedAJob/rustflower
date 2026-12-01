use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand, ValueEnum};

#[derive(Parser)]
#[command(name = "rustflower", version, about = "A Rust Java decompiler with signature sanitizing")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Decompile a .class file or .jar archive into Java source
    Decompile {
        input: PathBuf,
        #[arg(long, value_enum, default_value_t = Mode::Pretty)]
        mode: Mode,
    },
    /// Detect and repair malformed Signature attributes
    Clean {
        input: PathBuf,
        output: PathBuf,
        #[arg(long, value_enum, default_value_t = CleanMode::Strip)]
        policy: CleanMode,
    },
}

#[derive(ValueEnum, Clone, Copy, Debug)]
enum Mode {
    Pretty,
    Robust,
}

#[derive(ValueEnum, Clone, Copy, Debug)]
enum CleanMode {
    Report,
    Strip,
    Truncate,
    Reconstruct,
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Command::Decompile { input, mode } => {
            println!("decompile: {} (mode: {mode:?})", input.display());
            println!("status: decompilation passes are not implemented yet");
        }
        Command::Clean {
            input,
            output,
            policy,
        } => {
            println!("clean: {} -> {} (policy: {policy:?})", input.display(), output.display());
            println!("status: sanitizer is not implemented yet");
        }
    }

    Ok(())
}
