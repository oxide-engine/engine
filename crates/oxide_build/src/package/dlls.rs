//! DLL check: the executable must start on a clean Windows.
//!
//! It reads the import table (and the delay-load one) of the PE, like
//! `dumpbin /dependents`, and classifies each DLL:
//!
//! - **system**: present in `System32` or an API set (`api-ms-win-*`,
//!   `ext-ms-*`), so guaranteed by Windows 10/11;
//! - **redistributable**: Visual C++ runtime (`vcruntime140.dll`,
//!   `msvcp140.dll`…). It is often in `System32` on the development machine,
//!   but on a clean machine it can be missing: with `+crt-static` it must not appear;
//! - **other**: must be shipped next to the executable.
//!
//! DLLs loaded at runtime with `LoadLibrary` do not appear in the imports:
//! the ones known for wgpu are described in [`RUNTIME_LOADED`].

use std::path::{Path, PathBuf};

use anyhow::Context;
use object::LittleEndian as LE;
use object::read::pe::PeFile64;
use serde::Serialize;

/// Visual C++ runtime: never assume it is there.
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

/// DLLs that wgpu/Bevy load at runtime, with the outcome on a clean machine.
pub const RUNTIME_LOADED: &[(&str, &str)] = &[
    ("d3d12.dll, dxgi.dll", "DX12: part of Windows 10/11."),
    (
        "d3dcompiler_47.dll",
        "FXC, the DX12 shader compiler Bevy uses by default: part of Windows 10/11.",
    ),
    (
        "dxcompiler.dll, dxil.dll",
        "DXC: Bevy uses it only if dxcompiler.dll is in the working folder; no need to ship it \
         (alternative: Bevy's `statically-linked-dxc` feature).",
    ),
    (
        "vulkan-1.dll",
        "Vulkan loader: installed by the GPU driver. If it is missing, wgpu uses DX12.",
    ),
    ("opengl32.dll", "GL: part of Windows; only as a last resort."),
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
    /// The DLLs a clean machine might not have.
    pub fn problems(&self) -> impl Iterator<Item = &Dll> {
        self.dlls.iter().filter(|d| d.kind != DllKind::System)
    }
}

pub fn check(exe: &Path) -> anyhow::Result<DllReport> {
    let data = std::fs::read(exe).with_context(|| format!("cannot read {}", exe.display()))?;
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

/// Names of the imported DLLs, sorted, with the delay-load flag.
pub fn imported_dlls(data: &[u8]) -> anyhow::Result<Vec<(String, bool)>> {
    let pe = PeFile64::parse(data).context("not a 64-bit PE")?;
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
    fn classification() {
        let sys = system_dir();
        assert_eq!(classify("KERNEL32.dll", sys.as_deref()), DllKind::System);
        assert_eq!(classify("api-ms-win-crt-runtime-l1-1-0.dll", None), DllKind::System);
        assert_eq!(classify("VCRUNTIME140.dll", sys.as_deref()), DllKind::Redistributable);
        assert_eq!(classify("libfoo.dll", sys.as_deref()), DllKind::Other);
    }

    #[test]
    fn reads_the_imports_of_the_test_itself() {
        // The test executable is a 64-bit PE: it imports at least kernel32.
        let exe = std::env::current_exe().unwrap();
        let dlls = imported_dlls(&std::fs::read(exe).unwrap()).unwrap();
        assert!(dlls.iter().any(|(n, _)| n.eq_ignore_ascii_case("kernel32.dll")), "{dlls:?}");
    }
}
