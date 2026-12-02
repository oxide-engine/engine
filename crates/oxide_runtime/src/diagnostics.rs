//! Diagnostica sul campo: log su file e report dei panic.
//!
//! Un gioco distribuito non ha console (vedi `oxide_build::package`), quindi
//! stderr non lo legge nessuno. Qui ogni gioco Oxide, oltre a stderr:
//!
//! - scrive il log in `%LOCALAPPDATA%\<titolo>\logs\game.log`; il log
//!   dell'avvio precedente resta in `game.prev.log`;
//! - a ogni panic scrive `crash-AAAAMMGG-hhmmss.txt` nella stessa cartella,
//!   con messaggio, posizione, thread e backtrace, e lo segnala con una
//!   finestra di dialogo (solo quando il gioco gira da solo, non nell'editor).
//!
//! `OXIDE_LOG_DIR` sostituisce la cartella, utile nei test.
//! `OXIDE_DEBUG_PANIC=1` provoca un panic al primo frame, per verificare il
//! report su un eseguibile già impacchettato.

use std::fmt::Write as _;
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use bevy::log::BoxedLayer;
use bevy::log::tracing_subscriber::Layer;
use bevy::prelude::*;

const LOG_FILE: &str = "game.log";
const PREV_LOG_FILE: &str = "game.prev.log";

/// Stato globale: `LogPlugin::custom_layer` è un puntatore a funzione, quindi
/// non può catturare nulla e il file deve vivere in una statica.
struct State {
    dir: PathBuf,
    log: Mutex<File>,
    title: String,
    hosted: bool,
}

static STATE: OnceLock<State> = OnceLock::new();

/// Prepara cartella, file di log e hook dei panic. Va chiamata prima che
/// `LogPlugin` costruisca il subscriber. Le chiamate successive non fanno
/// nulla. Un errore (cartella non scrivibile) non blocca il gioco: resta
/// solo stderr.
pub(crate) fn init(title: &str, hosted: bool) {
    if STATE.get().is_some() {
        return;
    }
    let Some(dir) = log_dir(title) else { return };
    let Ok(log) = open_log(&dir) else { return };
    let state = State { dir, log: Mutex::new(log), title: title.to_owned(), hosted };
    if STATE.set(state).is_ok() {
        install_panic_hook();
    }
}

/// Cartella dei dati per utente del gioco: `%LOCALAPPDATA%\<titolo>`
/// (senza `LOCALAPPDATA`, la cartella corrente).
pub fn user_data_dir(title: &str) -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map_or_else(|| PathBuf::from("."), |base| PathBuf::from(base).join(sanitize(title)))
}

/// Cartella dei log per questo gioco, se ricavabile.
pub fn log_dir(title: &str) -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("OXIDE_LOG_DIR") {
        return Some(PathBuf::from(dir));
    }
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(base).join(sanitize(title)).join("logs"))
}

/// Il percorso del log corrente, se il log su file è attivo.
pub fn log_file_path() -> Option<PathBuf> {
    STATE.get().map(|state| state.dir.join(LOG_FILE))
}

/// Toglie dal titolo i caratteri che Windows non accetta nei nomi di cartella.
fn sanitize(title: &str) -> String {
    let cleaned: String = title
        .chars()
        .map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c })
        .collect();
    // Windows rifiuta anche nomi che finiscono con punto o spazio.
    let cleaned = cleaned.trim().trim_end_matches('.').to_owned();
    if cleaned.is_empty() { "OxideGame".to_owned() } else { cleaned }
}

fn open_log(dir: &Path) -> io::Result<File> {
    std::fs::create_dir_all(dir)?;
    let current = dir.join(LOG_FILE);
    if current.exists() {
        // Se il file è aperto da un'altra istanza la rotazione fallisce:
        // in quel caso si scrive in un file a parte invece di mescolare le righe.
        let _ = std::fs::remove_file(dir.join(PREV_LOG_FILE));
        if std::fs::rename(&current, dir.join(PREV_LOG_FILE)).is_err() {
            return File::create(dir.join(format!("game-{}.log", std::process::id())));
        }
    }
    File::create(current)
}

/// Il layer che `LogPlugin` aggiunge al subscriber. Il filtro di Bevy vale
/// anche per lui, quindi il file riceve gli stessi eventi di stderr.
pub(crate) fn file_layer(_app: &mut App) -> Option<BoxedLayer> {
    STATE.get()?;
    let layer = bevy::log::tracing_subscriber::fmt::layer()
        .with_ansi(false)
        .with_thread_names(true)
        .with_writer(|| LogWriter);
    Some(layer.boxed())
}

/// Scrive sul file condiviso. Il formatter produce una riga intera per
/// chiamata, quindi un lock per scrittura basta a non spezzare le righe.
/// Il file non ha buffer: dopo un crash il log è completo.
struct LogWriter;

impl Write for LogWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match STATE.get() {
            Some(state) => match state.log.lock() {
                Ok(mut file) => file.write(buf),
                Err(_) => Ok(buf.len()),
            },
            None => Ok(buf.len()),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(state) = STATE.get() {
            let report = panic_report(&state.title, info, &std::backtrace::Backtrace::force_capture());
            let path = state.dir.join(format!("crash-{}.txt", local_timestamp()));
            let written = std::fs::write(&path, &report).is_ok();
            // Anche nel log, così chi legge solo quello vede il crash. try_lock:
            // il panic potrebbe essere avvenuto mentre il lock era già preso.
            if let Ok(mut file) = state.log.try_lock() {
                let _ = writeln!(file, "PANIC — report in {}\n{report}", path.display());
            }
            if !state.hosted {
                let detail = if written {
                    format!("Il report è stato salvato in:\n{}", path.display())
                } else {
                    "Non è stato possibile salvare il report.".to_owned()
                };
                show_error(&state.title, &format!("{} si è chiuso per un errore.\n\n{detail}", state.title));
            }
        }
        previous(info);
    }));
}

