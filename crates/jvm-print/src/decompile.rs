//! Class-level source printer.

use std::collections::{HashMap, HashSet};

use jvm_codec::{ClassFile, FieldInfo, MethodInfo};
use jvm_ir::{AssignTarget, BinOp, CmpOp, Const as IConst, Expr, LocalInfo, Step, Stmt};
use jvm_structure::{ExceptionRange, Node};

use crate::types::{
    Imports, has_type_arguments, primitive, render_class_signature, render_descriptor,
    render_method_parameter_types, render_method_signature, render_signature,
};

const INDENT: &str = "   ";

/// Banner stamped on every emitted file, so a decompiled tree is identifiable.
pub fn watermark() -> String {
    format!("rustflower-v{}", env!("CARGO_PKG_VERSION"))
}

/// Types referenced by this class that the caller could not resolve.
///
/// CFR-style: the file says up front which classes were missing, instead of
/// leaving the reader to work it out from a javac error.
pub fn print_class_with_unknown(
    class: &ClassFile,
    children: &HashMap<String, Vec<&ClassFile>>,
    unknown: &[String],
) -> String {
    let mut source = print_class(class, children, false);
    let mut header = format!("/*\n * Decompiled with {}.\n", watermark());
    if !unknown.is_empty() {
        header.push_str(" *\n * Could not load the following classes:\n");
        for name in unknown {
            header.push_str(&format!(" *  {}\n", name.replace('/', ".")));
        }
    }
    header.push_str(" */\n");
    source.insert_str(0, &header);
    source
}

/// Class names this class mentions: constant-pool classes, the supertype
/// chain, descriptors and generic signatures, and caught exception types.
pub fn referenced_class_names(class: &ClassFile) -> Vec<String> {
    let mut names: HashSet<String> = HashSet::new();
    let mut add_descriptor = |text: &str, names: &mut HashSet<String>| {
        // Walk the descriptor properly: after reading `L…;` continue *past* the
        // separator, otherwise the `L` inside `LinkedList` starts a bogus name.
        let chars: Vec<char> = text.chars().collect();
        let mut cursor = 0usize;
        while cursor < chars.len() {
            let previous = if cursor == 0 { ' ' } else { chars[cursor - 1] };
            let starts_type = matches!(previous, ' ' | '[' | '(' | ')' | ';' | '<' | '>' | ',' | '+' | '-');
            if chars[cursor] != 'L' || !starts_type {
                cursor += 1;
                continue;
            }
            let mut end = cursor + 1;
            while end < chars.len() && chars[end] != ';' && chars[end] != '<' {
                end += 1;
            }
            let name: String = chars[cursor + 1..end].iter().collect();
            if !name.is_empty()
                && !name.contains('(')
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "/$_".contains(c))
            {
                names.insert(name);
            }
            cursor = end + 1;
        }
    };
    for index in 1..class.constant_pool.len() as u16 {
        if let Ok(jvm_codec::CpEntry::Class(name_index)) =
            class.constant_pool.get(index)
        {
            // `CpEntry::Class` already holds the index of the name's Utf8.
            if let Ok(name) = class.constant_pool.utf8(*name_index) {
                if !name.starts_with('[') {
                    names.insert(name.to_string());
                } else {
                    let descriptor = name.to_string();
                    add_descriptor(&descriptor, &mut names);
                }
            }
        }
    }
    if let Some(super_class) = &class.super_class {
        names.insert(super_class.clone());
    }
    for interface in &class.interfaces {
        names.insert(interface.clone());
    }
    for field in &class.fields {
        add_descriptor(&field.descriptor, &mut names);
        if let Some(signature) = &field.signature {
            add_descriptor(signature, &mut names);
        }
    }
    for method in &class.methods {
        add_descriptor(&method.descriptor, &mut names);
        if let Some(signature) = &method.signature {
            add_descriptor(signature, &mut names);
        }
        if let Some(code) = &method.code {
            for handler in &code.exception_table {
                if let Some(catch_type) = &handler.catch_type {
                    names.insert(catch_type.clone());
                }
            }
        }
    }
    if let Some(signature) = &class.signature {
        add_descriptor(signature, &mut names);
    }
    let mut names: Vec<String> = names.into_iter().collect();
    names.sort();
    names
}

pub fn print_class(
    class: &ClassFile,
    children: &HashMap<String, Vec<&ClassFile>>,
    nested: bool,
) -> String {
    let package = package_of(class);
    if class.this_class.rsplit('/').next() == Some("package-info") {
        return if package.is_empty() {
            String::new()
        } else {
            format!("package {package};\n")
        };
    }
    let mut imports = Imports::new(&package);
    print_class_with(class, children, nested, &mut imports)
}

fn package_of(class: &ClassFile) -> String {
    class
        .this_class
        .rsplit_once('/')
        .map(|(package, _)| package.replace('/', "."))
        .unwrap_or_default()
}

fn class_type_variables(class: &ClassFile) -> HashSet<String> {
    class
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
        .unwrap_or_default()
}

fn print_class_with(
    class: &ClassFile,
    children: &HashMap<String, Vec<&ClassFile>>,
    nested: bool,
    imports: &mut Imports,
) -> String {
    let package = package_of(class);
    let access = if nested {
        class
            .inner_classes
            .iter()
            .find(|entry| entry.inner_class == class.this_class)
            .map(|entry| entry.access)
            .unwrap_or(class.access)
    } else {
        class.access
    };
    let mut printer = Printer {
        class,
        imports,
        package,
        simple_name: {
            let tail = class.this_class.rsplit('/').next().unwrap_or("Class");
            match tail.rsplit_once('$') {
                Some((outer, inner))
                    if !inner.is_empty() && inner.bytes().all(|byte| byte.is_ascii_digit()) =>
                {
                    format!("{}Anonymous{}", outer.replace('$', ""), inner)
                }
                _ => tail.rsplit('$').next().unwrap_or(tail).to_string(),
            }
        },
        locals: HashMap::new(),
        local_variants: HashMap::new(),
        local_variant_cursor: HashMap::new(),
        declared: HashSet::new(),
        ever_declared: HashSet::new(),
        instance: class.access & 0x0008 == 0,
        field_initializers: HashMap::new(),
        type_variables: class_type_variables(class),
        method_type_variables: HashSet::new(),
        class_access: access,
        lambda_depth: 0,
        method_return: String::new(),
        method_return_descriptor: "V".to_string(),
        breakable_depth: 0,
    };

    let mut body = String::new();
    printer.print_members(&mut body, 1);
    let direct_children = children.get(&class.this_class).cloned().unwrap_or_default();
    let enum_constant_children: Vec<&ClassFile> = if class.is_enum() {
        direct_children
            .iter()
            .copied()
            .filter(|child| {
                child.super_class.as_deref() == Some(class.this_class.as_str())
                    && child.this_class.rsplit_once('$').is_some_and(|(_, inner)| {
                        !inner.is_empty() && inner.bytes().all(|byte| byte.is_ascii_digit())
                    })
            })
            .collect()
    } else {
        Vec::new()
    };
    let enum_constant_names: HashSet<&str> = enum_constant_children
        .iter()
        .map(|child| child.this_class.as_str())
        .collect();
    for child in &direct_children {
        if enum_constant_names.contains(child.this_class.as_str()) {
            continue;
        }
        body.push('\n');
        // Nested classes share the enclosing file's import table.
        let nested_source = print_class_with(child, children, true, &mut *printer.imports);
        for line in nested_source.lines() {
            body.push_str(INDENT);
            body.push_str(line);
            body.push('\n');
        }
    }

    let kind = if class.is_record() {
        "record"
    } else if class.is_interface() {
        if class.access & 0x2000 != 0 {
            "@interface"
        } else {
            "interface"
        }
    } else if class.is_enum() {
        "enum"
    } else {
        "class"
    };
    let mut modifiers = Vec::new();
    if access & 0x0001 != 0 {
        modifiers.push("public");
    }
    if access & 0x0002 != 0 {
        modifiers.push("private");
    }
    if access & 0x0004 != 0 {
        modifiers.push("protected");
    }
    if access & 0x0400 != 0 && !class.is_interface() && !class.is_enum() {
        modifiers.push("abstract");
    }
    if nested && access & 0x0008 != 0 {
        modifiers.push("static");
    }
    if access & 0x0010 != 0 && !class.is_enum() && !class.is_record() {
        modifiers.push("final");
    }

    let generic = class
        .signature
        .as_deref()
        .and_then(|signature| render_class_signature(signature, &mut printer.imports))
        .unwrap_or_default();

    let mut header = String::new();
    header.push_str(&modifiers.join(" "));
    if !header.is_empty() {
        header.push(' ');
    }
    header.push_str(kind);
    header.push(' ');
    header.push_str(&printer.simple_name);
    header.push_str(&generic);

    if class.is_record() {
        let components = class
            .record_components
            .iter()
            .map(|component| {
                let ty = component
                    .signature
                    .as_deref()
                    .map(|signature| render_signature(signature, &mut printer.imports))
                    .unwrap_or_else(|| {
                        render_descriptor(&component.descriptor, &mut printer.imports)
                    });
                format!("{ty} {}", component.name)
            })
            .collect::<Vec<_>>()
            .join(", ");
        header.push('(');
        header.push_str(&components);
        header.push(')');
    }

    let (superclass, interfaces) = class
        .signature
        .as_deref()
        .and_then(|signature| {
            let parsed = jvm_descriptor::parse_class_signature(signature).ok()?;
            let superclass = crate::types::render_signature_from_class_type(
                &parsed.superclass,
                &mut printer.imports,
            );
            let interfaces = parsed
                .interfaces
                .iter()
                .map(|interface| {
                    crate::types::render_signature_from_class_type(interface, &mut printer.imports)
                })
                .collect::<Vec<_>>();
            Some((superclass, interfaces))
        })
        .unwrap_or_else(|| {
            (
                class
                    .super_class
                    .as_deref()
                    .unwrap_or("java/lang/Object")
                    .to_string(),
                class.interfaces.clone(),
            )
        });

    if !class.is_interface() && !class.is_record() && !class.is_enum() {
        let rendered = if class.signature.is_some() {
            superclass
        } else if superclass.starts_with('/') || superclass.contains('/') {
            render_descriptor(&format!("L{superclass};"), &mut printer.imports)
        } else {
            printer.imports.simple(&superclass)
        };
        if rendered != "Object" {
            header.push_str(&format!(" extends {rendered}"));
        }
    }

    if !interfaces.is_empty() && class.access & 0x2000 == 0 {
        let rendered = interfaces
            .iter()
            .enumerate()
            .map(|(interface_index, interface)| {
                let rendered = if class.signature.is_some() {
                    interface.clone()
                } else if interface.contains('/') && !interface.contains('<') {
                    render_descriptor(&format!("L{interface};"), &mut printer.imports)
                } else {
                    printer.imports.simple(interface.as_str())
                };
                let (raw, generics) = rendered
                    .split_once('<')
                    .map(|(raw, generics)| (raw, format!("<{generics}")))
                    .unwrap_or((rendered.as_str(), String::new()));
                if raw == printer.simple_name {
                    if let Some(binary) = class.interfaces.get(interface_index) {
                        return format!("{}{generics}", binary.replace('/', ".").replace('$', "."));
                    }
                }
                rendered
            })
            .collect::<Vec<_>>()
            .join(", ");
        if class.is_interface() {
            header.push_str(&format!(" extends {rendered}"));
        } else {
            header.push_str(&format!(" implements {rendered}"));
        }
    }

    let mut out = String::new();
    if !nested {
        if !printer.package.is_empty() {
            out.push_str(&format!("package {};\n\n", printer.package));
        }
        let mut imports = printer.imports.lines();
        imports.sort();
        for import in imports {
            out.push_str(&format!("import {import};\n"));
        }
        if !printer.imports.lines().is_empty() {
            out.push('\n');
        }
    }

    if class.is_enum() {
        let mut constants = Vec::new();
        for field in class
            .fields
            .iter()
            .filter(|field| field.access & 0x4000 != 0)
        {
            let initializer_args = match printer.field_initializers.get(&field.name) {
                Some(Expr::New { args, .. }) if args.len() >= 2 => args[2..].to_vec(),
                _ => Vec::new(),
            };
            let arguments = initializer_args
                .iter()
                .map(|argument| printer.expr(argument, 0, false))
                .collect::<Vec<_>>()
                .join(", ");
            let invocation = if arguments.is_empty() {
                field.name.clone()
            } else {
                format!("{}({arguments})", field.name)
            };
            let constant_body = printer
                .field_initializers
                .get(&field.name)
                .and_then(|initializer| match initializer {
                    Expr::New { ty, .. } => enum_constant_children
                        .iter()
                        .find(|child| child.this_class == *ty),
                    _ => None,
                })
                .map(|child| anonymous_enum_constant_body(child, &mut printer.imports))
                .unwrap_or_default();
            if constant_body.trim().is_empty() {
                constants.push(format!("{INDENT}{invocation}"));
            } else {
                constants.push(format!(
                    "{INDENT}{invocation} {{\n{constant_body}{INDENT}}}"
                ));
            }
        }
        if !constants.is_empty() {
            let mut constant_block = constants.join(",\n");
            constant_block.push_str(if body.trim().is_empty() {
                "\n"
            } else {
                ";\n\n"
            });
            body.insert_str(0, &constant_block);
        }
    }

    out.push_str(&header);
    out.push_str(" {\n");
    out.push_str(&body);
    out.push_str("}\n");
    out
}

struct Printer<'a> {
    class: &'a ClassFile,
    imports: &'a mut Imports,
    package: String,
    simple_name: String,
    locals: HashMap<u16, LocalInfo>,
    local_variants: HashMap<u16, Vec<LocalInfo>>,
    local_variant_cursor: HashMap<u16, usize>,
    declared: HashSet<u16>,
    ever_declared: HashSet<u16>,
    instance: bool,
    field_initializers: HashMap<String, Expr>,
    type_variables: HashSet<String>,
    method_type_variables: HashSet<String>,
    class_access: u16,
    lambda_depth: usize,
    method_return: String,
    method_return_descriptor: String,
    breakable_depth: usize,
}

