# Piano: CI, release e installer di OxideEngine

Stato: scritto il 2026-12-07 sul branch `dev`. **Il 2026-12-11 l'utente ha scelto una strada più
semplice**, descritta subito sotto; il resto del documento resta come riferimento (la CI dell'engine è
rimandata).

## Decisioni del 2026-12-11: release a mano, senza CI

- **Niente CI dell'engine** per ora: le release le fa Claude a mano su questa macchina, con la skill
  personale `oxide-release` (`~/.claude/skills/oxide-release`).
- **Versione**: `0.1.0` dal `Cargo.toml` più un numero di build `AAAAMMGGHH` passato alla compilazione
  (`OXIDE_BUILD`): l'editor mostra "Version 0.1.0 (build 2026121115)", `oxide --version` lo stesso.
  Tag `v0.1.0-build.2026121115`.
- **Build** da un worktree pulito di un commit di `dev` (`S:/oxide-release/src`), mai dalla cartella
  condivisa: `tools/release/stage.ps1` (build `dist`, cartella `bin\` + `Engine\`, prova dei template
  contro l'engine preparato, zip, simboli, setup).
- **Installer**: setup.exe con **Inno Setup** (non MSI), già dalla prima release:
  `tools/installer/oxide.iss`. La cartella delle build scelta nel setup finisce in
  `Engine\.cargo\config.toml` (`[build] build-dir`), che l'editor legge con `cargo metadata`.
- **Pubblicazione**: `tools/release/publish.ps1` carica i file nel Package Registry, crea tag e release
  con `glab`, poi rilancia la pipeline del sito.
- **Sito**: la sezione Download legge l'ultima release quando il sito viene generato
  (`scripts/fetch-release.mjs`, con il job token del progetto del sito, autorizzato in quello
  dell'engine) e serve setup e zip dal sito stesso, perché le release dell'engine sono private.
- **Dove stanno i download** (decisione dell'utente, riportata l'11 dicembre da un'altra sessione):
  - su **GitLab Pages**, non su Cloudflare R2 (lo spazio gratuito di R2 su quell'account è già finito);
  - si tiene online **un solo installer, l'ultimo**;
  - la pagina di download sarà il nuovo **sito di presentazione su oxideengine.com** (un progetto GitLab
    Pages a parte, in preparazione in un'altra sessione); la documentazione passa a **oxideengine.org**.
    La sezione Download preparata nel sito della documentazione (commit `dcb3cd7` in `web-docs`, non
    spinto) va quindi spostata nel progetto di oxideengine.com quando l'utente lo dirà. Quel sito è
    `altercode/oxideengine-site` (id 50, submodule `web-site/`): file statici in `public/`, nessuna
    build. La sua scheda di download (`public/main.js`) legge `/download/release.json` nella forma
    `{ "version", "build", "file", "size", "date" }` (vedi `web-site/README.md`) e punta a
    `/download/<file>`: la sua CI dovrà scaricare l'ultimo setup in `public/download/` e scrivere quel
    JSON.
  - limiti dell'istanza già alzati dall'utente: `max_pages_size` e `max_artifacts_size` a 2048 MB;
    gitlab.altercode.dev non passa da Cloudflare e nginx ha `client_max_body_size 0`, quindi gli upload
    non hanno altri tetti.

Tre lavori collegati:

1. **CI** su gitlab.altercode.dev: compila l'engine per Windows, lancia i test, produce gli artefatti.
2. **Release** 0.1.* piccole e frequenti, con bump della patch.
3. **Installer** per Windows: editor, CLI, sorgenti dell'engine per i giochi, template, dipendenze.

In fondo: le [decisioni da prendere](#decisioni-da-prendere) e
[cosa serve dall'utente](#cosa-serve-dallutente).

---

## 0. Cosa c'è oggi (verificato)

### GitLab

- Server GitLab **19.6.1-ee**, piano free. Progetto `altercode/oxideengine` (id 48), privato,
  default branch `main`, nessuna pipeline finora, timeout dei job **60 min** (impostazione del
  progetto), Releases e Package Registry abilitati.
- Submodule `web-docs` → `altercode/oxideengine-docs`, con `update = none`: la CI dell'engine non
  deve scaricarlo (`GIT_SUBMODULE_STRATEGY: none`).
- Runner registrati (entrambi *instance runner*, condivisi da tutti i progetti):

| id | Dove | Executor | Tag | Untagged | Note |
|---|---|---|---|---|---|
| 1 | server Linux **arm64** (Hetzner) | ? | `ongitlab` | no | timeout max 10 min. Inutile per noi. |
| 2 | **questa macchina** (XPOL555PC), servizio `gitlab-runner-altercode`, `B:\gitlab-runner-altercodegitlab` | **docker** (Docker Desktop, container **Linux**) | `xpol555pc` | **sì** | è quello del sito web-docs (`node:24-bookworm`, ~4 min a job) |

  Su questa macchina c'è anche il servizio `gitlab-runner` registrato su gitlab.com (non ci riguarda).

**Conseguenza:** oggi non esiste un runner capace di compilare per Windows MSVC. Il runner 2 esegue
container Linux, e prende anche i job senza tag: tutti i job dell'engine dovranno avere un tag
Windows, altrimenti finiscono in un container Linux e falliscono.

### Macchina

- Ryzen 9 5950X (16 core / 32 thread), 64 GB di RAM.
- Spazio libero oggi: **A: 23 GB, B: 10 GB, C: 23 GB, S: 25 GB, N: 54 GB, E: 186 GB**. A:, B:, S:
  sono SSD SATA, C: e N: SSD NVMe; **E: è un disco esterno USB (LaCie)**, non adatto alle build. Le
  build-dir arrivano a 150 GB: **lo spazio è il primo problema da risolvere**, prima della CI.
- Rust con rustup (toolchain fissato a **1.100.1** in `rust-toolchain.toml`, anche nel template dei
  giochi), Visual Studio Community 2022 (MSVC + Windows SDK, `rc.exe` per le icone), WiX 5 come
  dotnet tool. Inno Setup, NSIS e `signtool` non ci sono.

### Codice (cosa vincola il piano)

- Una sola versione per tutto: `[workspace.package] version = "0.1.0"` nel `Cargo.toml` radice, tutti
  i crate hanno `version.workspace = true`. Nessun tag git.
- Binari: `oxide_editor` (editor GPUI), `oxide` (crate `oxide_cli`), `oxide-dev` (`oxide_devloop`),
  `oxide-package` (`oxide_build`). Il profilo `dist` (LTO thin, 1 codegen unit, CRT statico) esiste
  già per il packaging dei giochi. Misure della fase 4: build `dist` a freddo ~24 min, incrementale
  ~8.5 min; un exe di gioco ~62 MiB, zip ~21 MiB, PDB ~300 MiB.
- Le risorse dell'editor (icone, font, brand) sono incorporate nell'exe con `include_bytes!`; l'icona
  dei progetti è la risorsa 2 dell'exe (`oxide_editor.exe,-2`).
- **I giochi si compilano contro i sorgenti dell'engine**: il `Cargo.toml` del template dipende da
  `oxide_runtime = { path = "<engine>/crates/oxide_runtime" }`, e copia il `Cargo.lock` dell'engine.
  La radice dell'engine si ricava da `oxide_devloop::template::engine_root_from_build()`, che usa
  `env!("CARGO_MANIFEST_DIR")`, cioè **il percorso in cui l'editor è stato compilato**. Un editor
  compilato in CI e installato altrove punterebbe a una cartella che non esiste: va cambiato (fase 0).
- La cartella di build condivisa dei giochi si sceglie già con la variabile `OXIDE_GAMES_BUILD_DIR`
  (`crates/oxide_devloop/src/cargo.rs`), altrimenti è la build-dir del workspace dell'engine.
- I file di progetto diventano `<Nome>.oxideprj` (lavoro in corso in un'altra sessione); l'editor
  registrerà da solo in HKCU l'associazione `.oxideprj` → editor.

---

## 1. CI su GitLab

### 1.1 Dove gira la build Windows: le opzioni

| Opzione | Pro | Contro |
|---|---|---|
| **A. Secondo runner su questa macchina, executor `shell` (PowerShell)** | Usa toolchain e MSVC già installati; build-dir **persistente** (le build incrementali costano minuti, non mezz'ore); GPU vera disponibile; zero costi | Condivide CPU, RAM e dischi con le sessioni di lavoro; serve disciplina sull'isolamento (utente, `CARGO_HOME`, build-dir propri) |
| B. Docker con container Windows | Ambiente pulito e riproducibile | Docker Desktop lavora in **una sola modalità per volta**: passare ai container Windows ferma la CI del sito (container Linux); immagini servercore + Build Tools da ~20 GB; niente GPU; niente build-dir persistente senza volumi; molto più lento |
| C. Cross-compilazione da Linux (`cargo-xwin`) sul runner Docker | Nessun nuovo runner | Non si possono **eseguire** i test; `rc.exe`, GPUI e i crate `windows` sono da verificare; complessità alta per un risultato parziale |
| D. Macchina Windows dedicata (VM o server in affitto) | Non disturba il lavoro | Costi mensili, setup e manutenzione; una VM cloud senza GPU non fa girare i test grafici |

**Raccomandazione: A.** È l'unica che dà build incrementali veloci senza costi. D resta l'evoluzione
se la CI dovesse disturbare troppo il lavoro quotidiano.

### 1.2 Il runner Windows (opzione A)

- Nuovo runner registrato **solo sul progetto** `altercode/oxideengine` (project runner, non instance
  runner), executor `shell` con `pwsh`, tag `windows-msvc`, `run_untagged = false`, `concurrent = 1`
  (due build Rust insieme esauriscono la memoria, vedi le note sulle build parallele).
- Servizio Windows separato (es. `gitlab-runner-oxide`) con config propria, che giri come **utente
  locale dedicato** (es. `oxide-ci`) e non come `LocalSystem` né come l'utente di lavoro:
  - rustup e cargo propri: `RUSTUP_HOME`/`CARGO_HOME` in `<disco CI>:\ci\rustup` e `\ci\cargo`, così
    la CI non tocca i toolchain e il registry dell'utente;
  - MSVC/Windows SDK: quelli di Visual Studio 2022 già installati (sono per macchina);
  - non può chiudere per errore i processi dell'utente.
- Cartelle persistenti sul disco della CI:
  - `builds_dir` del runner (il checkout) — piccolo;
  - `CARGO_BUILD_BUILD_DIR=<disco CI>:\ci\cargo-build\oxideengine` — **grande** (vedi 1.5);
  - `CARGO_TARGET_DIR` dentro la cartella di build del job (solo gli exe finali).
- Il percorso del checkout deve restare **stabile** (cargo usa percorsi assoluti nelle impronte):
  con `concurrent = 1` e un solo progetto lo è.
- **Test che aprono finestre o usano la GPU:** un servizio gira nella sessione 0, senza desktop. I test
  che creano finestre (GPUI, Bevy con `WinitPlugin`) falliranno o resteranno appesi. Due strade:
  marcarli `#[ignore]` (o dietro una feature `gpu-tests`) e farli girare in un job manuale; oppure far
  girare il runner nella sessione interattiva (`gitlab-runner run` in un'attività pianificata
  all'accesso) — più fragile. Raccomando la prima.
- **Precedenza al lavoro interattivo:** `-j8` nei job (metà dei thread), e la possibilità di mettere in
  pausa il runner (`glab api -X PUT runners/<id> -F paused=true`) nelle giornate di build pesanti.

### 1.3 Pipeline proposta

```
stages: [build, package, release]

build-test     push su dev, MR verso dev/main     cargo build + cargo nextest (o cargo test)
package        manuale su dev; automatico nel job di release     build dist + cartella + zip + installer
release        manuale su dev (vedi §2)          versione, upload pacchetti, release e tag
gpu-tests      manuale                           test #[ignore] che vogliono finestra/GPU
cleanup        schedule settimanale               pulizia della build-dir quando supera la soglia
```

Schizzo (da rifinire; **non è stato creato**):

```yaml
default:
  tags: [windows-msvc]          # mai sul runner Docker
  interruptible: true

variables:
  GIT_DEPTH: "50"
  GIT_SUBMODULE_STRATEGY: none  # web-docs non serve
  GIT_STRATEGY: fetch
  CARGO_INCREMENTAL: "0"
  CARGO_TERM_COLOR: always
  CARGO_BUILD_JOBS: "8"
  CARGO_BUILD_BUILD_DIR: "A:/ci/cargo-build/oxideengine"   # disco da decidere (D2)
  _LINK_: "-DEBUG:NONE"         # nei job di test: link più rapidi e build-dir più piccola

build-test:
  stage: build
  rules:
    - if: $CI_PIPELINE_SOURCE == "merge_request_event"
    - if: $CI_COMMIT_BRANCH == "dev"
  script:
    - cargo build --workspace --locked --all-targets
    - cargo nextest run --workspace --locked --profile ci   # report JUnit
  artifacts:
    when: always
    reports:
      junit: target/nextest/ci/junit.xml

package:
  stage: package
  rules:
    - if: $CI_COMMIT_BRANCH == "dev"
      when: manual
  variables:
    _LINK_: ""                  # i PDB servono per i crash report
  script:
    - ./tools/release/stage.ps1 -Version $env:OXIDE_VERSION      # build dist + cartella
    - iscc /DVersion=$env:OXIDE_VERSION tools/installer/oxide.iss
  artifacts:
    expire_in: 7 days
    paths: [dist/*.exe, dist/*.zip]
```

Scelte e motivi:

- **Un solo job per build e test**: con una build-dir persistente sullo stesso runner non c'è niente da
  passare fra job; separarli aggiungerebbe solo attese.
- **`cargo nextest`** al posto di `cargo test`: più veloce sul workspace grande, report JUnit che GitLab
  mostra nelle MR, retry dei test instabili. Va installato nel `CARGO_HOME` della CI (`cargo install
  cargo-nextest --locked`). In alternativa `cargo test` e niente report.
- **Niente `cache:` di GitLab per la build**: comprime e ricarica la cache a ogni job; con decine di GB
  sarebbe più lento di ricompilare. Con l'executor `shell` la persistenza la danno le cartelle sul
  disco. Il registry di cargo sta in `CARGO_HOME` (1–2 GB), anch'esso persistente.
- **Timeout del progetto da alzare** da 60 a 180 minuti: una build `dist` a freddo più i test non ci
  sta in un'ora.
- Clippy e `cargo fmt --check` come job separati, **non bloccanti** all'inizio (`allow_failure: true`):
  oggi non so se il codice li passa, e una CI rossa dal primo giorno si smette di guardarla.

### 1.4 Tempi realistici (stime su questa macchina, con `-j8`)

| Job | A freddo | Con build-dir calda |
|---|---|---|
| `build-test` (dev, tutto il workspace + test) | 35–50 min | 5–12 min (dipende da quali crate cambiano: toccare `oxide_runtime` ricompila quasi tutto il nostro codice, non Bevy) |
| `package` (`dist` di 4 binari, LTO thin) | 30–45 min | 10–20 min (il link LTO di ogni exe pesa minuti) |
| Inno Setup (compressione LZMA2) | 2–4 min | 2–4 min |
| Upload dei pacchetti (~150–300 MB) | 1–5 min | dipende dalla banda in uscita |
| **Release completa** | **~1 h 15** | **~20–30 min** |

Riferimenti misurati: `dist` di un gioco a freddo ~24 min e incrementale ~8.5 min (fase 4, macchina
condivisa); prima build Development di un gioco ~10 min e ~25 GB. Le cifre vanno confermate dalla
prima pipeline vera.

### 1.5 Spazio su disco della CI

- Build-dir dev+test: stimo 40–80 GB; più `dist`: altri 20–40 GB. Con la crescita nel tempo (artefatti
  vecchi mai cancellati da cargo) si arriva ai 150 GB già visti.
- Serve **un disco con almeno 200 GB liberi** dedicati. Oggi nessun SSD li ha; E: ne ha 186 ma è un
  disco esterno USB: le build sarebbero molto più lente e la CI dipenderebbe da un disco scollegabile.
- Job `cleanup` settimanale: se la build-dir supera la soglia (es. 150 GB) la svuota; la build dopo è a
  freddo. Alternativa più fine: `cargo sweep --time 14` (rimuove gli artefatti non usati da 14 giorni).
- Facoltativo (decisione dell'utente, è un'impostazione di sicurezza): esclusione di Windows Defender
  per la build-dir della CI; sulle build Rust su Windows fa risparmiare parecchio tempo.

---

## 2. Release 0.1.*

### 2.1 Cosa è una release

- Tag `v0.1.N` su un commit verde.
- Release GitLab con lo stesso nome, note di rilascio (changelog) e collegamenti ai pacchetti:
  - `OxideEngine-0.1.N-setup.exe` — l'installer;
  - `OxideEngine-0.1.N-win64.zip` — versione portatile (stessa cartella, senza installer);
  - `OxideEngine-0.1.N-symbols.zip` — PDB per simbolizzare i crash (uso interno).
- I file vanno nel **Generic Package Registry** del progetto
  (`/projects/48/packages/generic/OxideEngine/0.1.N/<file>`): restano anche dopo la scadenza degli
  artefatti dei job e la release li collega con `link_type: package`. Policy di pulizia: tenere le
  ultime ~20 versioni (i simboli magari più a lungo).

### 2.2 Chi fa il bump: le opzioni

| Opzione | Come | Pro | Contro |
|---|---|---|---|
| **A. Versione dal tag, nessun commit di bump** | Job manuale `release` su `dev`: calcola `0.1.(N+1)` dall'ultimo tag, compila con `OXIDE_VERSION=0.1.N+1` nell'ambiente, crea la release e **il tag sul commit della pipeline** (la Releases API crea il tag se manca) | Un clic; nessuna credenziale in più (basta il `CI_JOB_TOKEN`); nessun commit da tirare giù nella cartella condivisa | Il `Cargo.toml` resta a `0.1.0`: i binari devono leggere la versione da `option_env!("OXIDE_VERSION")` (con ripiego `0.1.0-dev`). Il changelog vive nelle release, non in un file |
| B. Job manuale che fa un commit di bump | Il job modifica `Cargo.toml`/`Cargo.lock`/`CHANGELOG.md`, committa, crea il tag e fa push | La versione nei sorgenti è sempre vera | Serve un **project access token** con `write_repository` come variabile CI; il push su `dev` obbliga tutte le sessioni a fare pull sulla cartella condivisa (dove ci sono modifiche non committate di altri) |
| C. Script locale `tools/release/bump.ps1` | Lanciato a mano (o da me su richiesta): bump, commit, tag, push | Nessuna logica nuova in CI | Si committa dalla cartella condivisa: `Cargo.lock` oggi è spesso modificato da altre sessioni (lo è anche adesso), il commit di bump rischia di portarsi dietro lavoro altrui |

**Raccomandazione: A.** È quella che rende davvero "piccole e frequenti" le release: un clic su una
pipeline verde di `dev`, nessun token, niente commit nella cartella condivisa. Per la serie 0.1 la
versione nel `Cargo.toml` non serve a nessuno (i crate non si pubblicano). Il salto a 0.2 si fa a mano
cambiando `0.1.0` → `0.2.0` nel `Cargo.toml` (la linea minor la decide il `Cargo.toml`, la patch il tag).

Dettagli dell'opzione A:

- Il job `release` ha `resource_group: release` (mai due release insieme) e regola
  `if: $CI_COMMIT_BRANCH == "dev"` + `when: manual`; parte solo se `build-test` è verde.
- La pipeline del tag appena creato non deve ricompilare tutto: le regole escludono
  `$CI_COMMIT_TAG`.
- Creazione della release: parola chiave `release:` di GitLab CI, che sul runner shell chiama
  `glab` o `release-cli` (uno dei due va installato nel PATH del runner). Upload dei pacchetti con
  `curl --header "JOB-TOKEN: $CI_JOB_TOKEN" --upload-file`.
- Versione nei binari: `OXIDE_VERSION` letta da `option_env!` in editor (About, titolo), CLI
  (`oxide --version`) e scritta nel `.oxideprj` come versione dell'engine che ha salvato il progetto.

### 2.3 Changelog

- I commit del repository sono in italiano e senza trailer `Changelog:`, quindi l'API changelog di
  GitLab non serve. Le note si generano dai soggetti dei commit:
  `git log --first-parent --no-merges vPRECEDENTE..HEAD --format="- %s"`, togliendo i `Merge ...`.
- Le note vanno nella descrizione della release; in più, una sezione "Note" che il job prende da una
  variabile `RELEASE_NOTES` facoltativa quando si lancia il job a mano (per due righe scritte da noi).
- Se un domani si vuole un `CHANGELOG.md` nel repository, lo si rigenera dalle release (API) con uno
  script: non serve committarlo a ogni release.

### 2.4 Da quale branch

Le sessioni non fanno mai merge in `main`. Due strade:

- **release da `dev`** (raccomandata per la 0.1): ogni commit verde di `dev` può diventare una release;
- release da `main`: l'utente fa il merge `dev` → `main` quando vuole rilasciare, e il job sta su
  `main`. Più controllo, release meno frequenti.

---

## 3. Installer per Windows

### 3.1 Cosa installa

```
<cartella di installazione>\            es. %LOCALAPPDATA%\Programs\OxideEngine
  bin\
    oxide_editor.exe                     icona incorporata (risorsa 1), icona dei progetti (risorsa 2)
    oxide.exe                            CLI
    oxide-dev.exe                        dev loop / hotpatch
    oxide-package.exe                    packaging dei giochi
  Engine\                                i sorgenti con cui si compilano i giochi
    Cargo.toml                           manifest del workspace generato per l'installazione (vedi sotto)
    Cargo.lock
    rust-toolchain.toml
    crates\oxide_runtime\ ...            solo i crate che servono a oxide_runtime (non editor, CLI, test)
    templates\<id>\                      i template dei progetti, copiati così come sono dal repository
                                         (blank, first_person, third_person, landscape, ...)
  Samples\                               facoltativo: gameplay_demo
  unins000.exe / .dat                    disinstallazione
```

Più: voce in **App installate** (con versione, editore, icona, dimensione), collegamenti nel menu Start
(OxideEngine Editor, Documentazione → oxideengine.altercode.dev), collegamento sul desktop facoltativo,
`bin\` nel PATH dell'utente facoltativo (per `oxide` da terminale).

Perché i sorgenti: i giochi sono crate Rust che dipendono da `oxide_runtime` per percorso. Senza
`Engine\` un progetto nuovo non compilerebbe. Il `Cargo.toml` radice del repository elenca membri che
nell'installazione non ci sono (`sandbox`, `games/*`, editor): lo script di staging genera un
manifest ridotto (stesse `[workspace.dependencies]` e profili, membri solo i crate copiati), e un test
in CI verifica che un progetto creato dal template compili contro la cartella `Engine\` preparata.

### 3.2 Prerequisiti nel codice (fase 0)

1. **Radice dell'engine a runtime**, non a compile time: `engine_root()` che prova nell'ordine
   `OXIDE_ENGINE_ROOT`, `<cartella dell'exe>\..\Engine` (installazione), poi `CARGO_MANIFEST_DIR`
   (sviluppo dal repository). I template stanno in `<engine>\templates\<id>\` e si leggono dal disco
   alla creazione del progetto: niente è incorporato negli eseguibili. **Fatto** (dicembre 2026):
   `oxide_devloop::template::engine_root()` ed `engine_templates()`.
2. **Versione** da `OXIDE_VERSION` (vedi §2.2).
3. **Cartella di build dei giochi** letta dalle preferenze dell'editor (impostata dall'installer),
   con `OXIDE_GAMES_BUILD_DIR` che resta come override. Oggi, senza variabile, si ricade sulla build-dir
   del workspace dell'engine: in un'installazione sarebbe dentro `Engine\`, cioè nel posto sbagliato.
4. **Associazione `.oxideprj`: una sola convenzione** fra editor e installer, così l'installer "prende
   in carico" quella dell'editor:
   - ProgID unico `OxideEngine.Project`, in `HKCU\Software\Classes`: `.oxideprj` → `OxideEngine.Project`,
     `DefaultIcon` = `"<bin>\oxide_editor.exe",-2`, `shell\open\command` =
     `"<bin>\oxide_editor.exe" "%1"`;
   - l'editor installato **non riscrive** l'associazione se esiste già e punta a un exe esistente;
     la scrive (o la ripara) solo se manca o punta a un exe sparito — è il caso dell'editor compilato
     dal repository;
   - l'installer la scrive sempre (se l'opzione è attiva) e alla disinstallazione la toglie **solo se
     punta ancora alla propria cartella**, così non rompe un editor di sviluppo registrato dopo.
5. **Test GPU/finestra** marcati, perché il job dei test giri da servizio (§1.2).

### 3.3 Pagine e opzioni durante l'installazione

1. Benvenuto e licenza (MIT OR Apache-2.0).
2. **Cartella di installazione**: default per utente `%LOCALAPPDATA%\Programs\OxideEngine`, senza
   permessi di amministratore. (In alternativa `C:\Program Files\OxideEngine` con UAC: vedi decisioni.)
3. **Cartella delle build**: la cartella in cui cargo mette i file intermedi dei giochi. La pagina
   mostra i dischi con lo spazio libero e propone quello con più spazio, avvisando sotto i 50 GB
   ("le build possono arrivare a 100–150 GB"). Default `<disco>:\OxideBuild`. Si salva nelle
   preferenze dell'editor (e si può cambiare dopo in Editor Preferences).
4. **Componenti**: editor e CLI (obbligatori), sorgenti dell'engine e template (obbligatori),
   progetto di esempio (facoltativo), associazione `.oxideprj` (attiva), `oxide` nel PATH (attiva),
   collegamento sul desktop (spento).
5. **Dipendenze** (pagina personalizzata, vedi 3.4).
6. Facoltativo, a fine installazione: **"Prepara le dipendenze"** — compila una volta il template nella
   cartella delle build, così il primo progetto non aspetta ~10 minuti di Bevy. Spento di default
   (costa ~25 GB e 10 minuti), con la stima scritta accanto.
7. Fine: "Avvia OxideEngine".

### 3.4 Controllo e installazione delle dipendenze

Servono **per compilare il codice dei giochi** (ogni progetto oggi è un crate Rust: il template ha
`src/main.rs`). Editor e CLI partono anche senza; l'editor però non può compilare né lanciare il gioco.

| Dipendenza | Come si controlla | Come si installa | Note |
|---|---|---|---|
| **rustup + toolchain 1.100.1** | `rustup.exe` nel PATH o in `%USERPROFILE%\.cargo\bin`; `rustup toolchain list` | Scarica `rustup-init.exe` da static.rust-lang.org (HTTPS, verifica SHA-256 dal `.sha256` pubblicato), poi `rustup-init -y --profile minimal --default-toolchain 1.100.1` | Se rustup c'è già: solo `rustup toolchain install 1.100.1 --profile minimal`. Non cambia il toolchain di default dell'utente |
| **MSVC (linker) + Windows SDK** | `vswhere.exe -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath` e presenza di un Windows 10/11 SDK (`Windows Kits\10\Lib\<ver>\um\x64\kernel32.lib`) | Scarica il bootstrapper di **Visual Studio Build Tools 2022** e lo lancia con `--passive --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended` | Chiede UAC, 6–8 GB, 10–20 minuti. La licenza dei Build Tools la accetta l'utente nel loro installer: non va resa silenziosa. Chi ha già Visual Studio con C++ salta il passo |
| `rc.exe` (icone degli exe dei giochi) | Arriva con il Windows SDK | — | Senza, i giochi si compilano lo stesso ma senza icona |
| `dx` (hotpatching, facoltativo) | `dx --version` | `cargo install dioxus-cli` | Non nell'installer della 0.1: lo propone l'editor quando serve |
| GPU con DX12/Vulkan | — | — | Non è compito dell'installer: l'editor dà un messaggio chiaro se manca |

La pagina mostra lo stato di ciascuna (✔ presente / ✖ mancante con dimensione e tempo stimati) e un
pulsante "Installa"; si può proseguire senza, con l'avviso che i giochi non si compileranno finché
mancano. L'editor ripete lo stesso controllo all'avvio (Project Browser) con un link per risolvere.

Più avanti (non nella 0.1): un **player precompilato** per i progetti senza codice Rust (solo contenuti
e script Tarsia) permetterebbe di non installare Rust e MSVC a chi non scrive codice, come i progetti
"solo Blueprint" di Unreal.

### 3.5 Aggiornamento

- Stesso `AppId` per tutte le versioni: la nuova installazione **sostituisce** la precedente nella
  stessa cartella (le release 0.1.* sono frequenti, tenerle tutte affiancate occuperebbe spazio e
  duplicherebbe la cache di build). Chiude l'editor se è aperto (Restart Manager), conserva
  preferenze e cartella delle build, rifiuta il downgrade.
- La cache di build resta valida: il percorso di `Engine\` non cambia, quindi dopo un aggiornamento
  si ricompilano i crate dell'engine cambiati, non Bevy (se `Cargo.lock` non cambia).
- Il `.oxideprj` registra la versione dell'engine; l'editor avvisa quando apre un progetto salvato da
  una versione più nuova.
- Fase successiva: **controllo aggiornamenti nell'editor** (Releases API, "È disponibile la 0.1.N").
  Richiede che le release siano scaricabili senza login (vedi decisioni) oppure un token.
- Versioni affiancate (come il launcher di Unreal) solo quando ci saranno progetti fermi a una
  versione: è il compito naturale di un futuro launcher.

### 3.6 Disinstallazione

- Toglie: `bin\`, `Engine\`, `Templates\`, `Samples\`, collegamenti, voce in App installate,
  `bin\` dal PATH, l'associazione `.oxideprj` (solo se punta ancora alla cartella di installazione,
  §3.2), le chiavi in `HKCU\Software\OxideEngine`.
- **Chiede** se cancellare la cartella delle build, mostrandone la dimensione (può essere 100+ GB).
- **Non tocca**: i progetti dell'utente, le preferenze dell'editor (casella "rimuovi anche le
  impostazioni"), rustup e il toolchain, Visual Studio Build Tools (possono servire ad altro: la pagina
  finale dice come rimuoverli a mano).

### 3.7 Strumenti a confronto

| | **Inno Setup 6** | WiX 5 (MSI + Burn) | NSIS 3 | Installer in Rust (su misura) |
|---|---|---|---|---|
| Installazione per utente, senza admin | Sì, nativa (`PrivilegesRequired=lowest`) | Possibile, con limiti noti degli MSI per utente | Sì | Sì |
| Pagine personalizzate (cartella build, dipendenze) | Pascal Script, semplice | Interfaccia MSI rigida; una UI vera richiede un Bootstrapper .NET/C++ | Sì, script poco leggibile | Totale libertà (anche GPUI, stesso stile dell'editor) |
| Download e lancio di rustup-init / Build Tools | Pagina di download integrata con verifica SHA-256 | Burn concatena i pacchetti (bene) | Plugin | Da scrivere |
| Associazioni file, PATH, `uninsdeletekey` | Integrati (`ChangesAssociations`) | Integrati | A mano | Da scrivere |
| Aggiornamento, chiusura app aperte, rollback | `AppId`, Restart Manager; rollback dei file | Il migliore (MajorUpgrade, transazioni) | Base | Da scrivere tutto |
| Uso in CI | `iscc.exe` da riga di comando | `wix build` (già installato qui) | `makensis` | `cargo build` |
| Costo di sviluppo | **Basso** | Alto | Medio | Molto alto |
| Distribuzione aziendale (Intune/GPO) | No (exe) | Sì (MSI) | No | No |

**Raccomandazione: Inno Setup 6** per la 0.1: fa già tutto quello che serve (per utente, pagine
personalizzate, dipendenze scaricate e verificate, associazioni, aggiornamento in place), si compila
in CI con un comando e lo script resta leggibile. WiX ha senso solo se servirà un MSI per ambienti
aziendali. Un programma in Rust ha senso più avanti come **launcher** (versioni affiancate,
aggiornamenti, notizie), non come primo installer: dovrebbe reimplementare rollback, disinstallazione
e registrazione in App installate.

### 3.8 Firma del codice

Senza firma, al primo avvio dell'installer Windows SmartScreen mostra "Windows ha protetto il PC"
("Ulteriori informazioni" → "Esegui comunque"), e Defender può essere più sospettoso con exe nuovi.

- **Nessuna firma** finché le release sono private: accettabile.
- **Azure Trusted Signing** (servizio a pagamento mensile, richiede la verifica dell'identità): firma
  da CI senza chiavette hardware.
- Certificato OV/EV tradizionale: costoso, chiave su token hardware, scomodo in CI.

---

## 4. Fasi

| Fase | Contenuto | Dipende da | Esito |
|---|---|---|---|
| **0. Prerequisiti nel codice** | `engine_root()` a runtime, `OXIDE_VERSION`, cartella build nelle preferenze, convenzione `.oxideprj` concordata con la sessione dei progetti, test GPU marcati | — | l'editor funziona fuori dal repository |
| **1. Runner e CI di build/test** | spazio su disco, utente `oxide-ci`, runner shell sul progetto, `.gitlab-ci.yml` con `build-test` su `dev` e MR, timeout a 180 min | decisioni D1–D3 | pipeline verde su `dev`, tempi misurati |
| **2. Staging e zip** | `tools/release/stage.ps1`: build `dist`, cartella `bin/ Engine/ Templates/`, manifest ridotto, test "un progetto dal template compila contro `Engine\`", zip portatile, zip dei simboli | 0, 1 | artefatto scaricabile dal job `package` |
| **3. Installer** | `tools/installer/oxide.iss`: pagine, dipendenze, associazione, PATH, aggiornamento, disinstallazione; prova su una macchina/VM pulita senza Rust né Visual Studio | 2 | `OxideEngine-0.1.N-setup.exe` |
| **4. Release** | job manuale `release`: versione dal tag, upload nel Package Registry, release con note e link | 3, decisioni D4–D6 | prima release `v0.1.1` |
| 5. Dopo | controllo aggiornamenti nell'editor, firma, player precompilato, launcher/versioni affiancate, cache condivisa (`sccache`) | — | — |

Stima del lavoro: fase 0 mezza giornata; fase 1 mezza giornata più la prima build; fase 2 mezza
giornata; fase 3 una giornata (incluse le prove su macchina pulita); fase 4 mezza giornata.

---

## 5. Rischi

- **Spazio su disco**: tutti i dischi veloci sono quasi pieni. Senza 200 GB dedicati la CI riempie un
  disco e fa fallire anche le build delle sessioni.
- **La CI rallenta il lavoro**: una build a freddo occupa CPU e 20–30 GB di RAM per mezz'ora;
  `concurrent = 1`, `-j8` e la pausa del runner mitigano, non eliminano.
- **Job finiti sul runner sbagliato**: il runner Docker accetta job senza tag. Ogni job dell'engine
  deve avere `tags: [windows-msvc]` (messo in `default:`).
- **Test che aprono finestre** in un servizio senza desktop: appesi fino al timeout se non marcati.
- **Sorgenti dell'engine nell'installazione**: il manifest ridotto può divergere dal repository; il
  test "progetto dal template contro `Engine\`" in CI è l'unica difesa.
- **Prima compilazione del gioco lenta** sulle macchine degli utenti (Bevy da zero, ~10 min e ~25 GB),
  e più lenta ancora su un portatile: va detto chiaramente (installer e editor).
- **Licenza dei Visual Studio Build Tools**: la accetta l'utente; per organizzazioni grandi richiede una
  licenza Visual Studio. Non va installata in modo silenzioso.
- **Release private**: chi installa deve avere un account GitLab; il controllo aggiornamenti
  nell'editor non funziona senza un canale pubblico o un token.
- **SmartScreen** senza firma.
- **Cartella condivisa**: il `Cargo.lock` locale è spesso modificato da altre sessioni; con l'opzione
  A delle release la CI lavora su un checkout pulito e non committa niente, quindi il problema non si
  presenta.

---

## Decisioni da prendere

| # | Decisione | Opzioni | Raccomandazione |
|---|---|---|---|
| D1 | Dove gira la build Windows | A runner shell su questa macchina · B container Windows · C cross-compilazione · D macchina dedicata | **A** |
| D2 | Disco per la CI (≥ 200 GB) | liberare spazio su A: (SSD da 2 TB, oggi 23 GB liberi) · un SSD nuovo · E: (USB esterno, sconsigliato) | **liberare ~200 GB su A:** o un SSD nuovo; **da scegliere dall'utente** |
| D3 | Utente del servizio runner | utente dedicato `oxide-ci` · l'utente di lavoro · `LocalSystem` | **utente dedicato** |
| D4 | Bump della versione | A versione dal tag, job manuale · B commit di bump in CI · C script locale | **A** |
| D5 | Branch delle release | `dev` · `main` (merge a mano dell'utente) | **`dev`** per la serie 0.1 |
| D6 | Chi può scaricare | release private (solo account GitLab) · pacchetti pubblici (progetto pubblico separato o link dal sito) | **private** ora; pubbliche quando servirà il controllo aggiornamenti |
| D7 | Strumento dell'installer | Inno Setup · WiX · NSIS · Rust | **Inno Setup** |
| D8 | Tipo di installazione | per utente senza admin (`%LOCALAPPDATA%\Programs`) · per macchina (`Program Files`, UAC) | **per utente** |
| D9 | Versioni affiancate | una installazione aggiornata in place · una cartella per versione | **in place** per la 0.1 |
| D10 | Firma del codice | nessuna · Azure Trusted Signing · certificato OV/EV | **nessuna** finché le release sono private |
| D11 | Test con finestra/GPU | job manuale separato · runner nella sessione interattiva | **job manuale** |
| D12 | Test runner | `cargo nextest` (report JUnit nelle MR) · `cargo test` | **nextest** |

## Cosa serve dall'utente

- **OK esplicito** per: registrare il nuovo runner, creare `.gitlab-ci.yml`, cambiare il timeout del
  progetto, creare tag e release. Niente di questo è stato fatto.
- **Spazio**: il disco della CI con almeno 200 GB liberi (D2).
- **Account Windows** per il runner (D3): crearlo richiede i privilegi di amministratore, e la password
  la sceglie e la inserisce l'utente nella configurazione del servizio.
- **Token di registrazione del runner**: con GitLab 19 si crea dall'interfaccia (Progetto → Settings →
  CI/CD → Runners → New project runner) o via API dall'account `xpol`; la registrazione sulla macchina
  la può fare l'utente o io con il suo ok.
- **Installazioni sulla macchina della CI**: Inno Setup 6, `glab` (o `release-cli`) e `cargo-nextest`
  nell'ambiente dell'utente del runner.
- Facoltativo: **esclusione di Defender** per la build-dir della CI (impostazione di sicurezza: la
  decide l'utente).
- Facoltativo: una **macchina o VM Windows pulita** (senza Rust né Visual Studio) per provare
  l'installer prima della prima release.
- Per la firma (D10), se e quando: account Azure e verifica dell'identità.
