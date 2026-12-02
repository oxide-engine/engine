# Gameplay in Rust: progetto, hot-restart, hotpatching

Un gioco Oxide è un crate Cargo con un binario che dipende da `oxide_runtime`.
Chi lo sviluppa scrive componenti e sistemi Bevy in Rust; l'orchestratore
(`oxide_devloop`) lo ricompila e lo riavvia a ogni salvataggio senza perdere lo
stato della scena.

## Creare un gioco

```powershell
.\target\debug\oxide-dev.exe new C:\giochi\demo
```

```powershell
.\target\debug\oxide-dev.exe run C:\giochi\demo
```

`new` copia `templates/game/` sostituendo i segnaposto `{{name}}`, `{{title}}`,
`{{oxide_runtime_path}}` (percorso assoluto di `crates/oxide_runtime`) e
`{{bevy_version}}`, e copia il `Cargo.lock` dell'engine così le versioni delle
dipendenze coincidono. Il `Cargo.toml` del gioco ha una tabella `[workspace]`
vuota: è un progetto a sé anche se creato dentro un altro workspace.

Il gioco dipende direttamente anche da `bevy`, alla stessa versione dell'engine:
i derive (`Component`, `Reflect`) cercano il crate `bevy` tra le dipendenze
dirette. Un test di `oxide_devloop` verifica che `template::BEVY_VERSION`
corrisponda a `[workspace.dependencies]`.

### Build condivisa tra i progetti

Quando l'editor o `oxide-dev` compilano un gioco che sta fuori dal workspace
dell'engine, usano la `build-dir` dell'engine (letta con `cargo metadata`) al
posto di quella del progetto. Stessi profili e stesso `Cargo.lock` vogliono dire
stesse unità di compilazione: Bevy e le altre dipendenze già compilate per
l'editor si riusano, e la prima build di un progetto nuovo compila solo il gioco.
L'eseguibile finisce comunque nel `target/` del progetto.

- `OXIDE_GAMES_BUILD_DIR` sceglie un'altra cartella condivisa.
- Se `CARGO_BUILD_BUILD_DIR` è già impostata, vince lei.
- I giochi in `games/*` sono nel workspace dell'engine e non cambiano.
- Due build nello stesso momento si aspettano a vicenda (lock di cargo).

## Convenzione per i componenti

```rust
#[derive(Component, Reflect, Default)]
#[reflect(Component, Default)]
pub struct Rotator {
    pub speed: f32,
}
```

- `Reflect` + `#[reflect(Component)]`: il tipo entra nel type registry da solo
  (feature `reflect_auto_register` di Bevy, attiva di default), compare in
  `registry.schema` via BRP, e quindi nell'inspector dell'editor; si legge e si
  modifica con `world.get_components` e `world.mutate_components`.
- `#[reflect(Default)]` (facoltativo) permette all'editor di aggiungere il
  componente a un'entità.
- Un `Name` sull'entità le dà un'identità stabile per l'hot-restart.

## Hot-restart (livello 1, funziona sempre)

Ciclo di `oxide-dev run` (libreria: `oxide_devloop::DevSession::cycle`):

1. a ogni salvataggio in `src/`, `Cargo.toml` o `build.rs` parte
   `cargo build --message-format=json`. **Il gioco vecchio resta attivo durante
   la build**: si esegue sempre una copia dell'eseguibile
   (`target/oxide-dev/run/<nome>-<ms>.exe`), perché su Windows un `.exe` in
   esecuzione non si può sovrascrivere;
2. se la build fallisce, la diagnostica arriva strutturata (vedi sotto) e il
   gioco vecchio continua a girare;
3. se riesce: `oxide.snapshot` via BRP, salvato in `target/oxide-dev/snapshot.json`;
4. il processo vecchio viene terminato e il nuovo avviato con
   `OXIDE_RESTORE_SNAPSHOT=<file>`;
5. il runtime riapplica lo snapshot in `PostStartup`, cioè dopo che i sistemi
   `Startup` del codice nuovo hanno creato il mondo e prima del primo frame:
   nessun salto visibile;
6. il gioco è "attivo" quando risponde a `oxide.hello`; l'orchestratore legge
   l'esito con `oxide.restore.report`.

### Cosa si preserva

- Le entità con un `Name`. L'identità è (nome, ordine tra omonimi in ordine di
  creazione).
