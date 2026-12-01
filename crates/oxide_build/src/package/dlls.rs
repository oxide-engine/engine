//! Verifica delle DLL: l'eseguibile deve partire su un Windows pulito.
//!
//! Legge la tabella di import (e quella dei delay-load) del PE, come
//! `dumpbin /dependents`, e classifica ogni DLL:
//!
//! - **sistema**: presente in `System32` o API set (`api-ms-win-*`,
//!   `ext-ms-*`), quindi garantita da Windows 10/11;
//! - **redistributable**: runtime di Visual C++ (`vcruntime140.dll`,
//!   `msvcp140.dll`…). Spesso è in `System32` sulla macchina di sviluppo, ma
//!   su una macchina pulita può mancare: con `+crt-static` non deve comparire;
//! - **altro**: va distribuita accanto all'eseguibile.
//!
//! Le DLL caricate a runtime con `LoadLibrary` non compaiono negli import:
//! quelle note per wgpu sono descritte in [`RUNTIME_LOADED`].

use std::path::{Path, PathBuf};

use anyhow::Context;
use object::LittleEndian as LE;
use object::read::pe::PeFile64;
use serde::Serialize;

/// Runtime di Visual C++: mai dare per scontato che ci siano.
const REDISTRIBUTABLE: &[&str] = &[
    "vcruntime140.dll",
    "vcruntime140_1.dll",
    "msvcp140.dll",
    "msvcp140_1.dll",
    "msvcp140_2.dll",
    "concrt140.dll",
    "vccorlib140.dll",
    "vcomp140.dll",
    "ucrtbased.dll",
    "vcruntime140d.dll",
];

/// DLL che wgpu/Bevy caricano a runtime, con l'esito su una macchina pulita.
pub const RUNTIME_LOADED: &[(&str, &str)] = &[
    ("d3d12.dll, dxgi.dll", "DX12: parte di Windows 10/11."),
    (
        "d3dcompiler_47.dll",
        "FXC, il compilatore shader DX12 che Bevy usa di default: parte di Windows 10/11.",
    ),
    (
        "dxcompiler.dll, dxil.dll",
        "DXC: Bevy lo usa solo se dxcompiler.dll è nella cartella di lavoro; non serve distribuirlo \
         (alternativa: feature `statically-linked-dxc` di Bevy).",
    ),
    (
        "vulkan-1.dll",
        "Loader Vulkan: lo installa il driver della GPU. Se manca wgpu usa DX12.",
    ),
    ("opengl32.dll", "GL: parte di Windows; solo come ripiego estremo."),
];

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DllKind {
    System,
    Redistributable,
    Other,
}

#[derive(Clone, Debug, Serialize)]
pub struct Dll {
    pub name: String,
    pub kind: DllKind,
    pub delay_load: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct DllReport {
    pub dlls: Vec<Dll>,
}

impl DllReport {
    /// Le DLL che una macchina pulita potrebbe non avere.
    pub fn problems(&self) -> impl Iterator<Item = &Dll> {
        self.dlls.iter().filter(|d| d.kind != DllKind::System)
    }
}

pub fn check(exe: &Path) -> anyhow::Result<DllReport> {
    let data = std::fs::read(exe).with_context(|| format!("lettura di {}", exe.display()))?;
    let names = imported_dlls(&data)?;
    let system_dir = system_dir();
    let dlls = names
        .into_iter()
        .map(|(name, delay_load)| {
            let kind = classify(&name, system_dir.as_deref());
            Dll { name, kind, delay_load }
        })
        .collect();
    Ok(DllReport { dlls })
}

/// Nomi delle DLL importate, ordinati, con il flag di delay-load.
pub fn imported_dlls(data: &[u8]) -> anyhow::Result<Vec<(String, bool)>> {
    let pe = PeFile64::parse(data).context("non è un PE a 64 bit")?;
    let mut out = Vec::new();
    if let Some(table) = pe.import_table()? {
        let mut descriptors = table.descriptors()?;
        while let Some(desc) = descriptors.next()? {
            let name = table.name(desc.name.get(LE))?;
            out.push((String::from_utf8_lossy(name).into_owned(), false));
        }
    }
    if let Some(table) = pe.delay_load_import_table()? {
        let mut descriptors = table.descriptors()?;
        while let Some(desc) = descriptors.next()? {
            let name = table.name(desc.dll_name_rva.get(LE))?;
            out.push((String::from_utf8_lossy(name).into_owned(), true));
        }
    }
    out.sort_by_key(|(n, _)| n.to_ascii_lowercase());
    out.dedup_by(|a, b| a.0.eq_ignore_ascii_case(&b.0));
    Ok(out)
}

fn classify(name: &str, system_dir: Option<&Path>) -> DllKind {
    let lower = name.to_ascii_lowercase();
    if REDISTRIBUTABLE.contains(&lower.as_str()) {
        return DllKind::Redistributable;
    }
    if lower.starts_with("api-ms-win-") || lower.starts_with("ext-ms-") {
        return DllKind::System;
    }
    match system_dir {
        Some(dir) if dir.join(name).is_file() => DllKind::System,
        _ => DllKind::Other,
    }
}

fn system_dir() -> Option<PathBuf> {
    let root = std::env::var_os("SystemRoot").or_else(|| std::env::var_os("windir"))?;
    Some(PathBuf::from(root).join("System32"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classificazione() {
        let sys = system_dir();
        assert_eq!(classify("KERNEL32.dll", sys.as_deref()), DllKind::System);
        assert_eq!(classify("api-ms-win-crt-runtime-l1-1-0.dll", None), DllKind::System);
        assert_eq!(classify("VCRUNTIME140.dll", sys.as_deref()), DllKind::Redistributable);
        assert_eq!(classify("libfoo.dll", sys.as_deref()), DllKind::Other);
    }

    #[test]
    fn legge_gli_import_del_test_stesso() {
        // L'eseguibile dei test è un PE a 64 bit: importa almeno kernel32.
        let exe = std::env::current_exe().unwrap();
        let dlls = imported_dlls(&std::fs::read(exe).unwrap()).unwrap();
        assert!(dlls.iter().any(|(n, _)| n.eq_ignore_ascii_case("kernel32.dll")), "{dlls:?}");
    }
}
