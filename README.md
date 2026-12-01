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

## Struttura

| Crate | Ruolo |
|---|---|
| `oxide_protocol` | Messaggi e argomenti di avvio condivisi da editor e gioco. Non dipende né da Bevy né da GPUI. |
| `oxide_runtime` | `OxidePlugins`: ciò che un gioco aggiunge alla sua `App`. Scene (`scene`) e primitive serializzabili (`Shape`, `BaseColor`). |
| `oxide_remote` | Lato Bevy del collegamento: Bevy Remote Protocol, metodi `oxide.*`, aggancio della finestra al viewport, strumenti dell'editor nel mondo di gioco (camera, picking, gizmo). |
| `oxide_editor` | L'editor GPUI, con il dock di `gpui-component`. |
| `sandbox` | Gioco di prova. |

Editor e gioco sono processi separati. L'editor passa al gioco il proprio HWND e una porta (`--oxide-parent-hwnd`, `--oxide-brp-port`). Il gioco rende la sua finestra figlia di quella dell'editor. L'editor poi comunica via BRP su `127.0.0.1` per posizione e visibilità del viewport e per leggere e modificare il mondo. Il gioco sta in un Job Object di Windows, quindi termina con l'editor anche se questo crasha. Il suo stdout e stderr finiscono nell'Output Log.

## L'editor

Il layout è a schede agganciabili, come in Unreal Engine:

- si trascina una scheda per riordinarla, spostarla in un altro gruppo o su un bordo (nuovo split);
- trascinata fuori dalla finestra diventa una finestra flottante; trascinata sopra un'altra finestra dell'editor ci si riaggancia (al centro come scheda, sui bordi come split);
- il layout di tutte le finestre si salva in `%APPDATA%\OxideEngine\editor_layout.json` e si ripristina all'avvio; **Window › Reset Layout** torna a quello predefinito, e il menu Window riapre i pannelli chiusi.

Pannelli: **Viewport** (Play/Pausa, modalità del gizmo, riavvio del gioco), **Outliner** (gerarchia `ChildOf`), **Details** (inspector generato dallo schema di reflection), **Output Log**.

L'interfaccia è in inglese, con supporto per altre lingue (`crates/oxide_editor/src/i18n.rs`: il testo inglese è la chiave, una lingua è una tabella JSON di traduzioni). Per ora non ci sono traduzioni. Il font è Roboto 3 (SIL OFL 1.1, in `crates/oxide_editor/assets/fonts`), incorporato nell'eseguibile. **Edit › Editor Preferences…** imposta dimensione del font (11–18 px), lingua e antialiasing del testo (scala di grigi, ClearType o quello di sistema), salvati in `%APPDATA%\OxideEngine\editor_settings.json`.

Nel viewport, come in Unreal: click per selezionare, tasto destro tenuto + WASD/Q/E per volare (rotellina per la velocità, Shift per correre), W/E/R per spostare, ruotare, scalare col gizmo. Ctrl+Z/Ctrl+Y annullano e ripetono, Ctrl+S salva la scena, Ctrl+O la apre, Alt+P avvia o ferma la simulazione (nell'editor il gioco parte in pausa).

Le scene sono file `.scn.ron` (un `DynamicWorld` di Bevy). Solo il modulo `oxide_runtime::scene` conosce il formato.

GPUI su Windows non sa disegnare sopra una finestra nativa: durante un trascinamento di schede o con un menu aperto la finestra di gioco si nasconde e resta un segnaposto.

## Regole

- Bevy si dichiara solo in `[workspace.dependencies]` e lo usano solo `oxide_runtime`, `oxide_remote` e (in futuro) `oxide_render`. L'editor non linka mai Bevy.
- GPUI lo usa solo `oxide_editor`, alla versione esatta richiesta da `gpui-component`.
- Una modifica incompatibile ai messaggi incrementa `PROTOCOL_VERSION`. Editor e gioco con versioni diverse si rifiutano di lavorare insieme.
- Il toolchain Rust è fissato in `rust-toolchain.toml`. `gpui-pre` 0.3.15 richiede almeno la 1.100.
