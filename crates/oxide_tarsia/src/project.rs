//! Multi-file Tarsia project: `FileId <-> path` management, `use` resolution,
//! cross semantic checking and compilation of the whole `.ox` project.

use std::collections::HashMap;
use std::path::Path;

use crate::ast::{Item, Module, UseDecl};
use crate::bytecode::BytecodeModule;
use crate::checker::{check_module_with_imports, CheckResult, ImportedSymbols};
use crate::diagnostic::{Diagnostic, Severity};
use crate::lexer::{lex, Keyword, TokenKind};
use crate::parser::parse;
use crate::span::FileId;
use crate::types::WorldSchema;

#[derive(Debug, Clone)]
pub struct SourceFile {
    pub id: FileId,
    /// Path relative to `Content/` with `/`, e.g. `"scripts/ai/vision.ox"`.
    pub path: String,
    /// Logical module name, e.g. `"ai.vision"` or `"scripts.ai.vision"`.
    pub module_name: String,
    pub source: String,
}

#[derive(Debug, Default)]
pub struct TarsiaProject {
    files: Vec<SourceFile>,
    by_path: HashMap<String, FileId>,
    by_module: HashMap<String, FileId>,
}

impl TarsiaProject {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_or_update(&mut self, rel_path: &str, source: impl Into<String>) -> FileId {
        let norm = rel_path.replace('\\', "/");
        let src = source.into();
        if let Some(&id) = self.by_path.get(&norm) {
            if let Some(f) = self.files.get_mut(id.0 as usize) {
                f.source = src;
            }
            return id;
        }
        let id = FileId(self.files.len() as u32);
        let mod_name = path_to_module(&norm);
        self.by_path.insert(norm.clone(), id);
        self.by_module.insert(mod_name.clone(), id);
        if let Some(short) = mod_name.strip_prefix("scripts.") {
            self.by_module.insert(short.to_string(), id);
        }
        self.files.push(SourceFile {
            id,
            path: norm,
            module_name: mod_name,
            source: src,
        });
        id
    }

