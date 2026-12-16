//! The OxideEngine Link add-on for Blender (`oxide_link`): finding the
//! Blender installations of this machine and installing the add-on into them.
//!
//! The add-on itself lives in the optional submodule `tools/blender` (package
//! `tools/blender/oxide_link`). Blender 4.2 and later install it as an
//! extension (`blender_manifest.toml`), older versions as a legacy add-on
//! (`bl_info`). Blender's own environment variables (`BLENDER_USER_RESOURCES`,
//! `BLENDER_USER_CONFIG`, `BLENDER_USER_SCRIPTS`, `BLENDER_USER_EXTENSIONS`…)
//! pass through to Blender untouched, so tests can install into a scratch
//! folder instead of the user's preferences.

use anyhow::{Context as _, bail, ensure};
use serde::Serialize;
use std::fmt;
use std::io::Write as _;
use std::os::windows::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The Python package (and extension id) of the add-on.
pub const ADDON_MODULE: &str = "oxide_link";
/// What the user sees: "OxideEngine Link".
pub const ADDON_NAME: &str = "OxideEngine Link";
/// An extra `blender.exe` to consider, before the ones found on the machine.
pub const ENV_BLENDER_EXE: &str = "OXIDE_BLENDER_EXE";
/// The first Blender that installs the add-on as an extension.
pub const EXTENSIONS_SINCE: Version = Version { major: 4, minor: 2, patch: None };

/// `CREATE_NO_WINDOW`: no console flashes when the editor runs Blender.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// A Blender version, `major.minor[.patch]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: Option<u32>,
}

impl Version {
    /// The first version in `text`: "Blender 5.1", "Blender 4.2.3 LTS",
    /// "blender-3.6.5-windows-x64", "4.1".
    pub fn find(text: &str) -> Option<Self> {
        let bytes = text.as_bytes();
        let mut start = 0;
        while start < bytes.len() {
            if bytes[start].is_ascii_digit() && (start == 0 || !bytes[start - 1].is_ascii_alphanumeric()) {
                let end = text[start..].find(|c: char| !(c.is_ascii_digit() || c == '.')).map_or(text.len(), |n| start + n);
                let mut parts = text[start..end].split('.').filter(|part| !part.is_empty()).map(str::parse::<u32>);
                if let (Some(Ok(major)), Some(Ok(minor))) = (parts.next(), parts.next()) {
                    let patch = parts.next().and_then(Result::ok);
                    return Some(Self { major, minor, patch });
                }
                start = end;
            } else {
                start += 1;
            }
        }
        None
    }

    /// `major.minor`, without the patch: what Blender calls its version
    /// in folder names and in the UI.
    pub fn short(&self) -> String {
        format!("{}.{}", self.major, self.minor)
    }

    fn major_minor(&self) -> (u32, u32) {
        (self.major, self.minor)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.patch {
            Some(patch) => write!(f, "{}.{}.{patch}", self.major, self.minor),
            None => write!(f, "{}.{}", self.major, self.minor),
        }
    }
}

impl Serialize for Version {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

/// A Blender found on this machine. As JSON: `{ "exe", "version", "label",
/// "method": "extension" | "addon" }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installation {
    /// `blender.exe`.
    pub exe: PathBuf,
    /// `None` when neither the folder name nor `blender --version` tell it.
    pub version: Option<Version>,
}

impl Serialize for Installation {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct as _;
        let mut state = serializer.serialize_struct("Installation", 4)?;
        state.serialize_field("exe", &self.exe)?;
        state.serialize_field("version", &self.version)?;
        state.serialize_field("label", &self.label())?;
        state.serialize_field("method", self.method())?;
        state.end()
    }
}

