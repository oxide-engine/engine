//! Project files (`.oxideprj`) opened with a double click: the editor
//! registers itself in Windows as the program for that extension, with the
//! project icon (resource 2 of the executable, see `build.rs`).
//!
//! The registration is per user (`HKCU\Software\Classes`), without
//! administrator rights. At startup the editor registers itself if no one is, or if the
//! registered program no longer exists; if there is already another editor (another
//! copy of the engine) it leaves it, and the place can be taken from Editor
//! Preferences. Test editors (with `OXIDE_EDITOR_CONFIG_DIR`) do not
//! touch anything. When the installer exists, it will register and
//! remove the association.
//!
//! Windows 11 does not leave the final choice for a file type to a program:
//! the first time a `.oxideprj` is opened it asks which app to use, and
//! "Always" on "OxideEngine Editor" fixes it (the name and icon come from
//! `Applications\oxide_editor.exe`).

use anyhow::{Context as _, Result, bail};
use std::path::{Path, PathBuf};
use std::process::Command;

/// The file type in `HKCU\Software\Classes`.
const PROG_ID: &str = "OxideEngine.Project";
const CLASSES: &str = r"HKCU\Software\Classes";

/// The command line with which Windows opens a project file.
pub fn open_command(exe: &Path) -> String {
    format!("\"{}\" --project \"%1\"", exe.display())
}

/// The icon of the project files: resource 2 of the editor.
pub fn icon_value(exe: &Path) -> String {
    format!("{},-2", exe.display())
}

/// The editor that opens `.oxideprj` files today, if there is one.
pub fn registered_editor() -> Option<PathBuf> {
    let command = query_default(&format!(r"{CLASSES}\{PROG_ID}\shell\open\command"))?;
    editor_from_command(&command)
}

/// The program at the start of the command line, quoted or not.
fn editor_from_command(command: &str) -> Option<PathBuf> {
    let command = command.trim();
    let exe = match command.strip_prefix('"') {
        Some(rest) => rest.split('"').next()?,
        None => command.split(' ').next()?,
    };
    (!exe.is_empty()).then(|| PathBuf::from(exe))
}

/// What to do at startup.
#[derive(Debug, PartialEq, Eq)]
pub enum StartupAction {
    Register,
    /// Already fine.
    Keep,
    /// Another editor is registered and exists: it is left alone.
    Other(PathBuf),
}

