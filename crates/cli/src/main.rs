use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use jvm_codec::{ClassFile, Strictness};

#[derive(Parser)]
#[command(
    name = "rustflower",
    version,
    about = "A Rust Java decompiler with signature sanitizing"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Decompile a .class file or a directory of .class files into Java source
    Decompile {
        input: PathBuf,
        #[arg(long, value_enum, default_value_t = Mode::Pretty)]
        mode: Mode,
        #[arg(long, short, default_value = "decompiled")]
        out: PathBuf,
    },
    /// Detect and repair malformed Signature attributes
    Clean {
        input: PathBuf,
        output: PathBuf,
        #[arg(long, value_enum, default_value_t = CleanMode::Report)]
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
        Command::Decompile { input, mode, out } => decompile(&input, mode, &out),
        Command::Clean {
            input,
            output,
            policy,
        } => clean(&input, &output, policy),
    }
}

fn collect_classes(input: &Path) -> Result<Vec<PathBuf>> {
    if input.is_file() {
        return Ok(vec![input.to_path_buf()]);
    }
    if !input.is_dir() {
        bail!("input does not exist: {}", input.display());
    }
    let mut files = Vec::new();
    for entry in fs::read_dir(input).with_context(|| format!("reading {}", input.display()))? {
        let path = entry?.path();
        if path.is_dir() {
            files.extend(collect_classes(&path)?);
        } else if path
            .extension()
            .is_some_and(|extension| extension == "class")
        {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

fn decompile(input: &Path, _mode: Mode, out: &Path) -> Result<()> {
    let paths = collect_classes(input)?;
    if paths.is_empty() {
        bail!("no .class files found under {}", input.display());
    }

    let mut classes = Vec::new();
    for path in &paths {
        let bytes = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        match jvm_codec::parse(&bytes, Strictness::Strict) {
            Ok(class) => classes.push(class),
            Err(error) => eprintln!("warning: skipping {}: {error}", path.display()),
        }
    }

    let by_name: HashMap<String, usize> = classes
        .iter()
        .enumerate()
        .map(|(index, class)| (class.this_class.clone(), index))
        .collect();

    let mut outer_of: HashMap<String, String> = HashMap::new();
    for class in &classes {
        for entry in &class.inner_classes {
            if entry.inner_class == class.this_class {
                if let Some(outer) = &entry.outer_class {
                    outer_of.insert(class.this_class.clone(), outer.clone());
                }
            }
        }
    }

    let mut children: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut is_child = HashSet::new();
    for (index, class) in classes.iter().enumerate() {
        // `outer_class_info_index` is legally 0 for anonymous and local
        // classes, and enum constant bodies are only one source of those.
        // Fall back to the longest `Outer$...` prefix that names a class we are
        // decompiling, so every nesting level ends up inside its own file
        // instead of being written as an uncompilable `Outer$1.java`.
        let inferred_outer = {
            let mut candidate = class.this_class.as_str();
            let mut found = None;
            while let Some((prefix, inner)) = candidate.rsplit_once('$') {
                if !inner.is_empty() && by_name.contains_key(prefix) {
                    found = Some(prefix.to_string());
                    break;
                }
                candidate = prefix;
            }
            found
        };
        let outer = outer_of.get(&class.this_class).or(inferred_outer.as_ref());
        if let Some(outer) = outer {
            if let Some(&outer_index) = by_name.get(outer) {
                children.entry(outer_index).or_default().push(index);
                is_child.insert(index);
            }
        }
    }

    // Every type this run emits a source file for, including the nested ones
    // that end up inside their outer class.
    let mut known_classes: HashSet<String> = classes
        .iter()
        .map(|class| class.this_class.clone())
        .collect();
    for class in &classes {
        for entry in &class.inner_classes {
            known_classes.insert(entry.inner_class.clone());
        }
    }

    fs::create_dir_all(out)?;
    let mut written = 0;
    for index in 0..classes.len() {
        if is_child.contains(&index) {
            continue;
        }
        let class = &classes[index];
        // `module-info` has no class-body form that javac will accept from this
        // printer, and emitting one file per module is not useful.
        if class.this_class.rsplit('/').next() == Some("module-info") {
            continue;
        }
        let mut nested: HashMap<String, Vec<&ClassFile>> = HashMap::new();
        for (outer, indices) in &children {
            nested.insert(
                classes[*outer].this_class.clone(),
                indices.iter().map(|child| &classes[*child]).collect(),
            );
        }
        let unknown: Vec<String> = jvm_print::referenced_class_names(class)
            .into_iter()
            .filter(|name| !known_classes.contains(name))
            .filter(|name| {
                // Types from the platform are not "missing"; they simply live
                // outside the input we were handed.
                !["java/", "javax/", "jdk/", "sun/", "com/sun/"]
                    .iter()
                    .any(|prefix| name.starts_with(prefix))
            })
            .collect();
        let source = jvm_print::print_class_with_unknown(class, &nested, &unknown);
        let package = class
            .this_class
            .rsplit_once('/')
            .map(|(package, _)| package.replace('/', "/"))
            .unwrap_or_default();
        let file_name = class.this_class.rsplit('/').next().unwrap_or("Class");
        let path = if package.is_empty() {
            out.join(format!("{file_name}.java"))
        } else {
            out.join(&package).join(format!("{file_name}.java"))
        };
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&path, source).with_context(|| format!("writing {}", path.display()))?;
        println!("wrote {}", path.display());
        written += 1;
    }
    println!("decompiled {written} class file(s) into {}", out.display());
    Ok(())
}

fn clean(input: &Path, output: &Path, policy: CleanMode) -> Result<()> {
    let paths = collect_classes(input)?;
    fs::create_dir_all(output)?;
    let mut findings = 0usize;

    for path in &paths {
        let bytes = fs::read(path)?;
        let class = jvm_codec::parse(&bytes, Strictness::Lenient)?;
        let location = poison::Location {
            class: class.this_class.clone(),
            member: None,
        };
        let enclosing: Vec<String> = class
            .signature
            .as_deref()
            .and_then(|signature| jvm_descriptor::parse_class_signature(signature).ok())
            .map(|parsed| {
                parsed
                    .type_parameters
                    .into_iter()
                    .map(|parameter| parameter.name)
                    .collect()
            })
            .unwrap_or_default();

        let mut diagnostics = Vec::new();
        if let Some(signature) = &class.signature {
            let context = jvm_descriptor::verify::ClassContext {
                super_class: class.super_class.as_deref().unwrap_or("java/lang/Object"),
                interfaces: &class.interfaces,
            };
            diagnostics.extend(poison::analyze_signature(
                &location,
                jvm_descriptor::SignatureKind::Class,
                signature,
                None,
                Some(context),
                &enclosing,
            ));
        }
        for field in &class.fields {
            if let Some(signature) = &field.signature {
                let field_location = poison::Location {
                    class: class.this_class.clone(),
                    member: Some(format!("field {}", field.name)),
                };
                diagnostics.extend(poison::analyze_signature(
                    &field_location,
                    jvm_descriptor::SignatureKind::Field,
                    signature,
                    Some(&field.descriptor),
                    None,
                    &enclosing,
                ));
            }
        }
        for method in &class.methods {
            if let Some(signature) = &method.signature {
                let method_location = poison::Location {
                    class: class.this_class.clone(),
                    member: Some(format!("method {}{}", method.name, method.descriptor)),
                };
                diagnostics.extend(poison::analyze_signature(
                    &method_location,
                    jvm_descriptor::SignatureKind::Method,
                    signature,
                    Some(&method.descriptor),
                    None,
                    &enclosing,
                ));
            }
        }

        for diagnostic in &diagnostics {
            findings += 1;
            println!(
                "{:?} {}: {} ({})",
                diagnostic.severity,
                diagnostic.location.class,
                diagnostic.message,
                diagnostic.location.member.as_deref().unwrap_or("class")
            );
        }

        let target = output.join(path.file_name().unwrap_or_default());
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        // Strip is byte-preserving for now: the analyzer reports, and the CLI
        // copies the class. Rewriting attributes is a separate milestone.
        let _ = policy;
        fs::write(target, bytes)?;
    }
    println!("{findings} finding(s) across {} class file(s)", paths.len());
    Ok(())
}