impl Installation {
    /// "extension" (4.2 and later) or "addon" (a legacy add-on).
    pub fn method(&self) -> &'static str {
        if self.uses_extensions() { "extension" } else { "addon" }
    }

    /// "Blender 5.1", or "Blender" when the version is unknown.
    pub fn label(&self) -> String {
        match self.version {
            Some(version) => format!("Blender {}", version.short()),
            None => "Blender".to_owned(),
        }
    }

    /// Whether the add-on goes in as an extension (4.2 and later; an unknown
    /// version is taken as a recent one).
    pub fn uses_extensions(&self) -> bool {
        self.version.is_none_or(|version| version.major_minor() >= EXTENSIONS_SINCE.major_minor())
    }

    /// An installation for `exe`, with its version from the folder name or
    /// from `blender --version`.
    pub fn from_exe(exe: &Path) -> anyhow::Result<Self> {
        ensure!(exe.is_file(), "{} does not exist", exe.display());
        let from_folder = exe.parent().and_then(Path::file_name).and_then(|name| Version::find(&name.to_string_lossy()));
        let version = from_folder.or_else(|| version_of(exe));
        Ok(Self { exe: exe.to_path_buf(), version })
    }
}

/// The Blender installations of this machine, newest first: `OXIDE_BLENDER_EXE`,
/// `Program Files\Blender Foundation\Blender *`, the program that opens
/// `.blend` files, `blender.exe` on `PATH`.
pub fn find_installations() -> Vec<Installation> {
    let mut candidates: Vec<PathBuf> = std::env::var_os(ENV_BLENDER_EXE).map(PathBuf::from).into_iter().collect();
    for program_files in ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"].iter().filter_map(std::env::var_os) {
        candidates.extend(program_files_installs(&PathBuf::from(program_files).join("Blender Foundation")));
    }
    if let Some(command) = registry::class_default(r"blendfile\shell\open\command") {
        candidates.extend(exe_from_open_command(&command.to_string_lossy()));
    }
    if let Some(path) = std::env::var_os("PATH") {
        candidates.extend(std::env::split_paths(&path).map(|dir| dir.join("blender.exe")));
    }
    let mut seen = Vec::new();
    let mut found = Vec::new();
    for exe in candidates {
        if !exe.is_file() {
            continue;
        }
        let key = identity(&exe);
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        if let Ok(installation) = Installation::from_exe(&exe) {
            found.push(installation);
        }
    }
    // Newest first; the stable sort keeps the order of discovery otherwise.
    found.sort_by(|a, b| b.version.cmp(&a.version));
    found
}

/// The `Blender *\blender.exe` folders under `Blender Foundation`.
fn program_files_installs(foundation: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(foundation) else { return Vec::new() };
    let mut dirs: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).filter(|dir| dir.is_dir()).collect();
    dirs.sort();
    dirs.into_iter().map(|dir| dir.join("blender.exe")).collect()
}

/// The `blender.exe` of a shell command such as
/// `"C:\…\Blender 5.1\blender-launcher.exe" "%1"`: the launcher is replaced by
/// `blender.exe` next to it, which runs in the background without a window.
fn exe_from_open_command(command: &str) -> Option<PathBuf> {
    let command = command.trim();
    let program = match command.strip_prefix('"') {
        Some(rest) => &rest[..rest.find('"')?],
        None => command.split_whitespace().next()?,
    };
    let program = PathBuf::from(program);
    let name = program.file_name()?.to_string_lossy().to_ascii_lowercase();
    if name == "blender.exe" {
        Some(program)
    } else if name == "blender-launcher.exe" {
        Some(program.with_file_name("blender.exe"))
    } else {
        None
    }
}

/// The same file under different spellings compares equal.
fn identity(exe: &Path) -> String {
    let path = std::fs::canonicalize(exe).unwrap_or_else(|_| exe.to_path_buf());
    path.to_string_lossy().to_lowercase()
}

/// The version printed by `blender --version` ("Blender 5.1.0 …").
fn version_of(exe: &Path) -> Option<Version> {
    let output = Command::new(exe).arg("--version").creation_flags(CREATE_NO_WINDOW).output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    text.lines().find_map(|line| line.trim().strip_prefix("Blender").and_then(Version::find))
}