impl Printer<'_> {
    fn print_members(&mut self, out: &mut String, indent: usize) {
        self.collect_field_initializers();

        if !self.class.is_record() {
            for field in &self.class.fields {
                // `$SwitchMap$...` is the int[] javac builds for a switch over
                // an enum; it is synthetic but referenced by the emitted switch,
                // so dropping it leaves an undefined symbol.
                if (field.synthetic
                    && !field.name.starts_with("val$")
                    && !field.name.contains("$SwitchMap")
                    && field.name != "$assertionsDisabled")
                    || field.access & 0x4000 != 0
                {
                    continue;
                }
                out.push_str(&self.print_field(field, indent));
            }
        }

        let mut first = true;
        for method in &self.class.methods {
            if is_synthetic_access_constructor(method) {
                // `Outer$1`-parameterised constructors exist only so the
                // enclosing class can reach a private constructor; Java source
                // has no counterpart, and printing them produces a constructor
                // nobody can call.
                continue;
            }
            if (method.synthetic && !method.name.starts_with("access$"))
                || self.is_default_constructor(method)
                || (self.class.is_record() && self.is_generated_record_member(method))
                || (self.class.is_enum()
                    && ((method.name == "values" && method.descriptor.starts_with("()["))
                        || (method.name == "valueOf"
                            && method.descriptor == "(Ljava/lang/String;)Ljava/lang/Enum;")
                        || (method.name == "valueOf"
                            && method.descriptor.starts_with("(Ljava/lang/String;)L"))))
            {
                continue;
            }
            if !first {
                out.push('\n');
            }
            first = false;
            out.push_str(&self.print_method(method, indent));
        }
    }

    fn is_generated_record_member(&self, method: &MethodInfo) -> bool {
        if self.class.record_components.is_empty() {
            return false;
        }
        let name = method.name.as_str();
        if matches!(name, "equals" | "hashCode" | "toString") || name == "<init>" {
            return true;
        }
        self.class
            .record_components
            .iter()
            .any(|component| component.name == name)
    }

    fn collect_field_initializers(&mut self) {
        let mut initializers = HashMap::new();
        let mut write_counts: HashMap<String, usize> = HashMap::new();
        let constructor_count = self
            .class
            .methods
            .iter()
            .filter(|method| method.name == "<init>" && method.code.is_some())
            .count();
        for method in self.class.methods.iter().filter(|method| {
            matches!(method.name.as_str(), "<init>" | "<clinit>") && method.code.is_some()
        }) {
            if method.name == "<init>" && constructor_count != 1 {
                continue;
            }
            let code = method.code.as_ref().unwrap();
            let instructions = match jvm_ir::decode::decode(self.class, &code.bytes) {
                Ok(instructions) => instructions,
                Err(_) => continue,
            };
            let steps = jvm_ir::lower::lower(self.class, method, &instructions);
            let mut nodes = jvm_structure::structure(&steps, &[], code.bytes.len() as u16);
            fold_array_initializers(&mut nodes);
            let mut method_initializers = HashMap::new();
            collect_initializers(&nodes, &mut method_initializers);
            let mut slot = if method.access & 0x0008 == 0 { 1 } else { 0 };
            let mut substitutions = HashMap::new();
            let mut parameter_slots = Vec::new();
            for (parameter_index, width) in descriptor_widths(&method.descriptor).iter().enumerate()
            {
                let name = code
                    .local_variables
                    .iter()
                    .find(|variable| variable.index == slot && variable.start_pc == 0)
                    .map(|variable| variable.name.clone())
                    .unwrap_or_else(|| format!("arg{parameter_index}"));
                substitutions.insert(slot, Expr::Raw(name));
                parameter_slots.push(slot);
                slot += *width;
            }
            for (name, value) in method_initializers {
                if method.name == "<init>"
                    && parameter_slots
                        .iter()
                        .any(|slot| count_expr(&value, &Expr::Local(*slot)) > 0)
                {
                    continue;
                }
                initializers
                    .entry(name)
                    .or_insert_with(|| substitute_locals(&value, &substitutions));
            }
            count_initializer_writes(&nodes, &mut write_counts);
        }
        initializers.retain(|name, initializer| {
            write_counts.get(name).copied() == Some(1) && !references_local(initializer)
        });
        self.field_initializers = initializers;
    }

    /// javac's implicit constructor is indistinguishable from an explicitly
    /// written empty constructor, except that it only exists when the class has
    /// no other constructors and carries the class visibility. Match the same
    /// canonical shape used by Vineflower and CFR and omit it from source.
    fn is_default_constructor(&self, method: &MethodInfo) -> bool {
        if method.name != "<init>" || method.descriptor != "()V" {
            return false;
        }
        if self
            .class
            .methods
            .iter()
            .filter(|candidate| candidate.name == "<init>")
            .count()
            != 1
        {
            return false;
        }
        if method.access & 0x0007 != self.class_access & 0x0007 {
            return false;
        }
        let Some(code) = &method.code else {
            return false;
        };
        let instructions = match jvm_ir::decode::decode(self.class, &code.bytes) {
            Ok(instructions) => instructions,
            Err(_) => return false,
        };
        let steps = jvm_ir::lower::lower(self.class, method, &instructions);
        let mut nodes = jvm_structure::structure(&steps, &[], code.bytes.len() as u16);
        remove_initializer_assignments(&mut nodes, &self.field_initializers);
        fold_array_initializers(&mut nodes);
        strip_trailing_return(&mut nodes);
        nodes.is_empty()
    }

    fn parameter_names(
        &mut self,
        descriptor: &str,
        code: &jvm_codec::Code,
        types: &[String],
    ) -> Vec<String> {
        let widths = descriptor_widths(descriptor);
        let parameter_descriptors = method_parameter_descriptors(descriptor);
        let mut slot = if self.instance { 1u16 } else { 0u16 };
        let mut names = Vec::with_capacity(types.len());
        for (index, width) in widths.iter().enumerate() {
            let name = code
                .local_variables
                .iter()
                .find(|variable| {
                    variable.index == slot && variable.start_pc == 0 && variable.name != "this"
                })
                .map(|variable| variable.name.clone())
                .unwrap_or_else(|| format!("arg{index}"));
            let variable_info = code.local_variables.iter().find(|variable| {
                variable.index == slot && variable.start_pc == 0 && variable.name != "this"
            });
            self.locals.entry(slot).or_insert_with(|| LocalInfo {
                index: slot,
                name: name.clone(),
                descriptor: parameter_descriptors
                    .get(index)
                    .cloned()
                    .unwrap_or_else(|| "Ljava/lang/Object;".to_string()),
                signature: variable_info.and_then(|variable| variable.signature.clone()),
                start_pc: 0,
                length: 0,
            });
            self.declared.insert(slot);
            self.ever_declared.insert(slot);
            names.push(name);
            slot += *width;
        }
        names
    }

    fn print_field(&mut self, field: &FieldInfo, indent: usize) -> String {
        // A field initialiser is copied out of `<clinit>`/`<init>`; on a static
        // field's declaration line there is no `this` in scope, so slot 0 must
        // not render as `this`. Instance initialisers are still inside an
        // implicit constructor and may legitimately refer to `this`.
        self.instance = field.access & 0x0008 == 0;
        let mut out = String::new();
        out.push_str(&INDENT.repeat(indent));
        out.push_str(&field_modifiers(field.access));
        let ty = field
            .signature
            .as_deref()
            .map(|signature| render_signature(signature, &mut self.imports))
            .unwrap_or_else(|| render_descriptor(&field.descriptor, &mut self.imports));
        out.push_str(&format!("{ty} {}", field.name));
        if let Some(value) = self.field_initializers.get(&field.name).cloned() {
            let diamond = has_type_arguments(&ty);
            let value = coerce_for_descriptor(&value, &field.descriptor);
            let value_text = self.expr(&value, 0, diamond);
            out.push_str(&format!(" = {value_text}"));
        } else if let Some(text) = constant_field_text(&field.descriptor, field.constant_value.as_ref())
        {
            // Compile-time constants live in a `ConstantValue` attribute rather
            // than a `<clinit>` store, so omitting it would leave a
            // `static final` field both uninitialised and unassignable.
            out.push_str(&format!(" = {text}"));
        }
        out.push_str(";\n");
        out
    }

    fn print_method(&mut self, method: &MethodInfo, indent: usize) -> String {
        self.declared.clear();
        self.ever_declared.clear();
        self.locals.clear();
        self.local_variants.clear();
        self.local_variant_cursor.clear();
        self.instance = method.access & 0x0008 == 0;
        self.method_type_variables = method
            .signature
            .as_deref()
            .and_then(|signature| jvm_descriptor::parse_method_signature(signature).ok())
            .map(|parsed| {
                parsed
                    .type_parameters
                    .into_iter()
                    .map(|parameter| parameter.name)
                    .collect()
            })
            .unwrap_or_default();

        let mut out = String::new();
        out.push_str(&INDENT.repeat(indent));
        if method.name == "<clinit>" {
            out.push_str("static {\n");
            if let Some(code) = &method.code {
                let local_infos: Vec<LocalInfo> = code
                    .local_variables
                    .iter()
                    .filter(|variable| variable.name != "this")
                    .map(|variable| LocalInfo {
                        index: variable.index,
                        name: variable.name.clone(),
                        descriptor: variable.descriptor.clone(),
                        signature: variable.signature.clone(),
                        start_pc: variable.start_pc,
                        length: variable.length,
                    })
                    .collect();
                let instructions =
                    jvm_ir::decode::decode(self.class, &code.bytes).unwrap_or_default();
                let steps = jvm_ir::lower::lower(self.class, method, &instructions);
                if let Ok(instructions) = jvm_ir::decode::decode(self.class, &code.bytes) {
                    for ((slot, key), encoded) in
                        jvm_ir::lower::local_versions(method, &instructions)
                    {
                        if key > 0 && key < 30_000 {
                            if let Some(variable) = code
                                .local_variables
                                .get((key - 1) as usize)
                                .filter(|variable| variable.index == slot)
                            {
                                self.locals.insert(
                                    encoded,
                                    LocalInfo {
                                        index: encoded,
                                        name: variable.name.clone(),
                                        descriptor: variable.descriptor.clone(),
                                        signature: variable.signature.clone(),
                                        start_pc: variable.start_pc,
                                        length: variable.length,
                                    },
                                );
                            }
                        }
                    }
                }
                let exception_ranges = code
                    .exception_table
                    .iter()
                    .map(|handler| ExceptionRange {
                        start_pc: handler.start_pc,
                        end_pc: handler.end_pc,
                        handler_pc: handler.handler_pc,
                        catch_type: handler.catch_type.clone(),
                    })
                    .collect::<Vec<_>>();
                let mut nodes = jvm_structure::structure_with_exceptions(
                    &steps,
                    &local_infos,
                    code.bytes.len() as u16,
                    &exception_ranges,
                );
                fold_array_initializers(&mut nodes);
                remove_initializer_assignments(&mut nodes, &self.field_initializers);
                prune_unreachable(&mut nodes);
                strip_trailing_return(&mut nodes);
                if nodes.is_empty() || self.class.is_interface() {
                    return String::new();
                }
                self.print_nodes(&nodes, &mut out, indent + 1);
            }
            out.push_str(&INDENT.repeat(indent));
            out.push_str("}\n");
            return out;
        }
        let modifiers = method_modifiers(method.access);
        if self.class.is_interface()
            && method.code.is_some()
            && method.access & (0x0008 | 0x0002) == 0
        {
            out.push_str(&modifiers.replace("abstract ", ""));
            if !modifiers.is_empty() {
                out.push_str("default ");
            } else {
                out.push_str("default ");
            }
        } else {
            out.push_str(&modifiers);
        }
        let method_name = if method.name == "<init>" {
            self.simple_name.clone()
        } else {
            method.name.clone()
        };

        let (type_parameters, raw_parameters, result, mut throws) = method
            .signature
            .as_deref()
            .and_then(|signature| render_method_signature(signature, &mut self.imports))
            .unwrap_or_else(|| {
                let descriptor = &method.descriptor;
                let (params, ret) = descriptor_parts(descriptor, &mut self.imports);
                (String::new(), params.join(", "), ret, Vec::new())
            });
        self.method_return = result.clone();
        self.method_return_descriptor = method
            .descriptor
            .rsplit_once(')')
            .map(|(_, ret)| ret.to_string())
            .unwrap_or_else(|| "V".to_string());
        if throws.is_empty() {
            throws = method
                .exceptions
                .iter()
                .map(|exception| self.imports.simple(exception))
                .collect();
        }

        let mut parameter_parts = match &method.code {
            Some(code) => {
                let anonymous_numeric =
                    self.class
                        .this_class
                        .rsplit_once('$')
                        .is_some_and(|(_, inner)| {
                            !inner.is_empty() && inner.bytes().all(|byte| byte.is_ascii_digit())
                        });
                let types = if anonymous_numeric && method.name == "<init>" {
                    descriptor_parts(&method.descriptor, &mut self.imports).0
                } else {
                    method
                        .signature
                        .as_deref()
                        .and_then(|signature| {
                            render_method_parameter_types(signature, &mut self.imports)
                        })
                        .unwrap_or_else(|| {
                            descriptor_parts(&method.descriptor, &mut self.imports).0
                        })
                };
                let mut names = self.parameter_names(&method.descriptor, code, &types);
                if self.class.is_enum() && method.name == "<init>" && method.signature.is_some() {
                    names = names.into_iter().skip(2).collect();
                }
                // The synthetic enclosing-instance parameter is absent from the
                // `Signature` attribute but present in the descriptor; the
                // parameter list is trimmed once, after this block.
                let inner_outer = self
                    .class
                    .inner_classes
                    .iter()
                    .find(|entry| entry.inner_class == self.class.this_class)
                    .and_then(|entry| entry.outer_class.as_ref());
                if method.name == "<init>"
                    && method.signature.is_some()
                    && inner_outer
                        .is_some_and(|outer| method.descriptor.starts_with(&format!("(L{outer};")))
                {
                    names = names.into_iter().skip(1).collect();
                }
                let types = types;
                types
                    .iter()
                    .zip(names)
                    .map(|(ty, name)| format!("{ty} {name}"))
                    .collect::<Vec<_>>()
            }
            None => {
                let types = method
                    .signature
                    .as_deref()
                    .and_then(|signature| {
                        render_method_parameter_types(signature, &mut self.imports)
                    })
                    .unwrap_or_else(|| descriptor_parts(&method.descriptor, &mut self.imports).0);
                if types.is_empty() {
                    if raw_parameters.is_empty() {
                        Vec::new()
                    } else {
                        raw_parameters.split(", ").map(str::to_string).collect()
                    }
                } else {
                    types
                        .iter()
                        .enumerate()
                        .map(|(index, ty)| format!("{ty} arg{index}"))
                        .collect::<Vec<_>>()
                }
            }
        };

        if self.class.is_enum() && method.name == "<init>" && method.signature.is_none() {
            // Without a Signature attribute, class-file enum constructors carry
            // the hidden name/ordinal arguments.
            parameter_parts = parameter_parts.into_iter().skip(2).collect();
        }

        // Whether this class holds an enclosing instance is decided by the
        // `this$0` field javac always synthesises, not by `InnerClasses`
        // alone: anonymous and local classes routinely carry no
        // `outer_class_info_index`.
        let holds_outer_instance = self.class.fields.iter().any(|field| field.name == "this$0");
        let outer_class = self
            .class
            .inner_classes
            .iter()
            .find(|entry| entry.inner_class == self.class.this_class)
            .and_then(|entry| entry.outer_class.as_ref())
            .map(|outer| outer.to_string())
            .or_else(|| {
                self.class
                    .this_class
                    .rsplit_once('$')
                    .map(|(outer, _)| outer.to_string())
            });
        if method.name == "<init>"
            && self.class_access & 0x0008 == 0
            && method.signature.is_none()
            && holds_outer_instance
            && outer_class
                .as_deref()
                .is_some_and(|outer| method.descriptor.starts_with(&format!("(L{outer};")))
        {
            parameter_parts = parameter_parts.into_iter().skip(1).collect();
        }

        let parameters = parameter_parts.join(", ");

        if method.name == "<init>" {
            out.push_str(&type_parameters);
            if !type_parameters.is_empty() {
                out.push(' ');
            }
            out.push_str(&method_name);
        } else {
            out.push_str(&type_parameters);
            if !type_parameters.is_empty() {
                out.push(' ');
            }
            out.push_str(&format!("{result} {method_name}({parameters})"));
        }
        if method.name == "<init>" {
            out.push('(');
            out.push_str(&parameters);
            out.push(')');
        }
        if !throws.is_empty() {
            out.push_str(&format!(" throws {}", throws.join(", ")));
        }

        let Some(code) = &method.code else {
            out.push_str(";\n");
            return out;
        };

        let local_infos: Vec<LocalInfo> = code
            .local_variables
            .iter()
            .filter(|variable| variable.name != "this")
            .map(|variable| LocalInfo {
                index: variable.index,
                name: variable.name.clone(),
                descriptor: variable.descriptor.clone(),
                signature: variable.signature.clone(),
                start_pc: variable.start_pc,
                length: variable.length,
            })
            .collect();
        for variable in local_infos.clone() {
            self.local_variants
                .entry(variable.index)
                .or_insert_with(Vec::new)
                .push(variable);
        }
        for variants in self.local_variants.values_mut() {
            variants.sort_by_key(|variable| variable.start_pc);
        }
        for variable in local_infos.clone() {
            self.locals.entry(variable.index).or_insert(variable);
        }
        if self.instance {
            self.declared.insert(0);
        }

        let steps: Vec<Step> = {
            let instructions = match jvm_ir::decode::decode(self.class, &code.bytes) {
                Ok(instructions) => instructions,
                Err(_) => Vec::new(),
            };
            jvm_ir::lower::lower(self.class, method, &instructions)
        };
        let exception_ranges = code
            .exception_table
            .iter()
            .map(|handler| ExceptionRange {
                start_pc: handler.start_pc,
                end_pc: handler.end_pc,
                handler_pc: handler.handler_pc,
                catch_type: handler.catch_type.clone(),
            })
            .collect::<Vec<_>>();
        let mut nodes = jvm_structure::structure_with_exceptions(
            &steps,
            &local_infos,
            code.bytes.len() as u16,
            &exception_ranges,
        );
        fold_array_initializers(&mut nodes);
        if self.class.is_enum() && method.name == "<init>" {
            strip_enum_super_call(&mut nodes, &self.class.this_class);
        }
        if method.name == "<init>" {
            strip_outer_this_assignments(&mut nodes);
        }
        if method.name == "<init>" {
            remove_initializer_assignments(&mut nodes, &self.field_initializers);
        }
        prune_unreachable(&mut nodes);
        if method.name == "<init>" {
            hoist_constructor_delegation(&mut nodes);
        }
        strip_trailing_return(&mut nodes);

        out.push_str(" {\n");
        let mut hoisted = joined_assignment_slots(&nodes);
        // A local whose first assignment happens inside a `try` block is a
        // declaration *of that block* as printed, but the original may use it
        // after the handler ran, so declare it outside instead.
        for slot in jvm_structure::try_scoped_declarations(&nodes) {
            if !hoisted.contains(&slot) {
                hoisted.push(slot);
            }
        }
        hoisted.sort_unstable();
        for slot in hoisted {
            if self.declared.contains(&slot) {
                continue;
            }
            if !self.locals.contains_key(&slot) {
                if let Some(value) = first_assigned_value(&nodes, slot) {
                    self.infer_local(slot, value);
                }
            }
            let ty = self.local_type(slot);
            out.push_str(&format!(
                "{}{} {};\n",
                INDENT.repeat(indent + 1),
                ty,
                self.local_name(slot)
            ));
            self.declared.insert(slot);
        }
        self.print_nodes(&nodes, &mut out, indent + 1);
        out.push_str(&INDENT.repeat(indent));
        out.push_str("}\n");
        out
    }

    fn print_nodes(&mut self, nodes: &[Node], out: &mut String, indent: usize) {
        for node in nodes {
            match node {
                Node::Simple(statements) => {
                    for statement in statements {
                        self.print_statement(statement, out, indent);
                    }
                }
                Node::If {
                    condition,
                    then_body,
                    else_body,
                    pattern,
                } => {
                    let condition_text = match pattern {
                        Some((slot, ty)) => match condition {
                            Expr::InstanceOf { expr, .. } => {
                                let value = self.expr(expr, 0, false);
                                let rendered_ty = self.imports.simple(ty.as_str());
                                format!(
                                    "{value} instanceof {rendered_ty} {}",
                                    self.local_name(*slot)
                                )
                            }
                            _ => self.expr(condition, 0, false),
                        },
                        None => self.expr(condition, 0, false),
                    };
                    if let Expr::Const(IConst::Bool(constant)) = condition {
                        // zkm-style pinned guards: emit only the reachable arm.
                        if *constant {
                            self.print_scoped_nodes(then_body, out, indent);
                        } else {
                            self.print_scoped_nodes(else_body, out, indent);
                        }
                    } else {
                        out.push_str(&format!(
                            "{}if ({condition_text}) {{\n",
                            INDENT.repeat(indent)
                        ));
                        if let Some((slot, _)) = pattern {
                            self.prepare_local_declaration(*slot);
                            self.declared.insert(*slot);
                        }
                        self.print_scoped_nodes(then_body, out, indent + 1);
                        if else_body.is_empty() {
                            out.push_str(&format!("{}}}\n", INDENT.repeat(indent)));
                        } else {
                            out.push_str(&format!("{}}} else {{\n", INDENT.repeat(indent)));
                            self.print_scoped_nodes(else_body, out, indent + 1);
                            out.push_str(&format!("{}}}\n", INDENT.repeat(indent)));
                        }
                    }
                }
                Node::While { condition, body } => {
                    let condition_text = self.expr(condition, 0, false);
                    out.push_str(&format!(
                        "{}while ({condition_text}) {{\n",
                        INDENT.repeat(indent)
                    ));
                    self.breakable_depth += 1;
                    self.print_scoped_nodes(body, out, indent + 1);
                    self.breakable_depth -= 1;
                    out.push_str(&format!("{}}}\n", INDENT.repeat(indent)));
                }
                Node::ForEach {
                    variable,
                    iterable,
                    body,
                } => {
                    self.prepare_local_declaration(*variable);
                    if !self.locals.contains_key(variable) {
                        if let Some(iterable_descriptor) = descriptor_of(iterable, &self.locals) {
                            if let Some(component) = iterable_descriptor.strip_prefix('[') {
                                self.locals.insert(
                                    *variable,
                                    LocalInfo {
                                        index: *variable,
                                        name: format!("var{variable}"),
                                        descriptor: component.to_string(),
                                        signature: None,
                                        start_pc: 0,
                                        length: 0,
                                    },
                                );
                            }
                        }
                    }
                    let ty = self.local_type(*variable);
                    let iterable_text = self.expr(iterable, 0, false);
                    self.declared.insert(*variable);
                    out.push_str(&format!(
                        "{}for ({} {} : {iterable_text}) {{\n",
                        INDENT.repeat(indent),
                        ty,
                        self.local_name(*variable)
                    ));
                    self.breakable_depth += 1;
                    self.print_scoped_nodes(body, out, indent + 1);
                    self.breakable_depth -= 1;
                    out.push_str(&format!("{}}}\n", INDENT.repeat(indent)));
                }
                Node::TryCatch {
                    body,
                    catches,
                    finally_body,
                } => {
                    out.push_str(&format!("{}try {{\n", INDENT.repeat(indent)));
                    self.print_scoped_nodes(body, out, indent + 1);
                    for catch in catches {
                        let ty = catch
                            .catch_type
                            .as_deref()
                            .map(|ty| self.imports.simple(ty))
                            .unwrap_or_else(|| "Throwable".to_string());
                        self.declared.insert(catch.variable);
                        out.push_str(&format!(
                            "{}}} catch ({} {}) {{\n",
                            INDENT.repeat(indent),
                            ty,
                            self.local_name(catch.variable)
                        ));
                        self.print_scoped_nodes(&catch.body, out, indent + 1);
                    }
                    if !finally_body.is_empty() {
                        out.push_str(&format!("{}}} finally {{\n", INDENT.repeat(indent)));
                        self.print_scoped_nodes(finally_body, out, indent + 1);
                    }
                    out.push_str(&format!("{}}}\n", INDENT.repeat(indent)));
                }
                Node::Switch {
                    key,
                    cases,
                    default,
                } => {
                    let key_text = self.expr(key, 0, false);
                    out.push_str(&format!(
                        "{}switch ({key_text}) {{\n",
                        INDENT.repeat(indent)
                    ));
                    self.breakable_depth += 1;
                    for (keys, body) in cases {
                        for key in keys {
                            out.push_str(&format!("{}case {key}:\n", INDENT.repeat(indent + 1)));
                        }
                        self.print_nodes(body, out, indent + 2);
                        if !nodes_always_exit(body) {
                            out.push_str(&format!("{}break;\n", INDENT.repeat(indent + 2)));
                        }
                    }
                    out.push_str(&format!("{}default:\n", INDENT.repeat(indent + 1)));
                    self.print_nodes(default, out, indent + 2);
                    self.breakable_depth -= 1;
                    out.push_str(&format!("{}}}\n", INDENT.repeat(indent)));
                }
                Node::Break => {
                    if self.breakable_depth > 0 {
                        out.push_str(&format!("{}break;\n", INDENT.repeat(indent)));
                    }
                }
                Node::Continue => out.push_str(&format!("{}continue;\n", INDENT.repeat(indent))),
            }
        }
    }

    fn print_scoped_nodes(&mut self, nodes: &[Node], out: &mut String, indent: usize) {
        let outer_declared = self.declared.clone();
        self.print_nodes(nodes, out, indent);
        self.declared = outer_declared;
    }

    fn print_statement(&mut self, statement: &Stmt, out: &mut String, indent: usize) {
        let padding = INDENT.repeat(indent);
        match statement {
            Stmt::Nop => {}
            Stmt::Expression(expression) => {
                let text = self.expr(expression, 0, false);
                out.push_str(&format!("{padding}{text};\n"));
            }
            Stmt::Assign { target, value } => match target {
                AssignTarget::Local(slot) => {
                    if self.instance && *slot == 0 {
                        return;
                    }
                    if !self.declared.contains(slot) {
                        self.prepare_local_declaration(*slot);
                        self.infer_local(*slot, value);
                    }
                    let name = self.local_name(*slot);
                    if self.declared.insert(*slot) {
                        let ty = self.local_type(*slot);
                        let mut value = value.clone();
                        // A local declared with a type variable cannot take a
                        // bare `Object`-erased expression: the inference that
                        // made it `T` in the original is gone.
                        if self.is_type_variable(&raw_type(&ty))
                            && !matches!(value, Expr::Cast { .. } | Expr::Const(_))
                        {
                            let erased = descriptor_of(&value, &self.locals)
                                .map(|descriptor| {
                                    raw_type(&render_signature(&descriptor, &mut Imports::new("")))
                                })
                                .unwrap_or_default();
                            if erased == "Object" {
                                value = Expr::Cast {
                                    expr: Box::new(value),
                                    ty: ty.clone(),
                                };
                            }
                        }
                        if let Expr::Cast { expr, ty: cast_ty } = &value {
                            let rendered = render_signature(cast_ty, &mut self.imports);
                            if !matches!(
                                ty.as_str(),
                                "boolean"
                                    | "byte"
                                    | "char"
                                    | "short"
                                    | "int"
                                    | "long"
                                    | "float"
                                    | "double"
                            ) && (raw_type(&rendered) == raw_type(&ty)
                                || self.is_type_variable(&raw_type(&ty)))
                            {
                                // Keep the check where javac inserted it, but
                                // narrow it to the declared type: erasing a
                                // `(List)` cast would leave `Object` behind.
                                value = Expr::Cast {
                                    expr: expr.clone(),
                                    ty: ty.clone(),
                                };
                            }
                        }
                        if let Some(local) = self.locals.get(slot) {
                            value = coerce_for_descriptor(&value, &local.descriptor);
                        }
                        let value_text = self.expr(&value, 0, has_type_arguments(&ty));
                        out.push_str(&format!("{padding}{ty} {name} = {value_text};\n"));
                    } else if let Expr::Bin(operator, left, right) = value {
                        if matches!(&**left, Expr::Local(index) if index == slot) {
                            let symbol = match operator {
                                BinOp::Add => "+=",
                                BinOp::Sub => "-=",
                                BinOp::Mul => "*=",
                                BinOp::Div => "/=",
                                BinOp::Rem => "%=",
                                BinOp::And => "&=",
                                BinOp::Or | BinOp::CondOr => "|=",
                                BinOp::Xor => "^=",
                                BinOp::Shl => "<<=",
                                BinOp::Shr | BinOp::UShr => ">>=",
                            };
                            let right_text = self.expr(right, 0, false);
                            out.push_str(&format!("{padding}{name} {symbol} {right_text};\n"));
                        } else {
                            let value = self
                                .locals
                                .get(slot)
                                .map(|local| coerce_for_descriptor(value, &local.descriptor))
                                .unwrap_or_else(|| value.clone());
                            let value_text = self.expr(&value, 0, false);
                            out.push_str(&format!("{padding}{name} = {value_text};\n"));
                        }
                    } else {
                        let value = self
                            .locals
                            .get(slot)
                            .map(|local| coerce_for_descriptor(value, &local.descriptor))
                            .unwrap_or_else(|| value.clone());
                        let value_text = self.expr(&value, 0, false);
                        out.push_str(&format!("{padding}{name} = {value_text};\n"));
                    }
                }
                AssignTarget::Field {
                    owner,
                    name,
                    desc,
                    is_static,
                    receiver,
                } => {
                    let value = coerce_for_descriptor(value, desc);
                    let value_text = self.expr(&value, 0, false);
                    let prefix = if *is_static {
                        // A blank `static final` field may only be assigned by
                        // simple name, so qualifying with the owning class both
                        // breaks `final` semantics and reads worse.
                        if owner == &self.class.this_class {
                            String::new()
                        } else {
                            format!("{}.", self.imports.simple(owner.as_str()))
                        }
                    } else {
                        match receiver.as_deref() {
                            Some(Expr::Local(0)) if self.instance => "this.".to_string(),
                            Some(Expr::Const(IConst::Int(0))) if self.instance => {
                                "this.".to_string()
                            }
                            Some(Expr::Const(IConst::Int(0))) if self.instance => {
                                "this.".to_string()
                            }
                            None => "this.".to_string(),
                            Some(receiver) => format!("{}.", self.expr(receiver, 15, false)),
                        }
                    };
                    out.push_str(&format!("{padding}{prefix}{name} = {value_text};\n"));
                }
                AssignTarget::Array { array, index, desc } => {
                    // `bastore` into a `boolean[]` carries 0/1 in the bytecode;
                    // Java needs `false`/`true`. The element descriptor is the
                    // only place that information survives.
                    let element = match array.as_ref() {
                        Expr::Local(slot) => self
                            .locals
                            .get(slot)
                            .map(|local| local.descriptor.trim_start_matches('[').to_string())
                            .unwrap_or_else(|| element_descriptor(desc)),
                        _ => element_descriptor(desc),
                    };
                    let value = &coerce_for_descriptor(value, &element);
                    let mut array_text = self.expr(array, 15, false);
                    if matches!(
                        array.as_ref(),
                        Expr::NewArray { .. } | Expr::ArrayInitializer { .. }
                    ) {
                        array_text = format!("({array_text})");
                    }
                    let index_text = self.expr(index, 0, false);
                    let value_text = self.expr(value, 0, false);
                    out.push_str(&format!(
                        "{padding}{array_text}[{index_text}] = {value_text};\n"
                    ));
                }
            },
            Stmt::Increment { local, delta } => {
                let name = self.local_name(*local);
                if *delta == 1 {
                    out.push_str(&format!("{padding}{name}++;\n"));
                } else if *delta == -1 {
                    out.push_str(&format!("{padding}{name}--;\n"));
                } else {
                    out.push_str(&format!("{padding}{name} += {delta};\n"));
                }
            }
            Stmt::Return(value) => match value {
                Some(value) => {
                    // Coerce against the JVM descriptor. `method_return` is the
                    // *rendered* type, where a type variable named `F` would
                    // otherwise be mistaken for the `float` descriptor.
                    let value = coerce_for_descriptor(value, &self.method_return_descriptor);
                    let value = self.cast_to_generic_return(value);
                    let value = adapt_return_cast(
                        value,
                        &self.method_return,
                        self.is_type_variable(&raw_type(&self.method_return)),
                    );
                    let text = self.expr(&value, 0, false);
                    out.push_str(&format!("{padding}return {text};\n"));
                }
                None => out.push_str(&format!("{padding}return;\n")),
            },
            Stmt::Throw(value) => {
                let needs_throwable_cast = match value {
                    Expr::Local(slot) => self
                        .locals
                        .get(slot)
                        .map(|local| {
                            let ty = local.signature.as_ref().unwrap_or(&local.descriptor);
                            !ty.contains("Throwable")
                                && !ty.contains("Exception")
                                && !ty.contains("Error")
                        })
                        .unwrap_or(true),
                    _ => false,
                };
                let value = if needs_throwable_cast {
                    Expr::Cast {
                        expr: Box::new(value.clone()),
                        ty: "java/lang/Throwable".to_string(),
                    }
                } else {
                    value.clone()
                };
                let text = self.expr(&value, 0, false);
                out.push_str(&format!("{padding}throw {text};\n"));
            }
            Stmt::MonitorEnter(_) | Stmt::MonitorExit(_) => {}
        }
    }

    fn local_name(&self, slot: u16) -> String {
        if self.instance && slot == 0 {
            return "this".to_string();
        }
        self.locals
            .get(&slot)
            .map(|variable| variable.name.clone())
            .unwrap_or_else(|| format!("var{slot}"))
    }

    fn local_type(&mut self, slot: u16) -> String {
        match self.locals.get(&slot) {
            Some(variable) => {
                let signature = variable
                    .signature
                    .clone()
                    .unwrap_or_else(|| variable.descriptor.clone());
                render_signature(&signature, &mut self.imports)
            }
            None => "Object".to_string(),
        }
    }

    fn is_type_variable(&self, name: &str) -> bool {
        self.type_variables.contains(name) || self.method_type_variables.contains(name)
    }

    fn prepare_local_declaration(&mut self, slot: u16) {
        if self.ever_declared.contains(&slot) {
            let next = self.local_variant_cursor.get(&slot).copied().unwrap_or(0) + 1;
            if let Some(variable) = self
                .local_variants
                .get(&slot)
                .and_then(|variants| variants.get(next))
                .cloned()
            {
                self.local_variant_cursor.insert(slot, next);
                self.locals.insert(slot, variable);
            }
        } else {
            self.ever_declared.insert(slot);
        }
    }

    /// Compiler-generated locals (iterators, loop temporaries) have no
    /// `LocalVariableTable` entry; recover their type from the assigned value.
    fn infer_local(&mut self, slot: u16, value: &Expr) {
        if self.locals.contains_key(&slot) {
            return;
        }
        let Some(descriptor) = descriptor_of(value, &self.locals) else {
            return;
        };
        self.locals.insert(
            slot,
            LocalInfo {
                index: slot,
                name: format!("var{slot}"),
                descriptor,
                signature: None,
                start_pc: 0,
                length: 0,
            },
        );
    }

    fn lambda(
        &mut self,
        owner: &str,
        name: &str,
        desc: &str,
        kind: u8,
        captures: &[Expr],
    ) -> String {
        let unsupported = || "null".to_string();
        if kind == 8 {
            return format!("{}::new", self.imports.simple(owner));
        }
        let synthetic_local_lambda = owner == self.class.this_class && name.starts_with("lambda$");
        if captures.len() == 1 && kind != 6 && !synthetic_local_lambda {
            let receiver = self.expr(&captures[0], 15, false);
            return format!("{receiver}::{name}");
        }
        if captures.is_empty() && matches!(kind, 5 | 6 | 9) {
            if kind != 6 || !synthetic_local_lambda {
                return format!("{}::{name}", self.imports.simple(owner));
            }
        }
        if !matches!(kind, 5 | 6 | 7 | 9) {
            return unsupported();
        }
        if self.lambda_depth >= 8 || owner != self.class.this_class {
            return unsupported();
        }
        let Some(method) = self
            .class
            .methods
            .iter()
            .find(|method| method.name == name && method.descriptor == desc)
            .cloned()
        else {
            return unsupported();
        };
        let implementation_is_instance = method.access & 0x0008 == 0;
        if implementation_is_instance && captures.is_empty() {
            return unsupported();
        }
        let Some(code) = &method.code else {
            return unsupported();
        };
        let instructions = match jvm_ir::decode::decode(self.class, &code.bytes) {
            Ok(instructions) => instructions,
            Err(_) => return unsupported(),
        };
        let steps = jvm_ir::lower::lower(self.class, &method, &instructions);
        let nodes = jvm_structure::structure(&steps, &[], code.bytes.len() as u16);
        let Some((bodies, statement_body)) = direct_boolean_lambda(self.class, &instructions)
            .or_else(|| lambda_body_expression(&nodes))
            .map(|body| (vec![body], false))
            .or_else(|| lambda_body_statements(&nodes).map(|bodies| (bodies, true)))
        else {
            return unsupported();
        };

        let widths = descriptor_widths(&method.descriptor);
        let mut capture_index = 0usize;
        let mut substitutions = HashMap::new();
        let mut parameter_names = Vec::new();
        let mut slot = 0u16;
        if implementation_is_instance {
            substitutions.insert(0, captures[0].clone());
            capture_index = 1;
            slot = 1;
        }
        if widths.len() < captures.len().saturating_sub(capture_index) {
            return unsupported();
        }
        for width in widths.iter() {
            if capture_index < captures.len() {
                substitutions.insert(slot, captures[capture_index].clone());
                capture_index += 1;
            } else {
                let lambda_index = parameter_names.len();
                let name = code
                    .local_variables
                    .iter()
                    .find(|variable| variable.index == slot && variable.start_pc == 0)
                    .map(|variable| variable.name.clone())
                    .unwrap_or_else(|| format!("arg{lambda_index}"));
                substitutions.insert(slot, Expr::Raw(name.clone()));
                parameter_names.push(name);
            }
            slot += *width;
        }

        self.lambda_depth += 1;
        let rendered_bodies = bodies
            .iter()
            .map(|body| substitute_locals(body, &substitutions))
            .map(|body| {
                desc.rsplit_once(')')
                    .map(|(_, result)| coerce_for_descriptor(&body, result))
                    .unwrap_or(body)
            })
            .map(|body| self.expr(&body, 0, false))
            .collect::<Vec<_>>();
        self.lambda_depth -= 1;
        let body_text = if statement_body {
            if rendered_bodies.is_empty() {
                "{ }".to_string()
            } else {
                format!(
                    "{{ {}; }}",
                    rendered_bodies
                        .iter()
                        .map(|body| format!("{body};"))
                        .collect::<Vec<_>>()
                        .join(" ")
                )
            }
        } else {
            rendered_bodies.into_iter().next().unwrap_or_default()
        };
        let parameters = match parameter_names.len() {
            0 => "()".to_string(),
            1 => parameter_names[0].clone(),
            _ => format!("({})", parameter_names.join(", ")),
        };
        format!("{parameters} -> {body_text}")
    }

    fn expr(&mut self, expression: &Expr, parent_precedence: u8, diamond: bool) -> String {
        let (precedence, text) = match expression {
            Expr::Const(constant) => (15, self.constant(constant)),
            Expr::Local(slot) => (15, self.local_name(*slot)),
            Expr::PostIncrement(slot) => (15, format!("{}++", self.local_name(*slot))),
            Expr::Field {
                owner,
                name,
                desc,
                receiver,
                ..
            } if name == "this$0" => {
                let _ = receiver;
                let outer = desc
                    .strip_prefix('L')
                    .and_then(|desc| desc.strip_suffix(';'))
                    .unwrap_or(owner);
                (15, format!("{}.this", self.imports.simple(outer)))
            }
            Expr::Field {
                owner,
                name,
                is_static,
                receiver,
                ..
            } => {
                let prefix = if *is_static {
                    format!("{}.", self.imports.simple(owner.as_str()))
                } else {
                    match receiver.as_deref() {
                        Some(Expr::Local(0)) if self.instance => "this.".to_string(),
                        Some(Expr::Const(IConst::Int(0))) if self.instance => "this.".to_string(),
                        None => "this.".to_string(),
                        Some(receiver) => format!("{}.", self.expr(receiver, 15, false)),
                    }
                };
                (15, format!("{prefix}{name}"))
            }
            Expr::ArrayLoad { array, index, .. } => {
                let mut array_text = self.expr(array, 15, false);
                if matches!(
                    array.as_ref(),
                    Expr::NewArray { .. } | Expr::ArrayInitializer { .. }
                ) {
                    array_text = format!("({array_text})");
                }
                let index = self.expr(index, 0, false);
                (15, format!("{array_text}[{index}]"))
            }
            Expr::ArrayLength(array) => {
                let array = self.expr(array, 15, false);
                (15, format!("{array}.length"))
            }
            Expr::Bin(operator, left, right) => {
                let precedence = match operator {
                    BinOp::Add | BinOp::Sub => 11,
                    BinOp::Shl | BinOp::Shr | BinOp::UShr => 10,
                    BinOp::And => 7,
                    BinOp::Xor => 6,
                    BinOp::Or => 5,
                    BinOp::CondOr => 4,
                    _ => 12,
                };
                let symbol = match operator {
                    BinOp::Add => "+",
                    BinOp::Sub => "-",
                    BinOp::Mul => "*",
                    BinOp::Div => "/",
                    BinOp::Rem => "%",
                    BinOp::Shl => "<<",
                    BinOp::Shr => ">>",
                    BinOp::UShr => ">>>",
                    BinOp::And => "&",
                    BinOp::Or => "|",
                    BinOp::CondOr => "||",
                    BinOp::Xor => "^",
                };
                let left = self.expr(left, precedence, false);
                let right = self.expr(right, precedence + 1, false);
                (precedence, format!("{left} {symbol} {right}"))
            }
            Expr::Cmp {
                op, left, right, ..
            } => {
                if let Expr::Const(IConst::Bool(false)) = &**right {
                    let inner = self.expr(left, 14, false);
                    let text = if *op == CmpOp::Eq {
                        format!("!{inner}")
                    } else {
                        inner
                    };
                    (14, text)
                } else if matches!(&**right, Expr::Const(IConst::Int(0)))
                    && descriptor_of(left, &self.locals).as_deref() == Some("Z")
                {
                    let inner = self.expr(left, 14, false);
                    let text = if *op == CmpOp::Eq {
                        format!("!{inner}")
                    } else {
                        inner
                    };
                    (14, text)
                } else {
                    let symbol = match op {
                        CmpOp::Eq => "==",
                        CmpOp::Ne => "!=",
                        CmpOp::Lt => "<",
                        CmpOp::Ge => ">=",
                        CmpOp::Gt => ">",
                        CmpOp::Le => "<=",
                    };
                    let left = self.expr(left, 9, false);
                    let right = self.expr(right, 9, false);
                    (8, format!("{left} {symbol} {right}"))
                }
            }
            Expr::Truthy(inner) => {
                let text = self.expr(inner, parent_precedence, diamond);
                (parent_precedence, text)
            }
            Expr::Neg(inner) => (13, format!("-{}", self.expr(inner, 13, false))),
            Expr::BitNot(inner) => (13, format!("~{}", self.expr(inner, 13, false))),
            Expr::Cast { expr, ty } => {
                // A type variable named `F` must not be read as the `float`
                // descriptor, which is what `render_signature` would do.
                let rendered = if self.is_type_variable(ty) {
                    ty.clone()
                } else {
                    render_signature(ty, &mut self.imports)
                };
                let inner = self.expr(expr, 13, false);
                (13, format!("({rendered}) {inner}"))
            }
            Expr::InstanceOf { expr, ty } => {
                let inner = self.expr(expr, 15, false);
                let rendered = self.imports.simple(ty.as_str());
                (9, format!("{inner} instanceof {rendered}"))
            }
            Expr::New { ty, desc, args } => {
                let rendered = self.imports.simple(ty.as_str());
                let generic = if diamond { "<>" } else { "" };
                // A non-static inner class takes its enclosing instance as the
                // first constructor parameter in bytecode, but Java source
                // never passes it explicitly (`new Inner(...)` or
                // `outer.new Inner(...)`).
                let mut visible = args.as_slice();
                let mut qualifier = String::new();
                if let Some(outer) = self.enclosing_instance_type(ty) {
                    if desc.starts_with(&format!("(L{outer};")) && !args.is_empty() {
                        match &args[0] {
                            Expr::Local(0) if self.instance => {}
                            Expr::Const(IConst::Int(0)) if self.instance => {}
                            receiver => {
                                qualifier = format!("{}.", self.expr(receiver, 15, false));
                            }
                        }
                        visible = &args[1..];
                    }
                }
                let mut parameter_types = method_parameter_descriptors(desc);
                let mut visible = visible;
                if parameter_types
                    .last()
                    .is_some_and(|descriptor| descriptor_is_synthetic_marker(descriptor))
                    && visible.len() == parameter_types.len()
                    && !visible.is_empty()
                {
                    parameter_types.pop();
                    visible = &visible[..visible.len() - 1];
                }
                let offset = args.len().saturating_sub(visible.len());
                let coerced: Vec<Expr> = visible
                    .iter()
                    .enumerate()
                    .map(|(index, argument)| {
                        parameter_types
                            .get(index + offset)
                            .map(|descriptor| coerce_for_descriptor(argument, descriptor))
                            .unwrap_or_else(|| argument.clone())
                    })
                    .collect();
                let arguments = self.expressions(&coerced);
                (15, format!("{qualifier}new {rendered}{generic}({arguments})"))
            }
            Expr::ArrayInitializer { ty, values } => {
                let element = if ty.starts_with('[') {
                    render_descriptor(ty, &mut self.imports)
                } else if ty.contains('/') {
                    self.imports.simple(ty.as_str())
                } else {
                    ty.clone()
                };
                let element_descriptor = match element.as_str() {
                    "boolean" => "Z",
                    "char" => "C",
                    "byte" => "B",
                    "short" => "S",
                    _ => "",
                };
                let coerced: Vec<Expr> = values
                    .iter()
                    .map(|value| coerce_for_descriptor(value, element_descriptor))
                    .collect();
                let values = self.expressions(&coerced);
                (15, format!("new {element}[]{{{values}}}"))
            }
            Expr::NewArray { ty, dimensions } => {
                let array_depth = ty.bytes().take_while(|byte| *byte == b'[').count();
                let base_ty = &ty[array_depth..];
                let element = if base_ty.starts_with('L') {
                    render_descriptor(base_ty, &mut self.imports)
                } else if base_ty.len() == 1 && ty.starts_with('[') {
                    primitive(base_ty.as_bytes()[0])
                } else if base_ty.contains('/') {
                    self.imports.simple(base_ty)
                } else {
                    base_ty.to_string()
                };
                let dimensions_text = dimensions
                    .iter()
                    .map(|dimension| self.expr(dimension, 0, false))
                    .collect::<Vec<_>>()
                    .join("][");
                let trailing = "[]".repeat((array_depth + 1).saturating_sub(dimensions.len()));
                (15, format!("new {element}[{dimensions_text}]{trailing}"))
            }
            Expr::Invoke {
                owner,
                name,
                desc,
                args,
                receiver,
                ..
            } if name == "<init>" && matches!(receiver.as_deref(), Some(Expr::Local(0))) => {
                let keyword = if owner == &self.class.this_class {
                    "this"
                } else {
                    "super"
                };
                let outer_class = self
                    .class
                    .inner_classes
                    .iter()
                    .find(|entry| entry.inner_class == self.class.this_class)
                    .and_then(|entry| entry.outer_class.as_ref());
                let hides_outer_argument = owner == &self.class.this_class
                    && outer_class.is_some_and(|outer| desc.starts_with(&format!("(L{outer};")));
                let visible_args =
                    if owner == &self.class.this_class && self.class.is_enum() && args.len() >= 2 {
                        &args[2..]
                    } else if hides_outer_argument && !args.is_empty() {
                        &args[1..]
                    } else {
                        args
                    };
                let mut parameter_types = method_parameter_descriptors(desc);
                let mut visible_args = visible_args;
                if parameter_types
                    .last()
                    .is_some_and(|descriptor| descriptor_is_synthetic_marker(descriptor))
                    && visible_args.len() == parameter_types.len()
                    && !visible_args.is_empty()
                {
                    parameter_types.pop();
                    visible_args = &visible_args[..visible_args.len() - 1];
                }
                let offset = args.len().saturating_sub(visible_args.len());
                let coerced: Vec<Expr> = visible_args
                    .iter()
                    .enumerate()
                    .map(|(index, argument)| {
                        parameter_types
                            .get(index + offset)
                            .map(|descriptor| coerce_for_descriptor(argument, descriptor))
                            .unwrap_or_else(|| argument.clone())
                    })
                    .collect();
                let arguments = self.expressions(&coerced);
                (15, format!("{keyword}({arguments})"))
            }
            Expr::Invoke {
                owner,
                name,
                desc,
                args,
                ..
            } if owner == "java/lang/String"
                && name == "valueOf"
                && args.len() == 1
                && method_parameter_descriptors(desc)
                    .first()
                    .is_some_and(|parameter| parameter == "Ljava/lang/String;") =>
            {
                // Only `valueOf(String)` is the identity. Eliding the other
                // overloads turns a String into a char/int/array and breaks
                // both the type and the value.
                let text = self.expr(&args[0], 15, false);
                (15, text)
            }
            Expr::Invoke {
                owner,
                name,
                desc,
                args,
                is_static,
                receiver,
            } => {
                let parameter_types = method_parameter_descriptors(desc);
                let coerced_args: Vec<Expr> = args
                    .iter()
                    .enumerate()
                    .map(|(index, argument)| {
                        parameter_types
                            .get(index)
                            .map(|descriptor| coerce_for_descriptor(argument, descriptor))
                            .unwrap_or_else(|| argument.clone())
                    })
                    .collect();
                let arguments = self.expressions(&coerced_args);
                let target = if *is_static {
                    self.imports.simple(owner.as_str())
                } else {
                    match receiver.as_deref() {
                        Some(Expr::Local(0)) if self.instance => String::new(),
                        Some(Expr::Const(IConst::Int(0))) if self.instance => String::new(),
                        None => String::new(),
                        Some(receiver) => self.expr(receiver, 15, false),
                    }
                };
                let prefix = if target.is_empty() {
                    String::new()
                } else {
                    format!("{target}.")
                };
                (15, format!("{prefix}{name}({arguments})"))
            }
            Expr::Ternary {
                condition,
                then,
                otherwise,
            } => {
                let condition = self.expr(condition, 0, false);
                let then = self.expr(then, 0, false);
                let otherwise = self.expr(otherwise, 0, false);
                (3, format!("{condition} ? {then} : {otherwise}"))
            }
            Expr::Lambda {
                owner,
                name,
                desc,
                kind,
                captures,
                ..
            } => (1, self.lambda(owner, name, desc, *kind, captures)),
            Expr::Raw(text) => (15, text.clone()),
        };

        if precedence < parent_precedence {
            format!("({text})")
        } else {
            text
        }
    }

    /// The enclosing class of `ty` when it is a *non-static* nested class we
    /// are in the middle of printing, i.e. when its constructor takes a hidden
    /// enclosing-instance argument.
    fn enclosing_instance_type(&self, ty: &str) -> Option<String> {
        let entry = self
            .class
            .inner_classes
            .iter()
            .find(|entry| entry.inner_class == ty)?;
        if entry.access & 0x0008 != 0 {
            return None;
        }
        if let Some(outer) = &entry.outer_class {
            return Some(outer.clone());
        }
        let (outer, _) = ty.rsplit_once('$')?;
        Some(outer.to_string())
    }

    /// javac infers the type arguments of a call from the assignment context,
    /// and that context is gone once the value is rebuilt. When the declared
    /// return type is generic and the expression's own erasure is narrower,
    /// put the cast back so the call still type-checks.
    fn cast_to_generic_return(&mut self, value: Expr) -> Expr {
        let target = self.method_return.clone();
        let target_raw = raw_type(&target);
        if !target.contains('<') && !self.is_type_variable(&target_raw) {
            return value;
        }
        if matches!(value, Expr::Cast { .. } | Expr::Const(_)) {
            return value;
        }
        // A ternary has no descriptor of its own: javac types it from the
        // assignment context, which is exactly what was lost. When the branch
        // values disagree with a generic return type, re-state the cast.
        let ternary = matches!(value, Expr::Ternary { .. });
        let expression_raw = match descriptor_of(&value, &self.locals) {
            Some(descriptor) => raw_type(&render_signature(&descriptor, &mut Imports::new(""))),
            None if ternary => String::new(),
            None => return value,
        };
        // A ternary's branches only share the erasure; the type arguments that
        // make it `Class<T>` rather than `Class<? extends Object>` came from the
        // assignment context, so re-state them.
        if (!ternary || !target.contains('<'))
            && (expression_raw == target_raw
                || expression_raw == "Object"
                || target_raw == "Object")
        {
            return value;
        }
        if target_raw == "Object" {
            return value;
        }
        Expr::Cast {
            expr: Box::new(value),
            ty: target,
        }
    }

    fn expressions(&mut self, expressions: &[Expr]) -> String {
        expressions
            .iter()
            .map(|expression| self.expr(expression, 0, false))
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn constant(&mut self, constant: &IConst) -> String {
        match constant {
            IConst::Int(value) => value.to_string(),
            IConst::Long(value) => format!("{value}L"),
            IConst::Float(value) => {
                if value.fract() == 0.0 {
                    format!("{value:.1}f")
                } else {
                    format!("{value}f")
                }
            }
            IConst::Double(value) => {
                if value.fract() == 0.0 {
                    format!("{value:.1}")
                } else {
                    value.to_string()
                }
            }
            IConst::String(value) => format!("\"{}\"", escape(value)),
            IConst::Class(name) => format!("{}.class", self.imports.simple(name.as_str())),
            IConst::Null => "null".to_string(),
            IConst::Bool(value) => value.to_string(),
        }
    }
}

