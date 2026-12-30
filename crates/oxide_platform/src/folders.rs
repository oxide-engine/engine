//! The folders of who uses this machine.

use std::path::PathBuf;

/// Where programs keep the data of this user: `%LOCALAPPDATA%` on Windows, elsewhere
/// `$XDG_DATA_HOME` or `~/.local/share`. None when the system does not say, and in a browser.
pub fn local_data() -> Option<PathBuf> {
    if cfg!(target_arch = "wasm32") {
        return None;
    }
    local_data_from(|name| std::env::var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from))
}

fn local_data_from(variable: impl Fn(&str) -> Option<PathBuf>) -> Option<PathBuf> {
    if cfg!(windows) {
        return variable("LOCALAPPDATA");
    }
    variable("XDG_DATA_HOME").or_else(|| Some(variable("HOME")?.join(".local/share")))
}

/// Where the engine keeps what it can make again, for all the games of this user: in
/// `OxideEngine` in [`local_data`], or in the folder that `OXIDE_CACHE_DIR` says, for who
/// measures a first start or does not want to touch what the others use.
pub fn engine_cache(name: &str) -> Option<PathBuf> {
    let own = std::env::var_os("OXIDE_CACHE_DIR").filter(|folder| !folder.is_empty()).map(PathBuf::from);
    Some(own.or_else(|| Some(local_data()?.join("OxideEngine")))?.join(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folder_is_the_one_of_the_system() {
        let given = |known: &'static [(&str, &str)]| {
            move |name: &str| known.iter().find(|(known, _)| *known == name).map(|(_, value)| PathBuf::from(value))
        };
        if cfg!(windows) {
            assert_eq!(local_data_from(given(&[("LOCALAPPDATA", "C:/here"), ("HOME", "C:/no")])), Some("C:/here".into()));
            assert_eq!(local_data_from(given(&[("HOME", "C:/no")])), None);
        } else {
            assert_eq!(local_data_from(given(&[("HOME", "/home/me")])), Some("/home/me/.local/share".into()));
            assert_eq!(local_data_from(given(&[("HOME", "/home/me"), ("XDG_DATA_HOME", "/data")])), Some("/data".into()));
            assert_eq!(local_data_from(given(&[])), None);
        }
    }
}
