//! Argomenti della riga di comando dell'editor.
//!
//! ```text
//! oxide_editor.exe [--nosplash] [--project <cartella>] [<gioco.exe> | --game <gioco.exe>]
//! ```
//!
//! `--nosplash` (anche `--no-splash`) salta la splash di avvio solo per questo
//! avvio, senza toccare le preferenze. Il gioco da avviare è `--game` oppure il
//! primo argomento che non è un'opzione. `--project` apre un progetto senza
//! passare dal Project Browser; senza progetto né gioco l'editor mostra il
//! Project Browser.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::OnceLock;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Args {
    pub project: Option<PathBuf>,
    pub game: Option<PathBuf>,
    pub no_splash: bool,
}

impl Args {
    pub fn parse(args: impl IntoIterator<Item = OsString>) -> Self {
        let mut parsed = Self::default();
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            match arg.to_str() {
                Some("--nosplash" | "--no-splash") => parsed.no_splash = true,
                Some("--project") => match args.next() {
                    Some(path) => parsed.project = Some(PathBuf::from(path)),
                    None => eprintln!("--project vuole la cartella del progetto"),
                },
                Some("--game") => match args.next() {
                    Some(path) => parsed.game = Some(PathBuf::from(path)),
                    None => eprintln!("--game vuole il percorso del gioco"),
                },
                // Un'opzione sconosciuta non deve diventare il percorso del gioco.
                Some(flag) if flag.starts_with("--") => eprintln!("opzione sconosciuta ignorata: {flag}"),
                _ if parsed.game.is_none() => parsed.game = Some(PathBuf::from(arg)),
                _ => eprintln!("argomento in più ignorato: {}", arg.to_string_lossy()),
            }
        }
        parsed
    }
}

/// Gli argomenti di questo processo, letti una volta sola.
pub fn get() -> &'static Args {
    static ARGS: OnceLock<Args> = OnceLock::new();
    ARGS.get_or_init(|| Args::parse(std::env::args_os().skip(1)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Args {
        Args::parse(args.iter().map(OsString::from))
    }

    #[test]
    fn game_path_and_flag_in_any_order() {
        let expected = Args { game: Some(PathBuf::from("game.exe")), no_splash: true, project: None };
        assert_eq!(parse(&["--nosplash", "game.exe"]), expected);
        assert_eq!(parse(&["game.exe", "--no-splash"]), expected);
    }

    #[test]
    fn game_flag_takes_its_value() {
        let expected = Args { game: Some(PathBuf::from("game.exe")), no_splash: true, project: None };
        assert_eq!(parse(&["--game", "game.exe", "--nosplash"]), expected);
    }

    #[test]
    fn unknown_flags_are_not_the_game() {
        assert_eq!(parse(&["--verbose"]), Args::default());
    }

    #[test]
    fn project_and_game_together() {
        let args = parse(&["--project", "C:/P", "--game", "C:/g.exe"]);
        assert_eq!(args.project, Some(PathBuf::from("C:/P")));
        assert_eq!(args.game, Some(PathBuf::from("C:/g.exe")));
        assert_eq!(parse(&["--project", "C:/P", "--nosplash"]).game, None);
    }

    #[test]
    fn nothing_means_defaults() {
        assert_eq!(parse(&[]), Args::default());
    }
}