fn anonymous_enum_constant_body(class: &ClassFile, imports: &mut Imports) -> String {
    let package = package_of(class);
    let mut printer = Printer {
        class,
        imports,
        package,
        simple_name: class
            .this_class
            .rsplit('/')
            .next()
            .unwrap_or("Anonymous")
            .to_string(),
        locals: HashMap::new(),
        local_variants: HashMap::new(),
        local_variant_cursor: HashMap::new(),
        declared: HashSet::new(),
        ever_declared: HashSet::new(),
        instance: true,
        method_return: String::new(),
        method_return_descriptor: "V".to_string(),
        field_initializers: HashMap::new(),
        type_variables: class_type_variables(class),
        method_type_variables: HashSet::new(),
        class_access: class.access,
        lambda_depth: 0,
        breakable_depth: 0,
    };
    let mut out = String::new();
    let mut first = true;
    for method in &class.methods {
        if method.synthetic || matches!(method.name.as_str(), "<init>" | "<clinit>") {
            continue;
        }
        if !first {
            out.push('\n');
        }
        first = false;
        out.push_str(&printer.print_method(method, 2));
    }
    out
}

fn assigned_slots(nodes: &[Node], out: &mut HashSet<u16>) {
    for node in nodes {
        match node {
            Node::Simple(statements) => {
                for statement in statements {
                    if let Stmt::Assign {
                        target: AssignTarget::Local(slot),
                        ..
                    } = statement
                    {
                        out.insert(*slot);
                    }
                }
            }
            Node::If {
                then_body,
                else_body,
                ..
            } => {
                assigned_slots(then_body, out);
                assigned_slots(else_body, out);
            }
            Node::While { body, .. } | Node::ForEach { body, .. } => assigned_slots(body, out),
            Node::TryCatch {
                body,
                catches,
                finally_body,
            } => {
                assigned_slots(body, out);
                for catch in catches {
                    assigned_slots(&catch.body, out);
                }
                assigned_slots(finally_body, out);
            }
            Node::Switch { cases, default, .. } => {
                for (_, body) in cases {
                    assigned_slots(body, out);
                }
                assigned_slots(default, out);
            }
            Node::Break | Node::Continue => {}
        }
    }
}