/// The add-on folder of this engine copy (`tools/blender/oxide_link`).
pub fn addon_dir(engine_root: &Path) -> anyhow::Result<PathBuf> {
    let dir = engine_root.join("tools").join("blender").join(ADDON_MODULE);
    if !dir.join("__init__.py").is_file() {
        bail!("the Blender add-on is not in this engine copy: run `git submodule update --init tools/blender`");
    }
    Ok(dir)
}

/// Whether this engine copy has the add-on.
pub fn addon_available(engine_root: &Path) -> bool {
    addon_dir(engine_root).is_ok()
}

/// The version of the add-on in this engine copy (`version` of its
/// `blender_manifest.toml`; the add-on is versioned on its own, from 1.0.0).
pub fn addon_version(engine_root: &Path) -> Option<String> {
    let manifest = std::fs::read_to_string(addon_dir(engine_root).ok()?.join("blender_manifest.toml")).ok()?;
    let manifest: toml::Table = manifest.parse().ok()?;
    manifest.get("version")?.as_str().map(str::to_owned)
}

/// Zips the add-on into `out`, under a top folder `oxide_link/`: the file
/// Blender's "Install from Disk" takes, as an extension or as a legacy add-on.
pub fn addon_zip(engine_root: &Path, out: &Path) -> anyhow::Result<PathBuf> {
    zip_folder(&addon_dir(engine_root)?, out)?;
    Ok(out.to_path_buf())
}

/// Zips `dir` into `out` under `oxide_link/`, without `__pycache__` and `.pyc`.
fn zip_folder(dir: &Path, out: &Path) -> anyhow::Result<()> {
    use zip::CompressionMethod;
    use zip::write::{SimpleFileOptions, ZipWriter};

    fn add<W: std::io::Write + std::io::Seek>(zip: &mut ZipWriter<W>, dir: &Path, prefix: &str, options: SimpleFileOptions) -> anyhow::Result<()> {
        zip.add_directory(format!("{prefix}/"), options)?;
        let mut entries: Vec<_> = std::fs::read_dir(dir)?.collect::<Result<_, _>>()?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let file_name = entry.file_name().to_string_lossy().into_owned();
            let name = format!("{prefix}/{file_name}");
            if entry.file_type()?.is_dir() {
                if file_name != "__pycache__" && !file_name.starts_with('.') {
                    add(zip, &entry.path(), &name, options)?;
                }
            } else if !file_name.ends_with(".pyc") {
                zip.start_file(name, options)?;
                std::io::copy(&mut std::fs::File::open(entry.path())?, zip)?;
            }
        }
        Ok(())
    }

    if let Some(parent) = out.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).with_context(|| format!("cannot create {}", parent.display()))?;
    }
    let file = std::fs::File::create(out).with_context(|| format!("cannot create {}", out.display()))?;
    let mut zip = ZipWriter::new(std::io::BufWriter::new(file));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    add(&mut zip, dir, ADDON_MODULE, options)?;
    zip.finish()?.flush()?;
    Ok(())
}

/// How the add-on went into Blender.
#[derive(Debug, Clone, Serialize)]
pub struct InstallReport {
    pub blender: Installation,
    /// "extension" (4.2 and later) or "addon" (legacy add-on).
    pub method: &'static str,
    /// What Blender printed.
    pub output: String,
}

/// Installs and enables the add-on zip (see [`addon_zip`]) in `installation`,
/// saving Blender's preferences.
///
/// Never with `--factory-startup`: both ways save the preferences, and
/// Blender would save its factory settings over the user's ones (tried on
/// 5.1: the UI scale went back to 1.0).
pub fn install(installation: &Installation, zip: &Path) -> anyhow::Result<InstallReport> {
    ensure!(zip.is_file(), "{} does not exist", zip.display());
    let zip = std::path::absolute(zip)?;
    let mut command = Command::new(&installation.exe);
    command.creation_flags(CREATE_NO_WINDOW);
    let method = installation.method();
    if installation.uses_extensions() {
        command.args(["--background", "--command", "extension", "install-file", "-r", "user_default", "--enable"]).arg(&zip);
    } else {
        command.args(["--background", "--python-exit-code", "1", "--python-expr"]).arg(legacy_script(&zip));
    }
    let output = command.output().with_context(|| format!("cannot start {}", installation.exe.display()))?;
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    if !output.status.success() {
        let tail: Vec<&str> = text.lines().filter(|line| !line.trim().is_empty()).collect();
        let tail = tail[tail.len().saturating_sub(12)..].join("\n");
        bail!("{} could not install {ADDON_NAME} ({}):\n{tail}", installation.label(), output.status);
    }
    Ok(InstallReport { blender: installation.clone(), method, output: text })
}