/// Il testo del report: pensato per essere allegato a una segnalazione.
fn panic_report(
    title: &str,
    info: &std::panic::PanicHookInfo<'_>,
    backtrace: &std::backtrace::Backtrace,
) -> String {
    let message = if let Some(s) = info.payload().downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = info.payload().downcast_ref::<String>() {
        s.clone()
    } else {
        "(payload non testuale)".to_owned()
    };
    let location = info
        .location()
        .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
        .unwrap_or_else(|| "sconosciuta".to_owned());
    let thread = std::thread::current();
    let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default();

    let mut out = String::new();
    let _ = writeln!(out, "=== Crash report di {title} ===");
    let _ = writeln!(out, "Ora locale:  {}", local_timestamp());
    let _ = writeln!(out, "Eseguibile:  {exe}");
    let _ = writeln!(out, "Processo:    {}", std::process::id());
    let _ = writeln!(out, "Thread:      {}", thread.name().unwrap_or("(senza nome)"));
    let _ = writeln!(out, "Posizione:   {location}");
    let _ = writeln!(out, "Messaggio:   {message}");
    let _ = writeln!(out);
    // Il .pdb non si distribuisce, quindi sul campo std non risolve i nomi.
    // Modulo e offset invece bastano per risolverli dopo, con il .pdb
    // conservato al packaging (WinDbg: `ln OxideSandbox+0x1234`).
    let _ = writeln!(out, "Stack (modulo+offset, da risolvere con il .pdb della stessa build):");
    for (i, frame) in raw_frames().iter().enumerate() {
        let _ = writeln!(out, "  {i:>2}: {frame}");
    }
    let text = backtrace.to_string();
    if text.lines().any(|l| l.contains("::")) {
        let _ = writeln!(out, "\nBacktrace simbolico:\n{text}");
    }
    out
}

/// Indirizzi di ritorno dello stack corrente, come `modulo+0xoffset`.
fn raw_frames() -> Vec<String> {
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::System::Diagnostics::Debug::RtlCaptureStackBackTrace;
    use windows::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW,
        GetModuleHandleExW,
    };
    use windows::core::PCWSTR;

    let mut ips = [std::ptr::null_mut(); 62];
    // SAFETY: il buffer è valido e la sua lunghezza è quella passata.
    let count = unsafe { RtlCaptureStackBackTrace(0, &mut ips, None) } as usize;
    ips[..count]
        .iter()
        .map(|&ip| {
            let mut module = HMODULE::default();
            // SAFETY: con FROM_ADDRESS il "nome" è un indirizzo qualsiasi del
            // modulo; UNCHANGED_REFCOUNT evita di dover chiamare FreeLibrary.
            let found = unsafe {
                GetModuleHandleExW(
                    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                    PCWSTR(ip as *const u16),
                    &mut module,
                )
            };
            if found.is_err() {
                return format!("{ip:p}");
            }
            let mut buf = [0u16; 260];
            // SAFETY: modulo valido appena ottenuto, buffer della lunghezza passata.
            let len = unsafe { GetModuleFileNameW(Some(module), &mut buf) } as usize;
            let path = String::from_utf16_lossy(&buf[..len]);
            let name = path.rsplit('\\').next().unwrap_or(&path).to_owned();
            format!("{name}+{:#x}", ip as usize - module.0 as usize)
        })
        .collect()
}

fn local_timestamp() -> String {
    // SAFETY: GetLocalTime non ha precondizioni.
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}

fn show_error(title: &str, text: &str) {
    use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MessageBoxW};
    use windows::core::HSTRING;
    // SAFETY: stringhe valide per tutta la chiamata, nessuna finestra padre.
    unsafe {
        MessageBoxW(None, &HSTRING::from(text), &HSTRING::from(title), MB_OK | MB_ICONERROR | MB_SETFOREGROUND);
    }
}

/// Aggiunge il panic di prova quando `OXIDE_DEBUG_PANIC` è impostata.
pub(crate) struct DebugPanicPlugin;

impl Plugin for DebugPanicPlugin {
    fn build(&self, app: &mut App) {
        if std::env::var_os("OXIDE_DEBUG_PANIC").is_some() {
            app.add_systems(Update, |mut frames: Local<u32>| {
                *frames += 1;
                if *frames == 3 {
                    panic!("panic di prova richiesto da OXIDE_DEBUG_PANIC");
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_toglie_caratteri_vietati() {
        assert_eq!(sanitize("Oxide Sandbox"), "Oxide Sandbox");
        assert_eq!(sanitize("A/B:C?"), "A_B_C_");
        assert_eq!(sanitize("  fine. "), "fine");
        assert_eq!(sanitize("..."), "OxideGame");
    }

    #[test]
    fn rotazione_del_log() {
        let dir = std::env::temp_dir().join(format!("oxide-log-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        drop(open_log(&dir).unwrap());
        std::fs::write(dir.join(LOG_FILE), "primo").unwrap();
        drop(open_log(&dir).unwrap());
        assert_eq!(std::fs::read_to_string(dir.join(PREV_LOG_FILE)).unwrap(), "primo");
        assert_eq!(std::fs::read_to_string(dir.join(LOG_FILE)).unwrap(), "");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn timestamp_ha_il_formato_atteso() {
        let t = local_timestamp();
        assert_eq!(t.len(), 15);
        assert_eq!(&t[8..9], "-");
    }
}