fn joined_assignment_slots(nodes: &[Node]) -> Vec<u16> {
    let mut result = HashSet::new();
    collect_joined_assignment_slots(nodes, &mut result);
    let mut result = result.into_iter().collect::<Vec<_>>();
    result.sort_unstable();
    result
}

fn collect_joined_assignment_slots(nodes: &[Node], result: &mut HashSet<u16>) {
    for node in nodes {
        match node {
            Node::If {
                then_body,
                else_body,
                ..
            } if !else_body.is_empty() => {
                let mut then_slots = HashSet::new();
                let mut else_slots = HashSet::new();
                assigned_slots(then_body, &mut then_slots);
                assigned_slots(else_body, &mut else_slots);
                result.extend(then_slots.intersection(&else_slots).copied());
                collect_joined_assignment_slots(then_body, result);
                collect_joined_assignment_slots(else_body, result);
            }
            Node::If { then_body, .. } => collect_joined_assignment_slots(then_body, result),
            Node::While { body, .. } | Node::ForEach { body, .. } => {
                collect_joined_assignment_slots(body, result)
            }
            Node::TryCatch {
                body,
                catches,
                finally_body,
            } => {
                collect_joined_assignment_slots(body, result);
                for catch in catches {
                    collect_joined_assignment_slots(&catch.body, result);
                }
                collect_joined_assignment_slots(finally_body, result);
            }
            Node::Switch { cases, default, .. } => {
                for (_, body) in cases {
                    collect_joined_assignment_slots(body, result);
                }
                collect_joined_assignment_slots(default, result);
            }
            Node::Simple(_) | Node::Break | Node::Continue => {}
        }
    }
}