/// The Python run by Blender before 4.2.
fn legacy_script(zip: &Path) -> String {
    format!(
        "import bpy; bpy.ops.preferences.addon_install(filepath={}, overwrite=True); bpy.ops.preferences.addon_enable(module='{ADDON_MODULE}'); bpy.ops.wm.save_userpref()",
        python_string(&zip.to_string_lossy())
    )
}

/// `text` as a Python string literal.
fn python_string(text: &str) -> String {
    let mut literal = String::with_capacity(text.len() + 2);
    literal.push('\'');
    for c in text.chars() {
        match c {
            '\\' => literal.push_str("\\\\"),
            '\'' => literal.push_str("\\'"),
            '\n' => literal.push_str("\\n"),
            _ => literal.push(c),
        }
    }
    literal.push('\'');
    literal
}

/// The installation for `exe` if given, otherwise the newest one found.
pub fn pick(exe: Option<&Path>) -> anyhow::Result<Installation> {
    match exe {
        Some(exe) => Installation::from_exe(exe),
        None => find_installations().into_iter().next().context("Blender is not installed on this computer"),
    }
}

/// A temporary path for the add-on zip.
pub fn temp_zip() -> PathBuf {
    std::env::temp_dir().join(format!("{ADDON_MODULE}-{}.zip", std::process::id()))
}

