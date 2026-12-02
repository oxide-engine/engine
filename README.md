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
| `oxide_runtime` | `OxidePlugins`: ciò che un gioco aggiunge alla sua `App`. Scene (`scene`) e primitive serializzabili (`Shape`, `BaseColor`). |
| `oxide_physics` | Fisica (Rapier sotto, nascosto): `RigidBody`, `Collider`, materiali, sensori, layer, `PhysicsQuery` per raycast/shape cast/overlap, `CharacterController` cinematico, debug draw (`oxide.physics.debug_draw`). Vedi [docs/physics.md](docs/physics.md). |
| `oxide_remote` | Lato Bevy del collegamento: Bevy Remote Protocol, metodi `oxide.*`, aggancio della finestra al viewport, strumenti dell'editor nel mondo di gioco (camera, picking, gizmo). |
| `oxide_editor` | L'editor GPUI, con il dock di `gpui-component`. |
| `oxide_project` | Formato del progetto (`oxide.toml`), database degli asset con GUID e dipendenze, manifest dei processati. Né Bevy né GPUI. |
| `oxide_import` | Import degli asset (texture in KTX2 BCn con `ctt`, glTF riscritti verso i KTX2). Niente Bevy. Il packaging sta in `oxide_build` (Fase 4). |
| `oxide_cli` | Il comando `oxide`: `new`, `scan`, `import`, `assets`, `deps`, `pack`, `package`. |
| `oxide_build` | Packaging Windows (`package`) e binario `oxide-package`. Non dipende da Bevy. |
| `sandbox` | Gioco di prova. |
| `games/sponza` | Intel New Sponza in tre varianti (tasti 1/2/3): base, tende, 10k candele. Asset da un progetto Oxide esterno al repo (vedi `docs/asset-pipeline.md`). |
| `oxide_devloop` | Ciclo di sviluppo dei giochi: build, diagnostica strutturata, hot-restart; binario `oxide-dev`. Non dipende da Bevy. Vedi [docs/gameplay.md](docs/gameplay.md). |
| `templates/game` | Template di un nuovo gioco (`oxide-dev new`). |

Editor e gioco sono processi separati. L'editor passa al gioco il proprio HWND e una porta (`--oxide-parent-hwnd`, `--oxide-brp-port`). Il gioco rende la sua finestra figlia di quella dell'editor. L'editor poi comunica via BRP su `127.0.0.1` per posizione e visibilità del viewport e per leggere e modificare il mondo. Il gioco sta in un Job Object di Windows, quindi termina con l'editor anche se questo crasha. Il suo stdout e stderr finiscono nell'Output Log.

## L'editor

Il layout è a schede agganciabili, come in Unreal Engine:

- si trascina una scheda per riordinarla, spostarla in un altro gruppo o su un bordo (nuovo split);
- trascinata fuori dalla finestra diventa una finestra flottante; trascinata sopra un'altra finestra dell'editor ci si riaggancia (al centro come scheda, sui bordi come split);
- il layout di tutte le finestre si salva in `%APPDATA%\OxideEngine\editor_layout.json` e si ripristina all'avvio; **Window › Reset Layout** torna a quello predefinito, e il menu Window riapre i pannelli chiusi.

Pannelli: **Viewport** (Play/Pausa, modalità del gizmo, riavvio del gioco), **Outliner** (gerarchia `ChildOf`), **Details** (inspector generato dallo schema di reflection), **Output Log**.

L'interfaccia è in inglese, con supporto per altre lingue (`crates/oxide_editor/src/i18n.rs`: il testo inglese è la chiave, una lingua è una tabella JSON di traduzioni). Per ora non ci sono traduzioni. Il font è Roboto 3 (SIL OFL 1.1, in `crates/oxide_editor/assets/fonts`), incorporato nell'eseguibile. **Edit › Editor Preferences…** imposta dimensione del font (11–18 px), lingua e antialiasing del testo (scala di grigi, ClearType o quello di sistema), salvati in `%APPDATA%\OxideEngine\editor_settings.json`.

Il pulsante **Output Log** in fondo alla barra di stato apre il log come cassetto che sale dal basso, come il drawer della console di Unreal. Si chiude con un altro click, con Esc o cliccando fuori, e l'altezza si cambia trascinandone il bordo superiore. Il doppio click stacca il log in una finestra. Se l'Output Log è già nel layout, il pulsante lo porta in primo piano; "Dock in Layout" lo rimette sotto il viewport. Un pallino segnala avvisi o errori non ancora visti. Mentre il cassetto copre il viewport, il gioco si restringe alla parte scoperta.

Nel viewport, come in Unreal: click per selezionare, tasto destro tenuto + WASD/Q/E per volare (rotellina per la velocità, Shift per correre), W/E/R per spostare, ruotare, scalare col gizmo. Ctrl+Z/Ctrl+Y annullano e ripetono, Ctrl+S salva la scena, Ctrl+O la apre, Alt+P avvia o ferma la simulazione (nell'editor il gioco parte in pausa).

Le scene sono file `.scn.ron` (un `DynamicWorld` di Bevy). Solo il modulo `oxide_runtime::scene` conosce il formato.

GPUI su Windows non sa disegnare sopra una finestra nativa: durante un trascinamento di schede o con un menu aperto la finestra di gioco si nasconde e resta un segnaposto.

## Asset

Il design è in [docs/asset-pipeline.md](docs/asset-pipeline.md). In breve:

```powershell
cargo run --release -p oxide_cli -- new N:\OxideProjects\Prova
```

```powershell
cargo run --release -p oxide_cli -- import --project N:\OxideProjects\Prova
```

Le sorgenti vanno in `Content/`; `oxide import` scrive i processati in `.oxide/imported/`, `oxide pack` l'archivio `.oxpak` con le sole radici di `[package] roots` e le loro dipendenze, `oxide package` il gioco distribuito completo (eseguibile e archivio). Un gioco li legge aggiungendo `oxide_runtime::assets::ProjectAssetsPlugin` prima di `AssetPlugin`; l'esempio `sponza` di `oxide_runtime` lo mostra.

## Regole

- Bevy si dichiara solo in `[workspace.dependencies]` e lo usano solo `oxide_runtime`, `oxide_remote`, `oxide_physics` e (in futuro) `oxide_render`. L'editor non linka mai Bevy.
- GPUI lo usa solo `oxide_editor`, alla versione esatta richiesta da `gpui-component`.
- Una modifica incompatibile ai messaggi incrementa `PROTOCOL_VERSION`. Editor e gioco con versioni diverse si rifiutano di lavorare insieme.
- Il toolchain Rust è fissato in `rust-toolchain.toml`. `gpui-pre` 0.3.15 richiede almeno la 1.100.