fn first_assigned_value(nodes: &[Node], slot: u16) -> Option<&Expr> {
    for node in nodes {
        match node {
            Node::Simple(statements) => {
                for statement in statements {
                    if let Stmt::Assign {
                        target: AssignTarget::Local(index),
                        value,
                    } = statement
                    {
                        if *index == slot {
                            return Some(value);
                        }
                    }
                }
            }
            Node::If {
                then_body,
                else_body,
                ..
            } => {
                if let Some(value) = first_assigned_value(then_body, slot) {
                    return Some(value);
                }
                if let Some(value) = first_assigned_value(else_body, slot) {
                    return Some(value);
                }
            }
            Node::While { body, .. } | Node::ForEach { body, .. } => {
                if let Some(value) = first_assigned_value(body, slot) {
                    return Some(value);
                }
            }
            Node::TryCatch {
                body,
                catches,
                finally_body,
            } => {
                if let Some(value) = first_assigned_value(body, slot) {
                    return Some(value);
                }
                for catch in catches {
                    if let Some(value) = first_assigned_value(&catch.body, slot) {
                        return Some(value);
                    }
                }
                if let Some(value) = first_assigned_value(finally_body, slot) {
                    return Some(value);
                }
            }
            Node::Switch { cases, default, .. } => {
                for (_, body) in cases {
                    if let Some(value) = first_assigned_value(body, slot) {
                        return Some(value);
                    }
                }
                if let Some(value) = first_assigned_value(default, slot) {
                    return Some(value);
                }
            }
            Node::Break | Node::Continue => {}
        }
    }
    None
}