/// Default values of the registry (`HKEY_CLASSES_ROOT`).
mod registry {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};
    use windows::Win32::System::Registry::{HKEY_CLASSES_ROOT, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegGetValueW};
    use windows::core::PCWSTR;

    /// The default value of `HKEY_CLASSES_ROOT\<key>`, expanded.
    pub fn class_default(key: &str) -> Option<OsString> {
        let key: Vec<u16> = std::ffi::OsStr::new(key).encode_wide().chain(Some(0)).collect();
        let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ;
        let mut bytes = 0u32;
        // SAFETY: the key ends with a NUL and outlives the calls; the second
        // call writes at most `bytes` bytes into `buffer`.
        unsafe {
            RegGetValueW(HKEY_CLASSES_ROOT, PCWSTR(key.as_ptr()), PCWSTR::null(), flags, None, None, Some(&mut bytes)).ok().ok()?;
            let mut buffer = vec![0u16; (bytes as usize).div_ceil(2)];
            RegGetValueW(HKEY_CLASSES_ROOT, PCWSTR(key.as_ptr()), PCWSTR::null(), flags, None, Some(buffer.as_mut_ptr().cast()), Some(&mut bytes))
                .ok()
                .ok()?;
            let length = buffer.iter().position(|unit| *unit == 0).unwrap_or(buffer.len());
            Some(OsString::from_wide(&buffer[..length]))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("oxide-blender-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn versions_from_names_and_output() {
        let v = |major, minor, patch| Some(Version { major, minor, patch });
        assert_eq!(Version::find("Blender 5.1"), v(5, 1, None));
        assert_eq!(Version::find("Blender 4.2.3 LTS"), v(4, 2, Some(3)));
        assert_eq!(Version::find("blender-3.6.5-windows-x64"), v(3, 6, Some(5)));
        assert_eq!(Version::find(" 5.1.0\n\tbuild date: 2026-03-17"), v(5, 1, Some(0)));
        assert_eq!(Version::find("Blender"), None);
        assert_eq!(Version::find("Blender 5"), None);
        assert_eq!(Version::find("x64 4.1"), v(4, 1, None));
        assert_eq!(Version::find("Blender 4.2").unwrap().to_string(), "4.2");
        assert_eq!(Version::find("4.2.10").unwrap().short(), "4.2");
        assert!(Version::find("4.10").unwrap() > Version::find("4.9.9").unwrap());
    }

    #[test]
    fn extensions_from_4_2() {
        let at = |text: &str| Installation { exe: "blender.exe".into(), version: Version::find(text) };
        assert!(!at("4.1.1").uses_extensions());
        assert!(!at("3.6").uses_extensions());
        assert!(at("4.2.0").uses_extensions());
        assert!(at("5.1").uses_extensions());
        assert!(at("unknown").uses_extensions());
        assert_eq!(at("5.1.0").label(), "Blender 5.1");
        let json = serde_json::to_value(at("4.1.1")).unwrap();
        assert_eq!(json, serde_json::json!({ "exe": "blender.exe", "version": "4.1.1", "label": "Blender 4.1", "method": "addon" }));
    }

    #[test]
    fn open_command_points_at_blender() {
        let exe = exe_from_open_command(r#""C:\Program Files\Blender Foundation\Blender 5.1\blender-launcher.exe" "%1""#).unwrap();
        assert_eq!(exe, PathBuf::from(r"C:\Program Files\Blender Foundation\Blender 5.1\blender.exe"));
        assert_eq!(exe_from_open_command(r"D:\Blender\blender.exe %1").unwrap(), PathBuf::from(r"D:\Blender\blender.exe"));
        assert_eq!(exe_from_open_command(r#""C:\Tools\viewer.exe" "%1""#), None);
    }

    #[test]
    fn python_literal_escapes() {
        assert_eq!(python_string(r"C:\it's\a.zip"), r"'C:\\it\'s\\a.zip'");
        assert!(legacy_script(Path::new(r"C:\a.zip")).contains(r"filepath='C:\\a.zip'"));
    }

    #[test]
    fn missing_addon_says_how_to_get_it() {
        let root = scratch("missing");
        let error = addon_dir(&root).unwrap_err().to_string();
        assert!(error.contains("git submodule update --init tools/blender"), "{error}");
        assert!(!addon_available(&root));
        assert_eq!(addon_version(&root), None);
    }

    #[test]
    fn zip_has_oxide_link_on_top_without_caches() {
        let root = scratch("zip");
        let addon = root.join("tools").join("blender").join(ADDON_MODULE);
        std::fs::create_dir_all(addon.join("__pycache__")).unwrap();
        std::fs::create_dir_all(addon.join("ops")).unwrap();
        std::fs::write(addon.join("__init__.py"), "bl_info = {}\n").unwrap();
        std::fs::write(addon.join("blender_manifest.toml"), "schema_version = \"1.0.0\"\nid = \"oxide_link\"\nversion = \"1.0.0\"\n").unwrap();
        std::fs::write(addon.join("ops").join("export.py"), "pass\n").unwrap();
        std::fs::write(addon.join("ops").join("export.cpython-313.pyc"), "x").unwrap();
        std::fs::write(addon.join("__pycache__").join("__init__.cpython-313.pyc"), "x").unwrap();

        let out = root.join("out").join("oxide_link.zip");
        addon_zip(&root, &out).unwrap();
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&out).unwrap()).unwrap();
        let mut names: Vec<String> = archive.file_names().map(|name| name.unwrap().into_owned()).collect();
        names.sort();
        assert_eq!(
            names,
            ["oxide_link/", "oxide_link/__init__.py", "oxide_link/blender_manifest.toml", "oxide_link/ops/", "oxide_link/ops/export.py"]
        );
        let mut text = String::new();
        std::io::Read::read_to_string(&mut archive.by_name("oxide_link/blender_manifest.toml").unwrap(), &mut text).unwrap();
        assert!(text.contains("version = \"1.0.0\""), "{text}");
        assert_eq!(addon_version(&root).as_deref(), Some("1.0.0"));
        drop(archive);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