    /// Recursively scans a `Content/` folder loading all the `.ox` files.
    pub fn load_dir(&mut self, content_dir: &Path) -> std::io::Result<usize> {
        let mut count = 0usize;
        if !content_dir.exists() {
            return Ok(0);
        }
        let mut stack = vec![content_dir.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir)? {
                let entry = entry?;
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().and_then(|e| e.to_str()) == Some("ox") {
                    if let Ok(rel) = path.strip_prefix(content_dir) {
                        if let Ok(text) = std::fs::read_to_string(&path) {
                            self.add_or_update(&rel.to_string_lossy(), text);
                            count += 1;
                        }
                    }
                }
            }
        }
        Ok(count)
    }

    /// The names and paths that the scripts spawn, or `None` if no script has to do
    /// with actors.
    pub fn spawned(&self) -> Option<Vec<String>> {
        let found: Vec<Vec<String>> = self.files.iter().filter_map(|file| spawned_in(&file.source)).collect();
        (!found.is_empty()).then(|| found.concat())
    }

    pub fn files(&self) -> &[SourceFile] {
        &self.files
    }

    pub fn file(&self, id: FileId) -> Option<&SourceFile> {
        self.files.get(id.0 as usize)
    }

    pub fn file_id(&self, rel_path: &str) -> Option<FileId> {
        let norm = rel_path.replace('\\', "/");
        self.by_path.get(&norm).copied()
    }

    /// Collects the `pub` exports of all files and resolves the `use`s of a target module.
    pub fn resolve_imports_for(&self, target_file: FileId, uses: &[UseDecl], schema: &WorldSchema) -> (ImportedSymbols, Vec<Diagnostic>) {
        let mut parsed_modules: HashMap<FileId, (Module, CheckResult)> = HashMap::new();
        for f in &self.files {
            if f.id == target_file {
                continue;
            }
            let lx = lex(f.id, &f.source);
            let pr = parse(f.id, &lx);
            let chk = crate::checker::check_module(&pr.module, schema);
            parsed_modules.insert(f.id, (pr.module, chk));
        }

        let mut imports = ImportedSymbols::default();
        let mut diags = Vec::new();
        for f in &self.files {
            let first = |module: &Module| module.items.iter().find_map(|item| if let Item::Component(c) = item { Some(c.name.name.clone()) } else { None });
            let first = match parsed_modules.get(&f.id) {
                Some((module, _)) => first(module),
                None => first(&parse(f.id, &lex(f.id, &f.source)).module),
            };
            imports.first_components.extend(first.map(|first| (f.path.clone(), first)));
        }
        for (_, check) in parsed_modules.values() {
            imports.scripts.extend(check.components.iter().map(|(name, info)| (name.clone(), info.clone())));
        }

        for u in uses {
            let full_segs: Vec<&str> = u.path.iter().map(|i| i.name.as_str()).collect();
            if u.names.is_empty() && full_segs.len() >= 2 {
                // Forma `use ai.vision.can_see_entity` -> modulo `ai.vision`, simbolo `can_see_entity`
                let mod_path = full_segs[..full_segs.len() - 1].join(".");
                let sym = full_segs[full_segs.len() - 1];
                if let Some(&src_id) = self.by_module.get(&mod_path) {
                    if let Some((m, chk)) = parsed_modules.get(&src_id) {
                        import_one(m, chk, sym, u.span, &mut imports, &mut diags);
                    }
                } else {
                    diags.push(Diagnostic::error(
                        "T0260",
                        format!("Module `{mod_path}` not found"),
                        u.span,
                    ));
                }
            } else {
                // Form `use ai.vision.{A, B}` or `use ai.vision`
                let mod_path = full_segs.join(".");
                if let Some(&src_id) = self.by_module.get(&mod_path) {
                    if let Some((m, chk)) = parsed_modules.get(&src_id) {
                        if u.names.is_empty() {
                            for f in chk.functions.keys() {
                                import_one(m, chk, f, u.span, &mut imports, &mut diags);
                            }
                            for c in chk.components.keys() {
                                import_one(m, chk, c, u.span, &mut imports, &mut diags);
                            }
                            for e in chk.events.keys() {
                                import_one(m, chk, e, u.span, &mut imports, &mut diags);
                            }
                        } else {
                            for name in &u.names {
                                import_one(m, chk, &name.name, name.span, &mut imports, &mut diags);
                            }
                        }
                    }
                } else {
                    diags.push(Diagnostic::error(
                        "T0260",
                        format!("Module `{mod_path}` not found"),
                        u.span,
                    ));
                }
            }
        }

        (imports, diags)
    }

    /// Analyzes and compiles all the project files into a single `BytecodeModule`.
    pub fn check_and_compile(&self, schema: &WorldSchema) -> ProjectBuild {
        let mut all_diagnostics = Vec::new();
        let mut units = Vec::new();
        let mut patches = Vec::new();
        let mut modules = Vec::new();

        for f in &self.files {
            let lx = lex(f.id, &f.source);
            let pr = parse(f.id, &lx);
            all_diagnostics.extend(pr.diagnostics);
            let (imports, use_diags) = self.resolve_imports_for(f.id, &pr.module.uses, schema);
            all_diagnostics.extend(use_diags);
            let chk = check_module_with_imports(&pr.module, schema, &imports);
            all_diagnostics.extend(chk.diagnostics);
            modules.push(pr.module);
        }

        let has_errors = all_diagnostics.iter().any(|d| d.severity == Severity::Error);
        if !has_errors {
            let mut scripts = std::collections::HashMap::new();
            for (file, module) in self.files.iter().zip(&modules) {
                for item in &module.items {
                    let name = match item {
                        Item::Component(c) => &c.name.name,
                        Item::System(s) => &s.name.name,
                        Item::Patch(p) => &p.name.name,
                        _ => continue,
                    };
                    scripts.insert(name.clone(), file.path.clone());
                }
            }
            let script_of = |name: &str| scripts.get(name).cloned().unwrap_or_default();
            let bc = BytecodeModule::compile_project(&modules, schema);
            units = bc.units;
            patches = bc.patches;
            for unit in &mut units {
                unit.script = script_of(&unit.name);
            }
            for patch in &mut patches {
                patch.script = script_of(&patch.name);
            }
        }

        ProjectBuild {
            diagnostics: all_diagnostics,
            bytecode: BytecodeModule {
                version: crate::bytecode::OXBC_VERSION,
                units,
                patches,
            },
        }
    }
}

