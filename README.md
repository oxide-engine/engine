# OxideEngine

Game engine in Rust: runtime su [Bevy](https://bevy.org) 0.20, editor su GPUI (`gpui-pre` 0.3.15, la revisione usata da `gpui-component` 0.12). Solo Windows.

## Avvio

```powershell
cargo build --workspace
```

```powershell
.\target\debug\oxide_editor.exe
```

L'editor si apre sul **Project Browser** (progetti recenti, Open Project, New Project). Scelto un progetto, compare la splash con l'avanzamento (compilazione del gioco, import degli asset, avvio) e poi l'editor con il gioco nel pannello viewport. Si può saltare il browser:

```powershell
.\target\debug\oxide_editor.exe --project N:\OxideProjects\Sponza
```

Con `--game <exe>` (o l'eseguibile come primo argomento) l'editor lancia quel gioco senza compilare, come prima; insieme a `--project` usa quell'eseguibile per il progetto. La splash si disattiva in Edit › Editor Preferences › Startup oppure, per un solo avvio, con `--nosplash` (anche `oxide editor launch --nosplash`). Logo, icone e animazioni del marchio sono in [`docs/brand`](docs/brand/README.md). Il gioco parte anche da solo, in una finestra normale:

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
| `oxide_project` | Formato del progetto (`<Nome>.oxideprj`, TOML), database degli asset con GUID e dipendenze, manifest dei processati. Né Bevy né GPUI. |
| `oxide_import` | Import degli asset (texture in KTX2 BCn con `ctt`, glTF riscritti verso i KTX2). Niente Bevy. Il packaging sta in `oxide_build` (Fase 4). |
| `oxide_cli` | Il comando `oxide`: `new`, `scan`, `import`, `assets`, `deps`, `pack`, `package`. |
| `oxide_build` | Packaging Windows (`package`) e binario `oxide-package`. Non dipende da Bevy. |
| `sandbox` | Gioco di prova. |
| `games/sponza` | Intel New Sponza in tre varianti (tasti 1/2/3): base, tende, 10k candele. Asset da un progetto Oxide esterno al repo (vedi `docs/asset-pipeline.md`). |
| `oxide_devloop` | Ciclo di sviluppo dei giochi: build, diagnostica strutturata, hot-restart; binario `oxide-dev`. Non dipende da Bevy. Vedi [docs/gameplay.md](docs/gameplay.md). |
| `templates/<id>` | Project templates, read from disk when a project is created: `blank` (the default), `first_person`, `third_person`, `landscape`, `live`. Adding a template is adding a folder. See [docs/gameplay.md](docs/gameplay.md). |

Editor e gioco sono processi separati. L'editor passa al gioco il proprio HWND e una porta (`--oxide-parent-hwnd`, `--oxide-brp-port`). Il gioco rende la sua finestra figlia di quella dell'editor. L'editor poi comunica via BRP su `127.0.0.1` per posizione e visibilità del viewport e per leggere e modificare il mondo. Il gioco sta in un Job Object di Windows, quindi termina con l'editor anche se questo crasha. Il suo stdout e stderr finiscono nell'Output Log.

## L'editor

Il layout è a schede agganciabili, come in Unreal Engine:

- si trascina una scheda per riordinarla, spostarla in un altro gruppo o su un bordo (nuovo split);
- trascinata fuori dalla finestra diventa una finestra flottante; trascinata sopra un'altra finestra dell'editor ci si riaggancia (al centro come scheda, sui bordi come split);
- il layout di tutte le finestre si salva in `%APPDATA%\OxideEngine\editor_layout.json` (o nella cartella di `OXIDE_EDITOR_CONFIG_DIR`, utile per gli editor di prova) e si ripristina all'avvio; **Window › Reset Layout** torna a quello predefinito, e il menu Window riapre i pannelli chiusi.

Pannelli:

- **Viewport**: Play-In-Editor, modalità del gizmo, snap, modi di vista, statistiche, riavvio del gioco (con un progetto, ricompila);
- **Outliner**: gerarchia `ChildOf`, ricerca, trascinamento per cambiare genitore, rinomina;
- **Details**: inspector generato dallo schema di reflection, Add/Remove Component;
- **Output Log**;
- **Content Browser**: cartelle di `Content`, griglia con miniature, ricerca e filtro per tipo; un glTF trascinato nel viewport entra nella scena, con annulla;
  con un testo o un filtro per tipo la vista mostra i risultati di tutte le sottocartelle, con una barra "Filtering: … · N of M · Clear". Click singolo seleziona (un suono parte in anteprima), doppio click apre l'asset in un **documento**; una scena (`.scn.ron` nel Content) con il doppio click si apre nel livello, con conferma se ci sono modifiche non salvate;
- **Import Settings**: compressione delle texture, clustering delle luci dei glTF, impostazioni del progetto, Reimport.

Una modifica in `Content/` reimporta da sola e il gioco ricarica gli asset cambiati (hot reload), segnalato nell'Output Log. I dettagli sono in [docs/asset-pipeline.md](docs/asset-pipeline.md#8-leditor-e-il-database).

L'interfaccia è in inglese, con supporto per altre lingue (`crates/oxide_editor/src/i18n.rs`: il testo inglese è la chiave, una lingua è una tabella JSON di traduzioni). Per ora non ci sono traduzioni. Il font è Roboto 3 (SIL OFL 1.1, in `crates/oxide_editor/assets/fonts`), incorporato nell'eseguibile. **Edit › Editor Preferences…** imposta dimensione del font (11–18 px), lingua e antialiasing del testo (scala di grigi, ClearType o quello di sistema), salvati in `%APPDATA%\OxideEngine\editor_settings.json`.

Il pulsante **Output Log** in fondo alla barra di stato apre il log come cassetto che sale dal basso, come il drawer della console di Unreal. Si chiude con un altro click, con Esc o cliccando fuori, e l'altezza si cambia trascinandone il bordo superiore. Il doppio click stacca il log in una finestra. Se l'Output Log è già nel layout, il pulsante lo porta in primo piano; "Dock in Layout" lo rimette sotto il viewport. Un pallino segnala avvisi o errori non ancora visti. Il cassetto scorre sopra il viewport: il gioco tiene la sua dimensione e viene solo ritagliato (`SetWindowRgn`) dove c'è il cassetto. In alto a sinistra si sceglie il log da guardare, **Editor** o **Package**: il secondo ha tutto l'output di File › Package Project, con una riga evidente all'inizio e una alla fine. Aprendo un progetto, il log dell'editor mette una riga di separazione con il suo nome.

**Avvisi**: gli esiti che non si vedrebbero altrove (salvataggio, compilazione o import non riusciti, il packaging) compaiono in basso a destra, anche sopra il gioco. Si chiudono con la ✕ e restano nella **campanellina** accanto a Output Log, dove si ritrova anche un'attività ancora in corso. Dal codice: `Toast::error(titolo).text(…).show_log().show(cx)` (`crates/oxide_editor/src/toasts.rs`); dalla CLI `toast.list`, `toast.show`, `toast.dismiss` e `toast.action`.

Nel viewport, come in Unreal: click per selezionare (Ctrl+click aggiunge o toglie), tasto destro tenuto + WASD/Q/E per volare (rotellina per la velocità, Shift per correre), W/E/R per spostare, ruotare, scalare col gizmo (anche con il focus su Outliner o Details, ma non mentre si scrive in un campo), che agisce su tutte le entità selezionate. La barra del viewport accende lo snap di spostamento, rotazione e scala (la freccia cambia passo) e passa fra Lit, Unlit e Wireframe; a destra mostra FPS, tempo di frame ed entità. La griglia è disegnata dal gioco, solo nell'editor. Un click nel viewport gli dà il focus della tastiera (la finestra del gioco è di un altro processo). I menu dell'editor si aprono sopra il gioco, che resta visibile attorno (la sua finestra viene ritagliata dove c'è il menu); si nasconde solo con la palette dei comandi o trascinando un pannello.

Il menu **Help** ha "Keyboard Shortcuts" (F1: tutte le scorciatoie in vigore, per area, lette dalla stessa tabella che si personalizza nelle preferenze) e "About OxideEngine" (marchio, versione, versioni di Bevy e GPUI, crediti).

**Documenti**, come in Unreal: la riga sotto i menu ha una scheda per la scena (il level editor) e una per ogni documento aperto. Un editor di asset (doppio click nel Content Browser) ha il suo dock, Preview e Details, con il layout ricordato per tipo di asset. Uno strumento (Output Log, Content Browser, Audio Mixer…) diventa un documento trascinando la sua scheda sulla barra o con "Open as Document" dal menu della scheda; chiudendolo torna nel dock della scena. Le schede si riordinano trascinandole, ⧉ le stacca in una finestra propria (che ha "Attach to Editor" per riagganciarle) e ✕ le chiude. Il gioco resta nel documento della scena: passando a un altro documento si nasconde. Dalla CLI: `document.list`, `document.open`, `document.close`, `document.focus`, `document.detach`, `document.attach`, `document.move`.

In Details i campi numerici si trascinano come in Unreal: click, tieni premuto e muovi a destra o a sinistra (Shift passo fine, Ctrl grosso), una sola voce di annulla per trascinamento; un click senza trascinare apre la modifica testuale. L'Outliner ha le linee guida dell'albero e un'icona per tipo di entità; le icone dell'editor sono in `crates/oxide_editor/assets/icons` (registro in `src/icons.rs`) e si rigenerano con VectorCraft da `docs/brand/icons/build.ps1`. 

Il livello c'è sempre. Il gioco vive in un processo suo, ma chi usa l'editor non lo deve sapere: se si chiude per un errore riparte da solo con la scena com'era (modifiche non salvate, selezione e annulla compresi); mentre il codice compila si continua a lavorare, e un errore di compilazione lascia il livello di prima. Dopo tre errori in novanta secondi ci si ferma e si mostra il motivo. Una copia della scena sta in `.oxide/recovery/`: se a chiudersi male è l'editor, alla riapertura la propone.

**Play-In-Editor**: Play salva la scena in memoria e fa partire la simulazione; il viewport prende un bordo verde e il badge PLAYING. Pause ferma e riprende, Stop rimette la scena com'era prima di Play. Durante il Play si vede il gioco dalle sue camere, senza gizmo né selezione nel viewport.

Editing, tutto annullabile:

- **Add** (menu in alto e tasto destro nell'Outliner): entità vuota, cubo, sfera, piano, cilindro, capsula, luce direzionale, puntiforme e spot, camera; nascono davanti alla camera dell'editor;
- **Duplicate** (Ctrl+D), **Delete** (Canc), **Copy/Paste** (Ctrl+C/V), con tutta la gerarchia;
- nell'Outliner Ctrl+click e Shift+click per la selezione multipla, F2 o doppio click per rinominare, trascinare un'entità su un'altra per cambiarle il genitore (sullo spazio vuoto torna alla radice);
- **+ Add Component** in Details cerca fra i tipi dello schema che hanno un valore di default; la ✕ su un componente lo toglie.

**Ctrl+P** apre la palette dei comandi. Le scorciatoie si cambiano in **Edit › Editor Preferences… › Keyboard Shortcuts** e si salvano nelle impostazioni. Quelle predefinite sono:
- Ctrl+Z/Ctrl+Y annullano e ripetono;
- Ctrl+S salva la scena, Ctrl+O la apre, Ctrl+N ne crea una nuova;
- F inquadra la selezione;
- Alt+P avvia il Play, Shift+Esc lo ferma;
- Alt+4/3/2 scelgono Lit, Unlit e Wireframe;
- Ctrl+Spazio apre l'Output Log.

Ogni azione è disponibile anche da `oxide editor` (`oxide editor command.list` le elenca).

Le scene sono file `.scn.ron` (un `DynamicWorld` di Bevy). Solo il modulo `oxide_runtime::scene` conosce il formato.

GPUI su Windows non sa disegnare sopra una finestra nativa: la finestra di gioco viene ritagliata dove l'editor disegna qualcosa sopra il viewport (menu, sottomenu, avvisi). Nessuno deve dichiararlo: a ogni disegno si guarda dove il viewport non è in cima, quindi basta che l'elemento usi `occlude()` (`workspace/overlays.rs`). Si nasconde del tutto solo con la palette dei comandi o trascinando un pannello.

## Asset

Il design è in [docs/asset-pipeline.md](docs/asset-pipeline.md). In breve:

```powershell
cargo run --release -p oxide_cli -- new N:\OxideProjects\Prova
```

`oxide new` creates the game crate from a project template plus `<Name>.oxideprj` and `Content/` with the template's level (`--template blank|first_person|third_person|landscape|live`, Blank by default; `oxide templates` lists them; `--no-game` makes only the asset project). The editor's Project Browser offers the same templates as cards.

```powershell
cargo run --release -p oxide_cli -- import --project N:\OxideProjects\Prova
```

Le sorgenti vanno in `Content/`; `oxide import` scrive i processati in `.oxide/imported/`, `oxide pack` l'archivio `.oxpak` con le sole radici di `[package] roots` e le loro dipendenze, `oxide package` il gioco distribuito completo (eseguibile e archivio). `OxidePlugins` aggiunge da solo `oxide_runtime::assets::ProjectAssetsPlugin` quando il progetto è indicato (`OXIDE_PROJECT`, che l'editor imposta, `--oxide-project`, `--oxide-pack` o l'archivio accanto all'eseguibile); un gioco può anche aggiungerlo a mano prima di `AssetPlugin`, come fa `games/sponza`.

## Materiali a grafo

I materiali si disegnano come grafi di nodi (`.oxmat`), con funzioni riusabili (`.oxmatfn`) e istanze (`.oxmatinst`): **Create** nel Content Browser, doppio click per aprire l'editor a nodi, trascinamento sul viewport o sulla riga Material del Details per assegnarli. Il gioco compila il grafo in uno shader WESL agganciato alle passate di `StandardMaterial` (deferred, ombre, Patina) e lo ricarica a caldo. Dettagli, libreria dei nodi, control API e CLI (`oxide material …`) in [docs/material-graph.md](docs/material-graph.md).

## Prossimi passi

Le cose decise e non ancora cominciate sono in [docs/roadmap.md](docs/roadmap.md); la specifica di Tarsia, il linguaggio di gameplay (`.ox`), è in [docs/tarsia.md](docs/tarsia.md).

## Regole

- Bevy si dichiara solo in `[workspace.dependencies]` e lo usano solo `oxide_runtime`, `oxide_remote`, `oxide_physics` e (in futuro) `oxide_render`. L'editor non linka mai Bevy.
- GPUI lo usa solo `oxide_editor`, alla versione esatta richiesta da `gpui-component`.
- Una modifica incompatibile ai messaggi incrementa `PROTOCOL_VERSION`. Editor e gioco con versioni diverse si rifiutano di lavorare insieme.
- Il toolchain Rust è fissato in `rust-toolchain.toml`. `gpui-pre` 0.3.15 richiede almeno la 1.100.

## License

OxideEngine is licensed under either of

- the MIT license ([LICENSE-MIT](LICENSE-MIT)), or
- the Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE)),

at your option. Games made with OxideEngine belong to their authors: the license of the engine places no condition on them beyond keeping the notices of the engine and of its dependencies, which `oxide-package` writes to `THIRD_PARTY_LICENSES.txt`.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in OxideEngine by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
