//! The folders of whoever makes the game stay out of the game.
//!
//! The compiler writes the path of the source files in the executable, for the messages of
//! a crash: `C:\Users\<name>\.cargo\registry\src\…`, which tells everybody who plays the
//! name of a person and how their disk is organized. Here each folder gets a name that says
//! what it is (`crates`, `engine`, `game`): a crash report still says file and line.

use std::path::{Path, PathBuf};

use super::cargo::GamePackage;

/// The flags for rustc that hide the folders of this computer. When two match it takes the
/// last one: the wide ones go first.
pub fn rustflags(game: &GamePackage) -> Vec<String> {
    let mut folders: Vec<(PathBuf, String)> = Vec::new();
    folders.extend(user_dir().map(|dir| (dir, "~".to_owned())));
    if let Some(sysroot) = sysroot(&game.dir) {
        folders.push((sysroot.clone(), "toolchain".to_owned()));
        folders.push((sysroot.join("lib/rustlib/src/rust"), "rust".to_owned()));
    }
    if let Some(home) = cargo_home() {
        folders.push((home.join("git/checkouts"), "crates".to_owned()));
        // One folder per registry: `index.crates.io-1949cf8c6b5b557f`.
        let registries = std::fs::read_dir(home.join("registry/src")).into_iter().flatten().flatten();
        folders.extend(registries.map(|registry| (registry.path(), "crates".to_owned())));
    }
    folders.extend(game.build_dir.clone().map(|dir| (dir, "build".to_owned())));
    folders.push((game.target_dir.clone(), "build".to_owned()));
    folders.extend(oxide_devloop::engine::engine_of(&game.dir).map(|dir| (dir, "engine".to_owned())));
    folders.push((game.dir.clone(), "game".to_owned()));
    folders
        .into_iter()
        // `=` would end the folder too early; such a folder is left as it is, and the check says it.
        .filter(|(from, _)| !from.as_os_str().is_empty() && !from.to_string_lossy().contains('='))
        .map(|(from, to)| format!("--remap-path-prefix={}={to}", std::path::absolute(&from).unwrap_or(from).display()))
        .collect()
}

/// Where the personal folder of this user is written in a program: the text around the
/// first place, and how many there are.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct PersonalPaths {
    pub count: usize,
    pub first: Option<String>,
}

/// Looks for the personal folder of this user in a program.
pub fn check(program: &Path) -> std::io::Result<PersonalPaths> {
    let Some(user) = user_dir() else { return Ok(PersonalPaths::default()) };
    Ok(find(std::fs::read(program)?, &user))
}

fn find(mut bytes: Vec<u8>, user: &Path) -> PersonalPaths {
    // Without the drive: `Users\name`, with either slash, and as Windows writes it (UTF-16).
    let user: PathBuf = user.components().filter(|part| matches!(part, std::path::Component::Normal(_))).collect();
    let user = user.to_string_lossy().to_ascii_lowercase().replace('/', "\\");
    if user.is_empty() {
        return PersonalPaths::default();
    }
    let normal = |byte: &mut u8| *byte = if *byte == b'/' { b'\\' } else { byte.to_ascii_lowercase() };
    let original = bytes.clone();
    bytes.iter_mut().for_each(normal);
    let mut found = PersonalPaths::default();
    let wide: Vec<u8> = user.encode_utf16().flat_map(u16::to_le_bytes).collect();
    for (needle, wide) in [(user.as_bytes(), false), (wide.as_slice(), true)] {
        for at in memchr::memmem::find_iter(&bytes, needle) {
            // `Users\ann` is not in `Users\anna\…`.
            let step = 1 + usize::from(wide);
            if bytes.get(at + needle.len()).is_some_and(|next| next.is_ascii_alphanumeric()) {
                continue;
            }
            found.count += 1;
            found.first.get_or_insert_with(|| {
                original[at..].iter().step_by(step).take_while(|byte| byte.is_ascii_graphic() || **byte == b' ').take(100).map(|&byte| byte as char).collect()
            });
        }
    }
    found
}

fn user_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").filter(|dir| !dir.is_empty()).map(PathBuf::from)
}

fn cargo_home() -> Option<PathBuf> {
    std::env::var_os("CARGO_HOME").filter(|dir| !dir.is_empty()).map(PathBuf::from).or_else(|| Some(user_dir()?.join(".cargo")))
}

/// The toolchain of the game: its `rust-toolchain.toml` chooses it.
fn sysroot(dir: &Path) -> Option<PathBuf> {
    // Next to the cargo in use: the PATH of the editor may be older than Rust.
    let mut command = std::process::Command::new(oxide_devloop::cargo::cargo_program().with_file_name("rustc.exe"));
    oxide_devloop::cargo::no_console_window(&mut command);
    let output = command.current_dir(dir).args(["--print", "sysroot"]).output().ok()?;
    let path = String::from_utf8(output.stdout).ok()?;
    output.status.success().then(|| PathBuf::from(path.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn personal_folders_are_found_in_every_form() {
        let user = Path::new("C:\\Users\\Ann");
        let mut program = b"MZ\0\x01C:\\Users\\Ann\\.cargo\\registry\\src\\x.rs\0c:/users/ann/game\0C:\\Users\\Anna\\other\0".to_vec();
        program.extend("D:\\Users\\Ann\\pdb".encode_utf16().flat_map(u16::to_le_bytes));
        let found = find(program, user);
        assert_eq!(found, PersonalPaths { count: 3, first: Some("Users\\Ann\\.cargo\\registry\\src\\x.rs".into()) });
        assert_eq!(find(b"crates\\bevy-0.20.1\\src\\lib.rs".to_vec(), user), PersonalPaths::default());
    }

    #[test]
    fn every_folder_of_this_computer_gets_a_name() {
        let engine = oxide_devloop::template::engine_root_from_build().unwrap();
        let game = GamePackage::locate(&engine.join("games/sponza/Cargo.toml")).unwrap();
        let flags = rustflags(&game);
        for name in ["=~", "=rust", "=crates", "=build", "=engine", "=game"] {
            assert!(flags.iter().any(|flag| flag.starts_with("--remap-path-prefix=") && flag.ends_with(name)), "{name}: {flags:?}");
        }
        assert!(flags[0].ends_with("=~"), "the widest first: {flags:?}");
    }
}