fn adapt_return_cast(expression: Expr, method_return: &str, returns_type_variable: bool) -> Expr {
    match expression {
        Expr::Cast { expr, ty } if method_return.ends_with("[]") && method_return != "Object[]" => {
            let rendered_erasure = render_signature(&ty, &mut Imports::new(""));
            if raw_type(&rendered_erasure) == "Object[]" || rendered_erasure == "Object[]" {
                Expr::Cast {
                    expr,
                    ty: method_return.to_string(),
                }
            } else {
                Expr::Cast { expr, ty }
            }
        }
        Expr::Ternary {
            condition,
            then,
            otherwise,
        } => Expr::Ternary {
            condition,
            then: Box::new(adapt_return_cast(
                *then,
                method_return,
                returns_type_variable,
            )),
            otherwise: Box::new(adapt_return_cast(
                *otherwise,
                method_return,
                returns_type_variable,
            )),
        },
        other if returns_type_variable => Expr::Cast {
            expr: Box::new(other),
            ty: method_return.to_string(),
        },
        other => other,
    }
}

fn coerce_for_descriptor(expression: &Expr, descriptor: &str) -> Expr {
    match descriptor {
        "Z" | "boolean" => match expression {
            Expr::Const(IConst::Int(0)) => Expr::Const(IConst::Bool(false)),
            Expr::Const(IConst::Int(1)) => Expr::Const(IConst::Bool(true)),
            Expr::Ternary {
                condition,
                then,
                otherwise,
            } => Expr::Ternary {
                condition: condition.clone(),
                then: Box::new(coerce_for_descriptor(then, descriptor)),
                otherwise: Box::new(coerce_for_descriptor(otherwise, descriptor)),
            },
            _ => expression.clone(),
        },
        "C" | "char" => match expression {
            Expr::Const(IConst::Int(_)) => Expr::Cast {
                expr: Box::new(expression.clone()),
                ty: "char".to_string(),
            },
            Expr::Ternary {
                condition,
                then,
                otherwise,
            } => Expr::Ternary {
                condition: condition.clone(),
                then: Box::new(coerce_for_descriptor(then, descriptor)),
                otherwise: Box::new(coerce_for_descriptor(otherwise, descriptor)),
            },
            _ => expression.clone(),
        },
        "B" | "byte" | "S" | "short" => match expression {
            Expr::Const(IConst::Int(_)) => Expr::Cast {
                expr: Box::new(expression.clone()),
                ty: if matches!(descriptor, "B" | "byte") {
                    "byte"
                } else {
                    "short"
                }
                .to_string(),
            },
            _ => expression.clone(),
        },
        _ => expression.clone(),
    }
}

fn method_parameter_descriptors(descriptor: &str) -> Vec<String> {
    let bytes = descriptor.as_bytes();
    let mut result = Vec::new();
    let mut pos = 1;
    while pos < bytes.len() && bytes[pos] != b')' {
        let start = pos;
        while bytes.get(pos) == Some(&b'[') {
            pos += 1;
        }
        if bytes.get(pos) == Some(&b'L') {
            while pos < bytes.len() && bytes[pos] != b';' {
                pos += 1;
            }
            pos += 1;
        } else {
            pos += 1;
        }
        if pos <= bytes.len() {
            result.push(descriptor[start..pos].to_string());
        }
    }
    result
}

fn strip_enum_super_call(nodes: &mut [Node], this_class: &str) {
    for node in nodes {
        if let Node::Simple(statements) = node {
            if matches!(
                statements.first(),
                Some(Stmt::Expression(Expr::Invoke { name, owner, .. }))
                    if name == "<init>" && owner != this_class
            ) {
                statements.remove(0);
            }
            return;
        }
    }
}

fn strip_outer_this_assignments(nodes: &mut [Node]) {
    for node in nodes {
        if let Node::Simple(statements) = node {
            statements.retain(|statement| {
                !matches!(
                    statement,
                    Stmt::Assign {
                        target: AssignTarget::Field { name, .. },
                        ..
                    } if name == "this$0"
                )
            });
        }
    }
}

fn direct_boolean_lambda(class: &ClassFile, instructions: &[jvm_ir::decode::Insn]) -> Option<Expr> {
    // javac lowers a boolean-returning expression lambda as:
    //   value; conditional-branch false-path; true; goto end; false; end: ireturn
    // Recognize the common no-argument method-call form directly because the
    // general structurer does not yet fold divergent boolean return values.
    if instructions.len() != 7 {
        return None;
    }
    let load = &instructions[0];
    let invoke = &instructions[1];
    let branch = &instructions[2];
    let fallthrough = &instructions[3];
    let goto = &instructions[4];
    let target = &instructions[5];
    let ret = &instructions[6];
    if goto.op != 167 || ret.op != 172 || !(153..=154).contains(&branch.op) {
        return None;
    }
    if branch.target != Some(target.offset) || goto.target != Some(ret.offset) {
        return None;
    }
    let boolean = |instruction: &jvm_ir::decode::Insn| match instruction.op {
        3 => Some(false),
        4 => Some(true),
        _ => None,
    };
    let fallthrough_value = boolean(fallthrough)?;
    let target_value = boolean(target)?;

    let slot = match load.op {
        25 => *load.operands.first()? as u16,
        42..=45 => load.op as u16 - 42,
        _ => return None,
    };
    if invoke.op != 182 {
        return None;
    }
    let (owner, name, desc) = class
        .constant_pool
        .member_ref(*invoke.operands.first()? as u16)
        .ok()?;
    let invocation = Expr::Invoke {
        owner,
        name,
        desc,
        args: Vec::new(),
        is_static: false,
        receiver: Some(Box::new(Expr::Local(slot))),
    };

    // ifeq jumps when the value is false; ifne jumps when it is true.
    let positive = match (branch.op, fallthrough_value, target_value) {
        (153, true, false) | (154, false, true) => true,
        (153, false, true) | (154, true, false) => false,
        _ => return None,
    };
    Some(if positive {
        invocation
    } else {
        Expr::Cmp {
            op: CmpOp::Eq,
            left: Box::new(invocation),
            right: Box::new(Expr::Const(IConst::Bool(false))),
            reference: false,
        }
    })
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

fn boolean_value(expression: &Expr) -> Option<bool> {
    match expression {
        Expr::Const(IConst::Bool(value)) => Some(*value),
        _ => None,
    }
}

fn boolean_expression(condition: Expr, then: Expr, otherwise: Expr) -> Expr {
    match (boolean_value(&then), boolean_value(&otherwise)) {
        (Some(true), Some(false)) => condition,
        (Some(false), Some(true)) => Expr::Cmp {
            op: CmpOp::Eq,
            left: Box::new(condition),
            right: Box::new(Expr::Const(IConst::Bool(false))),
            reference: false,
        },
        _ => Expr::Ternary {
            condition: Box::new(condition),
            then: Box::new(then),
            otherwise: Box::new(otherwise),
        },
    }
}

fn lambda_body_statements(nodes: &[Node]) -> Option<Vec<Expr>> {
    let nodes = nodes
        .iter()
        .filter(|node| !matches!(node, Node::Simple(statements) if statements.is_empty()))
        .collect::<Vec<_>>();
    let [Node::Simple(statements)] = nodes.as_slice() else {
        return None;
    };
    let mut expressions = Vec::new();
    for (position, statement) in statements.iter().enumerate() {
        match statement {
            Stmt::Expression(expression) => expressions.push(expression.clone()),
            Stmt::Nop => {}
            Stmt::Return(None) if position + 1 == statements.len() => {}
            _ => return None,
        }
    }
    Some(expressions)
}

fn lambda_body_expression(nodes: &[Node]) -> Option<Expr> {
    let nodes = nodes
        .iter()
        .filter(|node| !matches!(node, Node::Simple(statements) if statements.is_empty()))
        .collect::<Vec<_>>();
    match nodes.as_slice() {
        [
            Node::If {
                condition,
                then_body,
                else_body,
                ..
            },
        ] if !else_body.is_empty() => {
            let then = (then_body.len() == 1).then(|| returned_expression(&then_body[0]))??;
            let otherwise =
                (else_body.len() == 1).then(|| returned_expression(&else_body[0]))??;
            Some(boolean_expression(condition.clone(), then, otherwise))
        }
        [node] => returned_expression(node),
        [
            Node::If {
                condition,
                then_body,
                else_body,
                ..
            },
            tail,
        ] if else_body.is_empty() => {
            let then = (then_body.len() == 1).then(|| returned_expression(&then_body[0]))??;
            let otherwise = returned_expression(tail)?;
            Some(boolean_expression(condition.clone(), then, otherwise))
        }
        _ => None,
    }
}

fn substitute_locals(expression: &Expr, substitutions: &HashMap<u16, Expr>) -> Expr {
    if let Expr::Local(slot) = expression {
        if let Some(replacement) = substitutions.get(slot) {
            return replacement.clone();
        }
    }
    if let Expr::PostIncrement(slot) = expression {
        if let Some(replacement) = substitutions.get(slot) {
            return match replacement {
                Expr::Raw(name) => Expr::Raw(format!("{name}++")),
                Expr::Local(slot) => Expr::PostIncrement(*slot),
                other => other.clone(),
            };
        }
    }
    let sub = |expr: &Expr| substitute_locals(expr, substitutions);
    let boxed = |expr: &Box<Expr>| Box::new(sub(expr));
    match expression {
        Expr::Const(_) | Expr::Local(_) | Expr::PostIncrement(_) | Expr::Raw(_) => {
            expression.clone()
        }
        Expr::Field {
            owner,
            name,
            desc,
            is_static,
            receiver,
        } => Expr::Field {
            owner: owner.clone(),
            name: name.clone(),
            desc: desc.clone(),
            is_static: *is_static,
            receiver: receiver.as_ref().map(boxed),
        },
        Expr::ArrayLoad { array, index, desc } => Expr::ArrayLoad {
            array: boxed(array),
            index: boxed(index),
            desc: desc.clone(),
        },
        Expr::ArrayLength(array) => Expr::ArrayLength(boxed(array)),
        Expr::Bin(op, left, right) => Expr::Bin(*op, boxed(left), boxed(right)),
        Expr::Cmp {
            op,
            left,
            right,
            reference,
        } => Expr::Cmp {
            op: *op,
            left: boxed(left),
            right: boxed(right),
            reference: *reference,
        },
        Expr::Truthy(inner) => Expr::Truthy(boxed(inner)),
        Expr::Neg(inner) => Expr::Neg(boxed(inner)),
        Expr::BitNot(inner) => Expr::BitNot(boxed(inner)),
        Expr::Cast { expr, ty } => Expr::Cast {
            expr: boxed(expr),
            ty: ty.clone(),
        },
        Expr::InstanceOf { expr, ty } => Expr::InstanceOf {
            expr: boxed(expr),
            ty: ty.clone(),
        },
        Expr::New { ty, desc, args } => Expr::New {
            ty: ty.clone(),
            desc: desc.clone(),
            args: args.iter().map(sub).collect(),
        },
        Expr::NewArray { ty, dimensions } => Expr::NewArray {
            ty: ty.clone(),
            dimensions: dimensions.iter().map(sub).collect(),
        },
        Expr::ArrayInitializer { ty, values } => Expr::ArrayInitializer {
            ty: ty.clone(),
            values: values.iter().map(sub).collect(),
        },
        Expr::Invoke {
            owner,
            name,
            desc,
            args,
            is_static,
            receiver,
        } => Expr::Invoke {
            owner: owner.clone(),
            name: name.clone(),
            desc: desc.clone(),
            args: args.iter().map(sub).collect(),
            is_static: *is_static,
            receiver: receiver.as_ref().map(boxed),
        },
        Expr::Lambda {
            owner,
            name,
            desc,
            sam_desc,
            kind,
            captures,
        } => Expr::Lambda {
            owner: owner.clone(),
            name: name.clone(),
            desc: desc.clone(),
            sam_desc: sam_desc.clone(),
            kind: *kind,
            captures: captures.iter().map(sub).collect(),
        },
        Expr::Ternary {
            condition,
            then,
            otherwise,
        } => Expr::Ternary {
            condition: boxed(condition),
            then: boxed(then),
            otherwise: boxed(otherwise),
        },
    }
}

fn descriptor_of(expression: &Expr, locals: &HashMap<u16, LocalInfo>) -> Option<String> {
    Some(match expression {
        Expr::Local(slot) => {
            let variable = locals.get(slot)?;
            variable
                .signature
                .clone()
                .unwrap_or_else(|| variable.descriptor.clone())
        }
        Expr::PostIncrement(_) => "I".to_string(),
        Expr::Invoke { desc, .. } => desc.rsplit_once(')')?.1.to_string(),
        Expr::Field { desc, .. } => desc.clone(),
        Expr::ArrayLoad { array, desc, .. } => descriptor_of(array, locals)
            .filter(|array_desc| array_desc.starts_with('['))
            .map(|array_desc| array_desc[1..].to_string())
            .unwrap_or_else(|| desc.clone()),
        Expr::ArrayLength(_) => "I".to_string(),
        Expr::Cast { ty, .. } => type_to_descriptor(ty),
        Expr::New { ty, .. } => format!("L{ty};"),
        Expr::NewArray { ty, dimensions } => {
            format!("{}{}", "[".repeat(dimensions.len()), type_to_descriptor(ty))
        }
        Expr::ArrayInitializer { ty, .. } => {
            format!("[{}", type_to_descriptor(ty))
        }
        Expr::InstanceOf { .. } | Expr::Cmp { .. } => "Z".to_string(),
        Expr::Bin(_, left, _) => descriptor_of(left, locals)?,
        Expr::Ternary { then, .. } => descriptor_of(then, locals)?,
        Expr::Const(value) => match value {
            IConst::Int(_) => "I",
            IConst::Long(_) => "J",
            IConst::Float(_) => "F",
            IConst::Double(_) => "D",
            IConst::Bool(_) => "Z",
            IConst::String(_) => "Ljava/lang/String;",
            IConst::Class(_) => "Ljava/lang/Class;",
            IConst::Null => "Ljava/lang/Object;",
        }
        .to_string(),
        Expr::Truthy(inner) | Expr::Neg(inner) | Expr::BitNot(inner) => {
            descriptor_of(inner, locals)?
        }
        Expr::Lambda { sam_desc, .. } => sam_desc.rsplit_once(')')?.1.to_string(),
        Expr::Raw(_) => return None,
    })
}

fn type_to_descriptor(ty: &str) -> String {
    match ty {
        "int" => "I".to_string(),
        "long" => "J".to_string(),
        "float" => "F".to_string(),
        "double" => "D".to_string(),
        "boolean" => "Z".to_string(),
        "byte" => "B".to_string(),
        "char" => "C".to_string(),
        "short" => "S".to_string(),
        "void" => "V".to_string(),
        other if other.starts_with('[') || other.starts_with('L') => other.to_string(),
        other => format!("L{other};"),
    }
}

fn is_parameter_copy(value: &Expr) -> bool {
    match value {
        Expr::Local(_) => true,
        Expr::Cast { expr, .. } => matches!(**expr, Expr::Local(_)),
        _ => false,
    }
}

fn escape(value: &str) -> String {
    let mut out = String::new();
    for c in value.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            other => out.push(other),
        }
    }
    out
}