- Di quelle entità, i componenti reflect serializzabili di gameplay: tutti i
  tipi del gioco (type path fuori da `bevy*`, `oxide_*`, `core`, `alloc`, `std`),
  più `Transform` e `Visibility`.
- Le risorse reflect serializzabili del gioco.
- Il criterio si cambia con la risorsa `HotRestartPolicy`
  (`include::<T>()`, `exclude::<T>()`).

### Cosa non si preserva

- Componenti e risorse senza `Reflect`, o con campi non serializzabili (vengono
  saltati con un warning).
- Gli asset caricati o creati a runtime (mesh, materiali, texture, audio): li
  ricrea il codice. Gli `Handle` non sono serializzabili.
- Lo stato interno dell'engine: finestra (anche la posizione, in modalità
  finestra libera), camera, rendering, input, tempo.
- Entità spawnate a runtime senza `Name`, ed entità che il codice nuovo non crea
  più (elencate in `RestoreReport::missing_entities`).
- I riferimenti a `Entity` dentro i componenti: gli id cambiano tra processi.
- Le risorse che il codice nuovo non inizializza più.

Un valore impostato dal codice allo spawn (per esempio `Rotator { speed: 1.0 }`
in `Startup`) viene sovrascritto da quello dello snapshot: lo stato vince sul
codice. Per vedere un nuovo valore iniziale si cambia il sistema, si esclude il
tipo dalla policy o si lancia `oxide-dev run --no-restore`.

## Diagnostica strutturata

`oxide_devloop::Diagnostic` (serializzabile): `level` (`error`, `warning`,
`note`, `help`, `ice`), `message`, `code` (`E0308`), `location` (file assoluto,
riga, colonna, fine, etichetta dello span primario), `children` (note e
suggerimenti), `rendered` (il testo di rustc), `package`. Il terminale la stampa
come `file:riga:colonna: error[E0308]: messaggio`; `oxide-dev build --json`
emette un oggetto JSON per riga.

## Hotpatching (livello 2)

Bevy 0.20.1 ha la feature `hotpatching` (`bevy_app/hotpatching` +
`bevy_ecs/hotpatching`) che usa `subsecond`/`dioxus-devtools` 0.7: con la
feature attiva `DefaultPlugins` aggiunge `HotPatchPlugin`, ogni sistema e
observer passa per `subsecond::HotFn`, e quando arriva una patch il codice nuovo
dei sistemi gira al frame successivo senza riavvio e senza perdere nulla.

OxideEngine la espone come feature: `oxide_runtime/hotpatching`, inoltrata dal
template come feature `hotpatching` del gioco.

### Stato su Windows (verificato il 2026-12-01)

**Non funziona oggi con il nostro setup.** Prova fatta con `dioxus-cli` 0.7.11
(la serie compatibile con `dioxus-devtools`/`subsecond` 0.7 usata da Bevy
0.20.1), Rust 1.100.1, sul gioco del template:

```powershell
dx serve --hot-patch --features hotpatching
```

```powershell
dx build --fat-binary --features hotpatching
```

Entrambi falliscono con `ERROR Build failed: Missing rustc capture`. Causa:
dx cattura gli argomenti di rustc del crate del gioco facendo da
`RUSTC_WORKSPACE_WRAPPER`, e li cerca in `argv`. Con Cargo 1.100 e il layout
per-crate della build-dir, la riga di comando di rustc per un gioco Bevy ha
circa 420 `-L dependency=...\build\<crate>\<hash>\out` (60-64 kB): oltre il
limite di 32 K caratteri di Windows, quindi cargo la passa come `@argfile`.
Il wrapper di dx 0.7.11 non espande `@argfile`, non trova `--crate-name` e non
salva nulla. Verificato con un wrapper di prova: argv = `[wrapper, rustc,
@C:\...\cargo-argfile.XXXX]`. Succede sia con la build-dir su un altro disco
sia con build-dir = target-dir.

Cosa servirebbe, in ordine di costo:

1. **Correggere dx**: far espandere al wrapper (`rustcwrapper.rs`, `run_rustc`)
   gli argomenti `@file` prima di cercare `--crate-name`. Sono poche righe; si
   può proporre upstream o installare una build di `dioxus-cli` con la patch.
