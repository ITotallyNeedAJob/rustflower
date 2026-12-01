use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, ValueEnum};

#[derive(Parser)]
#[command(name = "sigclean", version, about = "Scan and sanitize malformed Signature attributes")]
struct Cli {
    /// Class file or jar to inspect
    input: PathBuf,

    /// Where to write the cleaned artifact
    #[arg(short, long)]
    output: Option<PathBuf>,

    #[arg(long, value_enum, default_value_t = Policy::Report)]
    policy: Policy,
}

#[derive(ValueEnum, Clone, Copy, Debug)]
enum Policy {
    Report,
    Strip,
    Truncate,
    Reconstruct,
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    println!("sigclean: {}", cli.input.display());
    println!("policy: {:?}", cli.policy);
    println!("status: sanitizer is not implemented yet");

    Ok(())
}