/// True when the expression mentions a local variable. Such an initialiser
/// belongs to a block (`static { ... }` or constructor body) and cannot be
/// moved onto the field declaration.
fn references_local(expression: &Expr) -> bool {
    let mut found = false;
    visit_expr(expression, &mut |candidate| {
        if matches!(candidate, Expr::Local(_)) {
            found = true;
        }
    });
    found
}

/// Depth-first visit of every sub-expression.
fn visit_expr(expression: &Expr, visit: &mut impl FnMut(&Expr)) {
    visit(expression);
    match expression {
        Expr::Const(_) | Expr::Local(_) | Expr::Raw(_) | Expr::PostIncrement(_) => {}
        Expr::Field { receiver, .. } => {
            if let Some(receiver) = receiver {
                visit_expr(receiver, visit);
            }
        }
        Expr::ArrayLoad { array, index, .. } => {
            visit_expr(array, visit);
            visit_expr(index, visit);
        }
        Expr::ArrayLength(array) => visit_expr(array, visit),
        Expr::Bin(_, left, right) | Expr::Cmp { left, right, .. } => {
            visit_expr(left, visit);
            visit_expr(right, visit);
        }
        Expr::Truthy(inner) | Expr::Neg(inner) | Expr::BitNot(inner) => visit_expr(inner, visit),
        Expr::Cast { expr, .. } | Expr::InstanceOf { expr, .. } => visit_expr(expr, visit),
        Expr::New { args, .. } => {
            for arg in args {
                visit_expr(arg, visit);
            }
        }
        Expr::NewArray { dimensions, .. } => {
            for dimension in dimensions {
                visit_expr(dimension, visit);
            }
        }
        Expr::ArrayInitializer { values, .. } => {
            for value in values {
                visit_expr(value, visit);
            }
        }
        Expr::Invoke { receiver, args, .. } => {
            if let Some(receiver) = receiver {
                visit_expr(receiver, visit);
            }
            for arg in args {
                visit_expr(arg, visit);
            }
        }
        Expr::Lambda { captures, .. } => {
            for capture in captures {
                visit_expr(capture, visit);
            }
        }
        Expr::Ternary {
            condition,
            then,
            otherwise,
        } => {
            visit_expr(condition, visit);
            visit_expr(then, visit);
            visit_expr(otherwise, visit);
        }
    }
}

fn collect_initializers(nodes: &[Node], out: &mut HashMap<String, Expr>) {
    for node in nodes {
        match node {
            Node::Simple(statements) => {
                for statement in statements {
                    if let Stmt::Assign {
                        target: AssignTarget::Field { name, receiver, .. },
                        value,
                    } = statement
                    {
                        if matches!(receiver.as_deref(), Some(Expr::Local(0)) | None)
                            && !is_parameter_copy(value)
                        {
                            out.entry(name.clone()).or_insert_with(|| value.clone());
                        }
                    }
                }
            }
            Node::If {
                then_body,
                else_body,
                ..
            } => {
                collect_initializers(then_body, out);
                collect_initializers(else_body, out);
            }
            Node::While { body, .. } | Node::ForEach { body, .. } => {
                collect_initializers(body, out)
            }
            Node::Switch { cases, default, .. } => {
                for (_, body) in cases {
                    collect_initializers(body, out);
                }
                collect_initializers(default, out);
            }
            _ => {}
        }
    }
}

fn count_initializer_writes(nodes: &[Node], counts: &mut HashMap<String, usize>) {
    for node in nodes {
        match node {
            Node::Simple(statements) => {
                for statement in statements {
                    if let Stmt::Assign {
                        target: AssignTarget::Field { name, receiver, .. },
                        ..
                    } = statement
                    {
                        if matches!(receiver.as_deref(), Some(Expr::Local(0)) | None) {
                            *counts.entry(name.clone()).or_insert(0) += 1;
                        }
                    }
                }
            }
            Node::If {
                then_body,
                else_body,
                ..
            } => {
                count_initializer_writes(then_body, counts);
                count_initializer_writes(else_body, counts);
            }
            Node::While { body, .. } | Node::ForEach { body, .. } => {
                count_initializer_writes(body, counts)
            }
            Node::Switch { cases, default, .. } => {
                for (_, body) in cases {
                    count_initializer_writes(body, counts);
                }
                count_initializer_writes(default, counts);
            }
            _ => {}
        }
    }
}

fn remove_initializer_assignments(nodes: &mut Vec<Node>, initializers: &HashMap<String, Expr>) {
    for node in nodes.iter_mut() {
        match node {
            Node::Simple(statements) => {
                statements.retain(|statement| {
                    !matches!(
                        statement,
                        Stmt::Assign {
                            target: AssignTarget::Field { name, receiver, .. },
                            ..
                        } if initializers.contains_key(name)
                            && matches!(receiver.as_deref(), Some(Expr::Local(0)) | None)
                    )
                });
            }
            Node::If {
                then_body,
                else_body,
                ..
            } => {
                remove_initializer_assignments(then_body, initializers);
                remove_initializer_assignments(else_body, initializers);
            }
            Node::While { body, .. } | Node::ForEach { body, .. } => {
                remove_initializer_assignments(body, initializers)
            }
            Node::Switch { cases, default, .. } => {
                for (_, body) in cases {
                    remove_initializer_assignments(body, initializers);
                }
                remove_initializer_assignments(default, initializers);
            }
            _ => {}
        }
    }
    nodes.retain(|node| !matches!(node, Node::Simple(statements) if statements.is_empty()));
}

/// `this(...)`/`super(...)` must be the first statement of a constructor.
/// Field initialisation or argument shuffling can end up in front of it after
/// structuring, and javac rejects that outright.
fn hoist_constructor_delegation(nodes: &mut Vec<Node>) {
    let is_delegation = |statement: &Stmt| {
        matches!(
            statement,
            Stmt::Expression(Expr::Invoke {
                name,
                receiver: Some(receiver),
                ..
            }) if name == "<init>"
                && matches!(**receiver, Expr::Local(0) | Expr::Const(IConst::Int(0)))
        )
    };
    let mut found: Option<(usize, usize)> = None;
    for (node_index, node) in nodes.iter().enumerate() {
        if let Node::Simple(statements) = node {
            if let Some(statement_index) = statements.iter().position(is_delegation) {
                found = Some((node_index, statement_index));
                break;
            }
        }
    }
    let Some((node_index, statement_index)) = found else {
        return;
    };
    if node_index == 0 && statement_index == 0 {
        return;
    }
    let statement = match &mut nodes[node_index] {
        Node::Simple(statements) => statements.remove(statement_index),
        _ => return,
    };
    match &mut nodes[0] {
        Node::Simple(statements) => statements.insert(0, statement),
        _ => nodes.insert(0, Node::Simple(vec![statement])),
    }
}

/// Drop code that javac can never reach, because a preceding statement in the
/// same block always transfers control (`return`, `throw`, `break`,
/// `continue`, or an `if`/`switch` whose every arm does). The bytecode often
/// keeps such remainders, and javac rejects them as "unreachable statement".
fn prune_unreachable(nodes: &mut Vec<Node>) {
    for node in nodes.iter_mut() {
        match node {
            Node::Simple(statements) => {
                if let Some(index) = statements
                    .iter()
                    .position(|statement| matches!(statement, Stmt::Return(_) | Stmt::Throw(_)))
                {
                    statements.truncate(index + 1);
                }
            }
            Node::If {
                then_body,
                else_body,
                ..
            } => {
                prune_unreachable(then_body);
                prune_unreachable(else_body);
            }
            Node::While { body, .. } | Node::ForEach { body, .. } => prune_unreachable(body),
            Node::TryCatch {
                body,
                catches,
                finally_body,
            } => {
                prune_unreachable(body);
                for catch in catches.iter_mut() {
                    prune_unreachable(&mut catch.body);
                }
                prune_unreachable(finally_body);
            }
            Node::Switch { cases, default, .. } => {
                for (_, body) in cases.iter_mut() {
                    prune_unreachable(body);
                }
                prune_unreachable(default);
            }
            Node::Break | Node::Continue => {}
        }
    }
    if let Some(index) = nodes.iter().position(node_always_exit) {
        nodes.truncate(index + 1);
    }
}

fn nodes_always_exit(nodes: &[Node]) -> bool {
    nodes.last().is_some_and(node_always_exit)
}

fn node_always_exit(node: &Node) -> bool {
    match node {
        Node::Simple(statements) => {
            matches!(statements.last(), Some(Stmt::Return(_) | Stmt::Throw(_)))
        }
        Node::If {
            then_body,
            else_body,
            ..
        } => !else_body.is_empty() && nodes_always_exit(then_body) && nodes_always_exit(else_body),
        Node::Break | Node::Continue => true,
        _ => false,
    }
}

fn raw_type(ty: &str) -> String {
    ty.split('<')
        .next()
        .unwrap_or(ty)
        .trim_end_matches("[]")
        .trim()
        .to_string()
}

fn fold_array_initializers(nodes: &mut Vec<Node>) {
    // A `dup`-built array whose only use is the *next* node's condition (a
    // varargs call in an `if`, typically) cannot be folded statement by
    // statement: its use is a node, not a statement.
    fold_array_initializers_into_conditions(nodes);
    for node in nodes {
        match node {
            Node::Simple(statements) => fold_array_initializer_statements(statements),
            Node::If {
                then_body,
                else_body,
                ..
            } => {
                fold_array_initializers(then_body);
                fold_array_initializers(else_body);
            }
            Node::While { body, .. } | Node::ForEach { body, .. } => {
                fold_array_initializers(body);
            }
            Node::TryCatch {
                body,
                catches,
                finally_body,
            } => {
                fold_array_initializers(body);
                for catch in catches {
                    fold_array_initializers(&mut catch.body);
                }
                fold_array_initializers(finally_body);
            }
            Node::Switch { cases, default, .. } => {
                for (_, body) in cases {
                    fold_array_initializers(body);
                }
                fold_array_initializers(default);
            }
            Node::Break | Node::Continue => {}
        }
    }
}

fn array_store_parts(statement: &Stmt) -> Option<(Expr, i32, Expr)> {
    let Stmt::Assign {
        target: AssignTarget::Array { array, index, .. },
        value,
    } = statement
    else {
        return None;
    };
    let Expr::Const(IConst::Int(index)) = index.as_ref() else {
        return None;
    };
    Some(((**array).clone(), *index, value.clone()))
}

fn fold_array_initializer_statements(statements: &mut Vec<Stmt>) {
    loop {
        let mut changed = false;
        let mut start = 0;
        while start < statements.len() {
            let Some((array, first_index, first_value)) = array_store_parts(&statements[start])
            else {
                start += 1;
                continue;
            };
            let Expr::NewArray { ty, dimensions } = &array else {
                start += 1;
                continue;
            };
            let expected_len = match dimensions.first() {
                Some(Expr::Const(IConst::Int(length))) if *length >= 0 => Some(*length as usize),
                _ => None,
            };
            let ty = ty.clone();
            let mut entries = vec![(first_index, first_value)];
            let mut end = start + 1;
            while end < statements.len() {
                let Some((next_array, index, value)) = array_store_parts(&statements[end]) else {
                    break;
                };
                if next_array != array {
                    break;
                }
                entries.push((index, value));
                end += 1;
            }
            entries.sort_by_key(|(index, _)| *index);
            let contiguous = entries
                .iter()
                .enumerate()
                .all(|(expected, (index, _))| *index == expected as i32);
            if !contiguous || expected_len.is_some_and(|expected| entries.len() != expected) {
                start += 1;
                continue;
            }
            let use_position = end;
            if use_position >= statements.len()
                || count_expr_in_stmt(&statements[use_position], &array) != 1
            {
                start += 1;
                continue;
            }
            let initializer = Expr::ArrayInitializer {
                ty,
                values: entries.into_iter().map(|(_, value)| value).collect(),
            };
            if replace_expr_in_stmt(&mut statements[use_position], &array, &initializer) {
                statements.drain(start..end);
                changed = true;
            } else {
                start += 1;
            }
        }
        if !changed {
            break;
        }
    }
}

/// Fold the trailing array stores of a block into the condition of the node
/// that follows it.
fn fold_array_initializers_into_conditions(nodes: &mut Vec<Node>) {
    let mut index = 0;
    while index + 1 < nodes.len() {
        let simple = matches!(&nodes[index], Node::Simple(_));
        let carries_condition = matches!(
            &nodes[index + 1],
            Node::If { .. } | Node::While { .. }
        );
        if !simple || !carries_condition {
            index += 1;
            continue;
        }
        let Node::Simple(statements) = &nodes[index] else {
            index += 1;
            continue;
        };
        // Walk back over the trailing run of `(new T[n])[i] = v` stores.
        let mut first = statements.len();
        while first > 0 {
            let Some((array, _, _)) = array_store_parts(&statements[first - 1]) else {
                break;
            };
            if !matches!(array, Expr::NewArray { .. }) {
                break;
            }
            first -= 1;
        }
        if first == statements.len() {
            index += 1;
            continue;
        }
        let mut entries = Vec::new();
        let mut array: Option<Expr> = None;
        let mut usable = true;
        for statement in &statements[first..] {
            let Some((candidate, position, value)) = array_store_parts(statement) else {
                usable = false;
                break;
            };
            match &array {
                None => array = Some(candidate),
                Some(expected) if *expected == candidate => {}
                Some(_) => {
                    usable = false;
                    break;
                }
            }
            entries.push((position, value));
        }
        let Some(array) = array else {
            index += 1;
            continue;
        };
        entries.sort_by_key(|(position, _)| *position);
        let contiguous = entries
            .iter()
            .enumerate()
            .all(|(expected, (position, _))| *position == expected as i32);
        let mut condition = match &nodes[index + 1] {
            Node::If { condition, .. } | Node::While { condition, .. } => condition.clone(),
            _ => unreachable!(),
        };
        let Expr::NewArray { ty, .. } = &array else {
            index += 1;
            continue;
        };
        if !usable || !contiguous || count_expr(&condition, &array) != 1 {
            index += 1;
            continue;
        }
        let initializer = Expr::ArrayInitializer {
            ty: ty.clone(),
            values: entries.into_iter().map(|(_, value)| value).collect(),
        };
        if !replace_expr_once(&mut condition, &array, &initializer) {
            index += 1;
            continue;
        }
        if let Node::Simple(statements) = &mut nodes[index] {
            statements.truncate(first);
        }
        match &mut nodes[index + 1] {
            Node::If {
                condition: slot, ..
            }
            | Node::While {
                condition: slot, ..
            } => *slot = condition,
            _ => unreachable!(),
        }
        if matches!(&nodes[index], Node::Simple(statements) if statements.is_empty()) {
            nodes.remove(index);
            index = index.saturating_sub(1);
            continue;
        }
        index += 1;
    }
}

