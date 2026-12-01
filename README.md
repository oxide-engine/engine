# OxideEngine

Game engine in Rust: runtime su [Bevy](https://bevy.org) 0.20, editor su GPUI (`gpui-pre` 0.3.15, la revisione usata da `gpui-component` 0.12). Solo Windows.

## Avvio

```powershell
cargo build --workspace
```

```powershell
.\target\debug\oxide_editor.exe
```

L'editor avvia `sandbox.exe` dalla sua stessa cartella e lo mostra nel pannello viewport. Per avviare un altro gioco si passa il percorso dell'eseguibile come primo argomento. Il gioco parte anche da solo, in una finestra normale:

```powershell
.\target\debug\sandbox.exe
```

## Packaging

```powershell
cargo run -p oxide_build --bin oxide-package -- sandbox
```

Produce in `target\package\` la cartella di distribuzione (eseguibile senza console, `assets\`, `THIRD_PARTY_LICENSES.txt`), il suo zip, i `.pdb` per i crash report e `package-report.json`. I metadati (nome, editore, icona) si leggono da `oxide-package.toml` nella cartella del gioco. Serve il Windows SDK per `rc.exe`. Il gioco impacchettato scrive il log in `%LOCALAPPDATA%\<titolo>\logs\`.

## Struttura

| Crate | Ruolo |
|---|---|
| `oxide_protocol` | Messaggi e argomenti di avvio condivisi da editor e gioco. Non dipende né da Bevy né da GPUI. |
| `oxide_runtime` | `OxidePlugins`: ciò che un gioco aggiunge alla sua `App`. |
| `oxide_remote` | Lato Bevy del collegamento: Bevy Remote Protocol, metodi `oxide.*`, aggancio della finestra al viewport. |
| `oxide_editor` | L'editor GPUI. |
| `oxide_build` | Packaging Windows (`package`) e binario `oxide-package`. Non dipende da Bevy. |
| `sandbox` | Gioco di prova. |

Editor e gioco sono processi separati. L'editor passa al gioco il proprio HWND e una porta (`--oxide-parent-hwnd`, `--oxide-brp-port`). Il gioco rende la sua finestra figlia di quella dell'editor. L'editor poi comunica via BRP su `127.0.0.1` per i bounds del viewport e per leggere e modificare il mondo. Il gioco sta in un Job Object di Windows, quindi termina con l'editor anche se questo crasha.

## Regole

- Bevy si dichiara solo in `[workspace.dependencies]` e lo usano solo `oxide_runtime`, `oxide_remote` e (in futuro) `oxide_render`. L'editor non linka mai Bevy.
- GPUI lo usa solo `oxide_editor`, alla versione esatta richiesta da `gpui-component`.
- Una modifica incompatibile ai messaggi incrementa `PROTOCOL_VERSION`. Editor e gioco con versioni diverse si rifiutano di lavorare insieme.
- Il toolchain Rust è fissato in `rust-toolchain.toml`. `gpui-pre` 0.3.15 richiede almeno la 1.100.