2. Poi, per l'editor, non usare `dx serve`: lancia lui il processo e non ci
   lascerebbe gestire l'HWND padre, il Job Object, la porta BRP e la copia
   dell'eseguibile. La strada pulita è guidare dx dall'orchestratore:
   - avvio: `dx build --fat-binary --json-output` (artefatti e argomenti di link);
   - nel runtime, dietro `hotpatching`: un metodo BRP `oxide.hotpatch.info`
     che restituisce `subsecond::aslr_reference()` e il pid, e un metodo
     `oxide.hotpatch.apply` che riceve la `JumpTable` e chiama
     `subsecond::apply_patch`. Il `HotPatchPlugin` di Bevy invoca già gli handler
     e marca `HotPatchChanges`;
   - a ogni salvataggio: `dx tools hotpatch --aslr-reference <addr>` con gli
     artefatti in stdin, poi `oxide.hotpatch.apply`. Se il cambiamento non è
     patchabile (vedi sotto) o la patch fallisce, si ricade sull'hot-restart.
3. Limiti di subsecond da tenere presenti anche quando funzionerà: si patcha
   solo il crate "tip" (il gioco, non `oxide_runtime` né altre dipendenze); i
   cambi di layout di componenti e risorse, nuovi tipi registrati, `Startup` e
   la costruzione dell'`App` richiedono comunque un riavvio. L'hot-restart resta
   il livello che funziona sempre.

Oggi la feature `hotpatching` compila e viene inoltrata a Bevy (il gioco con
`--features hotpatching` gira normalmente), ma senza dx funzionante non applica
patch.

## Tempi misurati

Gioco dal template (`Rotator` su un cubo), Ryzen 9 5950X, Windows 11, build
incrementale dopo la modifica di una riga in `src/rotator.rs`, con altre build
pesanti in corso sulla stessa macchina (carico CPU 60-90%):

| Fase | Tempo |
|---|---|
| Build incrementale (`cargo build`) | 21-46 s |
| Snapshot via BRP (7 entità, 1,4 kB) | 8-74 ms |
| Riavvio fino alla prima risposta BRP, stato già ripristinato | 2,5-5,2 s |
| **Dal salvataggio al gioco di nuovo attivo** | **24-55 s** |
| Prima build a freddo (Bevy compreso) | 558 s |

Quasi tutto il ciclo è la compilazione del crate del gioco: monomorfizzazione
e codegen dei generici di Bevy usati dai sistemi. Il link pesa poco: con
`/DEBUG:NONE` la build scende solo da ~23 a ~18 s. Leve possibili, da misurare
su una macchina scarica: `bevy/dynamic_linking`, `rust-lld`, debuginfo ridotta
per le dipendenze (`[profile.dev.package."*"] debug = "line-tables-only"`, oggi
il PDB del gioco pesa 1,3 GB), backend Cranelift per il crate del gioco.

## Cosa serve all'editor

`oxide_devloop` è pensato per essere usato dall'editor così com'è:

- `Project::open(dir, target_dir)` e `DevSession::new(project, options, sink)`
  con `SessionOptions { parent_hwnd: Some(hwnd), capture_output: true, .. }`:
  il gioco nasce già agganciato al viewport e i suoi log arrivano come
  `DevEvent::GameLog`.
- `DevSession::cycle()` è bloccante: va chiamato da un thread di background
  (come il client BRP dell'editor). Gli eventi (`DevEvent`) arrivano dal sink,
  anche da altri thread: l'editor li inoltra alla UI.
- Dopo ogni riavvio **la porta BRP cambia** (`DevEvent::GameStarted { brp_port }`,
  `DevSession::game_port()`): l'editor deve ricreare il suo `BrpClient`,
  rimandare i bounds del viewport (`oxide.viewport.set_bounds`) e ricaricare
  l'outliner. L'HWND della nuova finestra di gioco cambia anche lui.
- La console cliccabile usa `DevEvent::Build(BuildEvent::Diagnostic(d))`:
  `d.location` ha file assoluto, riga e colonna (1-based).
- Il watcher (`watch::SourceWatcher`) è separato dalla sessione: l'editor può
  usarlo, oppure far partire `cycle()` da un comando "Ricompila".
- Lo spawn del processo e il Job Object sono duplicati rispetto a
  `oxide_editor/src/game_process.rs`: al merge conviene che l'editor usi
  `oxide_devloop::process::GameProcess` (che in più copia l'eseguibile, così la
  build non è bloccata dal gioco in esecuzione).
- La CLI (`oxide_cli` della Fase 2) può esporre `oxide new` e `oxide dev`
  delegando a `template::instantiate` e a `DevSession`, come fa `oxide-dev`.