fn count_expr_in_stmt(statement: &Stmt, needle: &Expr) -> usize {
    match statement {
        Stmt::Expression(expression)
        | Stmt::Return(Some(expression))
        | Stmt::Throw(expression)
        | Stmt::MonitorEnter(expression)
        | Stmt::MonitorExit(expression) => count_expr(expression, needle),
        Stmt::Assign { target, value } => {
            count_expr(value, needle)
                + match target {
                    AssignTarget::Array { .. } | AssignTarget::Local(_) => 0,
                    AssignTarget::Field { receiver, .. } => receiver
                        .as_deref()
                        .map_or(0, |receiver| count_expr(receiver, needle)),
                }
        }
        Stmt::Increment { .. } | Stmt::Return(None) | Stmt::Nop => 0,
    }
}

fn count_expr(expression: &Expr, needle: &Expr) -> usize {
    let matched = usize::from(expression == needle);
    matched
        + match expression {
            Expr::Const(_) | Expr::Local(_) | Expr::PostIncrement(_) | Expr::Raw(_) => 0,
            Expr::Field { receiver, .. } => receiver
                .as_deref()
                .map_or(0, |receiver| count_expr(receiver, needle)),
            Expr::ArrayLoad { array, index, .. } => {
                count_expr(array, needle) + count_expr(index, needle)
            }
            Expr::ArrayLength(array) => count_expr(array, needle),
            Expr::Bin(_, left, right) | Expr::Cmp { left, right, .. } => {
                count_expr(left, needle) + count_expr(right, needle)
            }
            Expr::Truthy(inner) | Expr::Neg(inner) | Expr::BitNot(inner) => {
                count_expr(inner, needle)
            }
            Expr::Cast { expr, .. } | Expr::InstanceOf { expr, .. } => count_expr(expr, needle),
            Expr::New { args, .. } => args.iter().map(|arg| count_expr(arg, needle)).sum(),
            Expr::NewArray { dimensions, .. } => dimensions
                .iter()
                .map(|dimension| count_expr(dimension, needle))
                .sum(),
            Expr::ArrayInitializer { values, .. } => {
                values.iter().map(|value| count_expr(value, needle)).sum()
            }
            Expr::Invoke { receiver, args, .. } => {
                receiver
                    .as_deref()
                    .map_or(0, |receiver| count_expr(receiver, needle))
                    + args
                        .iter()
                        .map(|arg| count_expr(arg, needle))
                        .sum::<usize>()
            }
            Expr::Lambda { captures, .. } => captures
                .iter()
                .map(|capture| count_expr(capture, needle))
                .sum(),
            Expr::Ternary {
                condition,
                then,
                otherwise,
            } => {
                count_expr(condition, needle)
                    + count_expr(then, needle)
                    + count_expr(otherwise, needle)
            }
        }
}

fn replace_expr_in_stmt(statement: &mut Stmt, needle: &Expr, replacement: &Expr) -> bool {
    match statement {
        Stmt::Expression(expression)
        | Stmt::Return(Some(expression))
        | Stmt::Throw(expression)
        | Stmt::MonitorEnter(expression)
        | Stmt::MonitorExit(expression) => replace_expr_once(expression, needle, replacement),
        Stmt::Assign { target, value } => {
            replace_expr_once(value, needle, replacement)
                || match target {
                    AssignTarget::Array { .. } => false,
                    AssignTarget::Field { receiver, .. } => receiver
                        .as_deref_mut()
                        .is_some_and(|receiver| replace_expr_once(receiver, needle, replacement)),
                    AssignTarget::Local(_) => false,
                }
        }
        Stmt::Increment { .. } | Stmt::Return(None) | Stmt::Nop => false,
    }
}

fn replace_expr_once(expression: &mut Expr, needle: &Expr, replacement: &Expr) -> bool {
    if expression == needle {
        *expression = replacement.clone();
        return true;
    }
    match expression {
        Expr::Const(_) | Expr::Local(_) | Expr::PostIncrement(_) | Expr::Raw(_) => false,
        Expr::Field { receiver, .. } => receiver
            .as_deref_mut()
            .is_some_and(|receiver| replace_expr_once(receiver, needle, replacement)),
        Expr::ArrayLoad { array, index, .. } => {
            replace_expr_once(array, needle, replacement)
                || replace_expr_once(index, needle, replacement)
        }
        Expr::ArrayLength(array) => replace_expr_once(array, needle, replacement),
        Expr::Bin(_, left, right) | Expr::Cmp { left, right, .. } => {
            replace_expr_once(left, needle, replacement)
                || replace_expr_once(right, needle, replacement)
        }
        Expr::Truthy(inner) | Expr::Neg(inner) | Expr::BitNot(inner) => {
            replace_expr_once(inner, needle, replacement)
        }
        Expr::Cast { expr, .. } | Expr::InstanceOf { expr, .. } => {
            replace_expr_once(expr, needle, replacement)
        }
        Expr::New { args, .. } => args
            .iter_mut()
            .any(|arg| replace_expr_once(arg, needle, replacement)),
        Expr::NewArray { dimensions, .. } => dimensions
            .iter_mut()
            .any(|dimension| replace_expr_once(dimension, needle, replacement)),
        Expr::ArrayInitializer { values, .. } => values
            .iter_mut()
            .any(|value| replace_expr_once(value, needle, replacement)),
        Expr::Invoke { receiver, args, .. } => {
            receiver
                .as_deref_mut()
                .is_some_and(|receiver| replace_expr_once(receiver, needle, replacement))
                || args
                    .iter_mut()
                    .any(|arg| replace_expr_once(arg, needle, replacement))
        }
        Expr::Lambda { captures, .. } => captures
            .iter_mut()
            .any(|capture| replace_expr_once(capture, needle, replacement)),
        Expr::Ternary {
            condition,
            then,
            otherwise,
        } => {
            replace_expr_once(condition, needle, replacement)
                || replace_expr_once(then, needle, replacement)
                || replace_expr_once(otherwise, needle, replacement)
        }
    }
}

fn strip_trailing_return(nodes: &mut Vec<Node>) {
    let should_strip = matches!(nodes.last(), Some(Node::Simple(statements))
        if matches!(statements.last(), Some(Stmt::Return(None))));
    if should_strip {
        if let Some(Node::Simple(statements)) = nodes.last_mut() {
            statements.pop();
        }
        if matches!(nodes.last(), Some(Node::Simple(statements)) if statements.is_empty()) {
            nodes.pop();
        }
    }
}

fn descriptor_widths(descriptor: &str) -> Vec<u16> {
    let bytes = descriptor.as_bytes();
    let mut pos = 1usize;
    let mut widths = Vec::new();
    while pos < bytes.len() && bytes[pos] != b')' {
        let start = pos;
        let array_start = pos;
        while bytes[pos] == b'[' {
            pos += 1;
        }
        let is_array = pos != array_start;
        let base = bytes.get(pos).copied().unwrap_or(b'L');
        if base == b'L' {
            while pos < bytes.len() && bytes[pos] != b';' {
                pos += 1;
            }
            pos += 1;
        } else {
            pos += 1;
        }
        widths.push(if !is_array && (base == b'J' || base == b'D') {
            2
        } else {
            1
        });
        if pos == start {
            break;
        }
    }
    widths
}

fn descriptor_parts(descriptor: &str, imports: &mut Imports) -> (Vec<String>, String) {
    let Ok(parsed) = jvm_descriptor::parse_method_descriptor(descriptor) else {
        return (Vec::new(), primitive(b'V'));
    };
    let parameters = parsed
        .parameters
        .iter()
        .map(|parameter| match parameter {
            jvm_descriptor::FieldType::Base(base) => primitive(base.as_byte()),
            jvm_descriptor::FieldType::Object(name) => imports.simple(name.as_str()),
            jvm_descriptor::FieldType::Array(inner) => {
                let element = match inner.as_ref() {
                    jvm_descriptor::FieldType::Base(base) => primitive(base.as_byte()),
                    jvm_descriptor::FieldType::Object(name) => imports.simple(name.as_str()),
                    jvm_descriptor::FieldType::Array(_) => "Object".to_string(),
                };
                format!("{element}[]")
            }
        })
        .collect();
    let result = match parsed.return_type {
        jvm_descriptor::ReturnType::Void => "void".to_string(),
        jvm_descriptor::ReturnType::Value(value) => match value {
            jvm_descriptor::FieldType::Base(base) => primitive(base.as_byte()),
            jvm_descriptor::FieldType::Object(name) => imports.simple(name.as_str()),
            jvm_descriptor::FieldType::Array(_) => {
                render_descriptor(&value.as_descriptor(), imports)
            }
        },
    };
    (parameters, result)
}

/// Source text for a `ConstantValue` attribute, honouring the field's
/// descriptor so a `char` constant prints as a character literal.
/// True when a descriptor names a compiler-generated marker class such as
/// `.../ThreadUtils$1` — the dummy parameter javac used for synthetic access
/// constructors before nestmates existed.
/// Element descriptor for an array store: `bastore` encodes `boolean[]` and
/// `byte[]` identically, so fall back to the array's own descriptor.
fn element_descriptor(store_descriptor: &str) -> String {
    match store_descriptor {
        "[Z" | "Z" => "Z".to_string(),
        other => other.trim_start_matches('[').to_string(),
    }
}

fn descriptor_is_synthetic_marker(descriptor: &str) -> bool {
    let Some(object) = descriptor
        .strip_prefix('L')
        .and_then(|value| value.strip_suffix(';'))
    else {
        return false;
    };
    let tail = object.rsplit('$').next().unwrap_or(object);
    !tail.is_empty() && tail.bytes().all(|byte| byte.is_ascii_digit())
}

/// A constructor whose last parameter is a synthetic marker class.
fn is_synthetic_access_constructor(method: &MethodInfo) -> bool {
    method.name == "<init>"
        && method_parameter_descriptors(&method.descriptor)
            .last()
            .is_some_and(|descriptor| descriptor_is_synthetic_marker(descriptor))
}

fn constant_field_text(
    descriptor: &str,
    constant: Option<&jvm_codec::constant_pool::Constant>,
) -> Option<String> {
    use jvm_codec::constant_pool::Constant;
    let constant = constant?;
    Some(match (descriptor, constant) {
        ("C", Constant::Int(value)) => format!("'{}'", escape_char(*value as u32)),
        ("Z", Constant::Int(value)) => (*value != 0).to_string(),
        ("J", Constant::Long(value)) => format!("{value}L"),
        ("F", Constant::Float(value)) => format_float(*value as f64, true),
        ("D", Constant::Double(value)) => format_float(*value, false),
        (_, Constant::String(value)) => format!("\"{}\"", escape(value)),
        (_, Constant::Int(value)) => value.to_string(),
        (_, Constant::Long(value)) => format!("{value}L"),
        (_, Constant::Float(value)) => format_float(*value as f64, true),
        (_, Constant::Double(value)) => format_float(*value, false),
    })
}

fn escape_char(value: u32) -> String {
    match value {
        0x0a => "\\n".to_string(),
        0x0d => "\\r".to_string(),
        0x09 => "\\t".to_string(),
        0x0c => "\\f".to_string(),
        0x08 => "\\b".to_string(),
        0x27 => "\\'".to_string(),
        0x5c => "\\\\".to_string(),
        value if (0x20..0x7f).contains(&value) => char::from_u32(value).unwrap().to_string(),
        value => format!("\\u{:04x}", value & 0xffff),
    }
}

fn format_float(value: f64, single: bool) -> String {
    let suffix = if single { "f" } else { "" };
    if value.is_nan() {
        format!("0.0{suffix} /* NaN */")
    } else if value.is_infinite() {
        if value.is_sign_negative() {
            format!("-1.0{suffix} / 0.0{suffix} /* -Infinity */")
        } else {
            format!("1.0{suffix} / 0.0{suffix} /* Infinity */")
        }
    } else {
        format!("{value:E}")
    }
}

fn method_modifiers(access: u16) -> String {
    let mut modifiers = Vec::new();
    if access & 0x0001 != 0 {
        modifiers.push("public");
    }
    if access & 0x0002 != 0 {
        modifiers.push("private");
    }
    if access & 0x0004 != 0 {
        modifiers.push("protected");
    }
    if access & 0x0008 != 0 {
        modifiers.push("static");
    }
    if access & 0x0010 != 0 {
        modifiers.push("final");
    }
    if access & 0x0020 != 0 {
        modifiers.push("synchronized");
    }
    if access & 0x0400 != 0 {
        modifiers.push("abstract");
    }
    if access & 0x0100 != 0 {
        modifiers.push("native");
    }
    if modifiers.is_empty() {
        String::new()
    } else {
        format!("{} ", modifiers.join(" "))
    }
}

fn field_modifiers(access: u16) -> String {
    let mut modifiers = Vec::new();
    if access & 0x0001 != 0 {
        modifiers.push("public");
    }
    if access & 0x0002 != 0 {
        modifiers.push("private");
    }
    if access & 0x0004 != 0 {
        modifiers.push("protected");
    }
    if access & 0x0008 != 0 {
        modifiers.push("static");
    }
    if access & 0x0010 != 0 {
        modifiers.push("final");
    }
    if access & 0x0040 != 0 {
        modifiers.push("volatile");
    }
    if access & 0x0080 != 0 {
        modifiers.push("transient");
    }
    if modifiers.is_empty() {
        String::new()
    } else {
        format!("{} ", modifiers.join(" "))
    }
}