pub struct ProjectBuild {
    pub diagnostics: Vec<Diagnostic>,
    pub bytecode: BytecodeModule,
}

/// The names and paths after the `spawn`s of a script, or `None` if it does
/// not spawn anything and no field of it holds an actor.
pub fn spawned_in(source: &str) -> Option<Vec<String>> {
    let tokens = lex(FileId(0), source).tokens;
    let mut found = None;
    for (index, token) in tokens.iter().enumerate() {
        match &token.kind {
            TokenKind::Keyword(Keyword::Spawn) => {
                let names: &mut Vec<String> = found.get_or_insert_default();
                if let Some(TokenKind::Ident(name) | TokenKind::String(name)) = tokens.get(index + 1).map(|next| &next.kind) {
                    names.push(name.clone());
                }
            }
            TokenKind::Ident(ty) if ty == "actor" => {
                found.get_or_insert_default();
            }
            _ => {}
        }
    }
    found
}

fn path_to_module(rel_path: &str) -> String {
    let trimmed = rel_path.trim_end_matches(".ox");
    trimmed.replace('/', ".")
}

fn import_one(
    module: &Module,
    chk: &CheckResult,
    sym: &str,
    use_span: crate::span::Span,
    out: &mut ImportedSymbols,
    diags: &mut Vec<Diagnostic>,
) {
    for item in &module.items {
        match item {
            Item::Fn(f) if f.name.name == sym && f.is_pub => {
                if let Some(fs) = chk.functions.get(sym) {
                    out.functions.insert(sym.to_string(), (fs.clone(), f.name.span));
                    return;
                }
            }
            Item::Task(t) if t.name.name == sym && t.is_pub => {
                if let Some(fs) = chk.functions.get(sym) {
                    out.functions.insert(sym.to_string(), (fs.clone(), t.name.span));
                    return;
                }
            }
            Item::Component(c) if c.name.name == sym => {
                if let Some(ci) = chk.components.get(sym) {
                    out.components.insert(sym.to_string(), ci.clone());
                    return;
                }
            }
            Item::Event(e) if e.name.name == sym && e.is_pub => {
                if let Some(ep) = chk.events.get(sym) {
                    out.events.insert(sym.to_string(), (ep.clone(), e.name.span));
                    return;
                }
            }
            Item::Request(r) if r.name.name == sym && r.is_pub => {
                if let Some((rp, rr)) = chk.requests.get(sym) {
                    out.requests.insert(sym.to_string(), (rp.clone(), rr.clone(), r.name.span));
                    return;
                }
            }
            Item::Interface(iface) if iface.name.name == sym && iface.is_pub => {
                for sub in &iface.items {
                    match sub {
                        crate::ast::InterfaceItem::Event(e) => {
                            if let Some(ep) = chk.events.get(&e.name.name) {
                                out.events.insert(e.name.name.clone(), (ep.clone(), e.name.span));
                            }
                        }
                        crate::ast::InterfaceItem::Request(r) => {
                            if let Some((rp, rr)) = chk.requests.get(&r.name.name) {
                                out.requests.insert(r.name.name.clone(), (rp.clone(), rr.clone(), r.name.span));
                            }
                        }
                    }
                }
                return;
            }
            _ => {}
        }
    }

    diags.push(Diagnostic::error(
        "T0261",
        format!("Public symbol `{sym}` not found in the imported module"),
        use_span,
    ));
}