pub fn startup_action(current: &Path, registered: Option<&Path>, up_to_date: bool) -> StartupAction {
    match registered {
        None => StartupAction::Register,
        Some(path) if same_file(path, current) => {
            if up_to_date {
                StartupAction::Keep
            } else {
                StartupAction::Register
            }
        }
        Some(path) if path.is_file() => StartupAction::Other(path.to_owned()),
        Some(_) => StartupAction::Register,
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    let normal = |path: &Path| path.to_string_lossy().replace('/', "\\").to_lowercase();
    normal(a) == normal(b)
}

/// At editor startup, in a thread: it registers itself if needed.
pub fn register_at_startup() {
    if std::env::var_os("OXIDE_EDITOR_CONFIG_DIR").is_some() {
        return;
    }
    let Ok(exe) = std::env::current_exe() else { return };
    let up_to_date = query_default(&format!(r"{CLASSES}\.{}", oxide_project::project::PROJECT_EXTENSION)).as_deref() == Some(PROG_ID)
        && query_default(&format!(r"{CLASSES}\{PROG_ID}\DefaultIcon")).as_deref() == Some(icon_value(&exe).as_str())
        && query_default(&format!(r"{CLASSES}\{PROG_ID}\shell\open\command")).as_deref() == Some(open_command(&exe).as_str())
        && exe.file_name().and_then(|name| name.to_str()).is_some_and(|name| {
            query_value(&format!(r"{CLASSES}\Applications\{name}"), "FriendlyAppName").as_deref() == Some("OxideEngine Editor")
        });
    let registered = registered_editor();
    if startup_action(&exe, registered.as_deref(), up_to_date) == StartupAction::Register
        && let Err(err) = register(&exe)
    {
        eprintln!("cannot associate .oxideprj files with the editor: {err:#}");
    }
}

/// Makes `exe` open `.oxideprj` files, with the project icon.
pub fn register(exe: &Path) -> Result<()> {
    let extension = format!(r"{CLASSES}\.{}", oxide_project::project::PROJECT_EXTENSION);
    set_default(&extension, PROG_ID)?;
    set_value(&format!(r"{extension}\OpenWithProgids"), PROG_ID, "")?;
    set_default(&format!(r"{CLASSES}\{PROG_ID}"), "OxideEngine Project")?;
    set_default(&format!(r"{CLASSES}\{PROG_ID}\DefaultIcon"), &icon_value(exe))?;
    set_default(&format!(r"{CLASSES}\{PROG_ID}\shell\open"), "Open with OxideEngine")?;
    set_default(&format!(r"{CLASSES}\{PROG_ID}\shell\open\command"), &open_command(exe))?;
    // The name and icon with which the editor appears in "Open with" and in the choice of
    // app that Windows 11 shows the first time for a new file type
    // (without it, it would be "oxide_editor.exe" at the bottom of the list).
    let application = format!(r"{CLASSES}\Applications\{}", exe.file_name().and_then(|name| name.to_str()).unwrap_or("oxide_editor.exe"));
    set_value(&application, "FriendlyAppName", "OxideEngine Editor")?;
    set_default(&format!(r"{application}\DefaultIcon"), &format!("{},0", exe.display()))?;
    set_value(&format!(r"{application}\SupportedTypes"), &format!(".{}", oxide_project::project::PROJECT_EXTENSION), "")?;
    set_default(&format!(r"{application}\shell\open\command"), &open_command(exe))?;
    // Esplora risorse rilegge icone e programmi associati.
    unsafe {
        windows::Win32::UI::Shell::SHChangeNotify(
            windows::Win32::UI::Shell::SHCNE_ASSOCCHANGED,
            windows::Win32::UI::Shell::SHCNF_IDLIST,
            None,
            None,
        );
    }
    Ok(())
}

fn reg() -> Command {
    use std::os::windows::process::CommandExt as _;
    let mut command = Command::new("reg.exe");
    // No console window.
    command.creation_flags(0x0800_0000);
    command
}

fn set_default(key: &str, value: &str) -> Result<()> {
    run(reg().args(["add", key, "/ve", "/t", "REG_SZ", "/d", value, "/f"]))
}

fn set_value(key: &str, name: &str, value: &str) -> Result<()> {
    run(reg().args(["add", key, "/v", name, "/t", "REG_SZ", "/d", value, "/f"]))
}

fn run(command: &mut Command) -> Result<()> {
    let output = command.output().context("running reg.exe")?;
    if !output.status.success() {
        bail!("reg.exe: {}", String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(())
}

/// A named value of a key, if present.
fn query_value(key: &str, name: &str) -> Option<String> {
    let output = reg().args(["query", key, "/v", name]).output().ok()?;
    if !output.status.success() {
        return None;
    }
    parse_query(&String::from_utf8_lossy(&output.stdout))
}

/// The default value of a key, if present.
fn query_default(key: &str) -> Option<String> {
    let output = reg().args(["query", key, "/ve"]).output().ok()?;
    if !output.status.success() {
        return None;
    }
    parse_query(&String::from_utf8_lossy(&output.stdout))
}

/// From `    (Default)    REG_SZ    value` (the name changes with the language of
/// Windows, the type does not).
fn parse_query(text: &str) -> Option<String> {
    text.lines().find_map(|line| line.split_once("REG_SZ").map(|(_, value)| value.trim().to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_back_the_registered_editor() {
        let exe = Path::new(r"C:\Program Files\OxideEngine\oxide_editor.exe");
        assert_eq!(open_command(exe), r#""C:\Program Files\OxideEngine\oxide_editor.exe" --project "%1""#);
        assert_eq!(editor_from_command(&open_command(exe)).as_deref(), Some(exe));
        assert_eq!(editor_from_command(r"C:\x\editor.exe %1").as_deref(), Some(Path::new(r"C:\x\editor.exe")));
        let query = "\r\nHKEY_CURRENT_USER\\Software\\Classes\\.oxideprj\r\n    (Default)    REG_SZ    OxideEngine.Project\r\n\r\n";
        assert_eq!(parse_query(query).as_deref(), Some("OxideEngine.Project"));
    }

    #[test]
    fn startup_keeps_another_existing_editor() {
        let me = std::env::current_exe().unwrap();
        assert_eq!(startup_action(&me, None, false), StartupAction::Register);
        assert_eq!(startup_action(&me, Some(&me), true), StartupAction::Keep);
        assert_eq!(startup_action(&me, Some(&me), false), StartupAction::Register);
        assert_eq!(startup_action(&me, Some(Path::new(r"Z:\gone\oxide_editor.exe")), true), StartupAction::Register);
        let other = std::env::temp_dir().join(format!("oxide_assoc_other_{}.exe", std::process::id()));
        std::fs::write(&other, b"").unwrap();
        assert_eq!(startup_action(&me, Some(&other), true), StartupAction::Other(other.clone()));
        std::fs::remove_file(&other).ok();
    }
}
