# Plan: CI, release and installer for OxideEngine

Status: written on 2026-12-07 on the `dev` branch. **On 2026-12-11 the user chose a simpler route**,
described right below; the rest of the document stays as a reference (the engine CI is postponed).

## Decisions of 2026-12-11: manual releases, no CI

- **No engine CI** for now: Claude makes the releases by hand on this machine, with the personal skill
  `oxide-release` (`~/.claude/skills/oxide-release`).
- **Version**: `0.1.0` from `Cargo.toml` plus a build number `YYYYMMDDHH` passed to the compilation
  (`OXIDE_BUILD`): the editor shows "Version 0.1.0 (build 2026121115)", and `oxide --version` shows the
  same. Tag `v0.1.0-build.2026121115`.
- **Build** from a clean worktree of a `dev` commit (`S:/oxide-release/src`), never from the shared
  folder: `tools/release/stage.ps1` (`dist` build, `bin\` + `Engine\` folder, template test against the
  staged engine, zip, symbols, setup).
- **Installer**: setup.exe with **Inno Setup** (not MSI), from the first release:
  `tools/installer/oxide.iss`. The build folder chosen in the setup ends up in
  `Engine\.cargo\config.toml` (`[build] build-dir`), which the editor reads with `cargo metadata`.
- **Publishing**: `tools/release/publish.ps1` uploads the files to the Package Registry, creates the tag
  and the release with `glab`, then puts the setup on the download server (below).
- **Download** (user decision of 17 December, replacing the GitLab Pages route of 11 December): on
  **Cloudflare R2**, bucket `oxideengine`, public through **https://download.oxideengine.com** (custom
  domain of the bucket). `tools/release/upload-download.ps1` (run by `publish.ps1`) puts the setup in
  `editor/` and then `editor/release.json` (`{ "version", "build", "file", "size", "sha256", "date" }`),
  and keeps **the latest installer and the two before it**. The download card of oxideengine.com
  (`public/main.js` of `altercode/oxideengine-site`) and the editor's update check read that file; the
  bucket's CORS policy allows `oxideengine.com` and `www.oxideengine.com`. The keys (an R2 API token
  with object read and write on the bucket) are in `.env` at the root of the repository, never committed:
  `R2_ACCESS_KEY_ID`, `R2_SECRET_ACCESS_KEY`, `R2_URL` (S3 endpoint). The Blender add-on works the same
  way from its own CI, in `blender/`. The portable zip and the symbols stay only in the private package
  registry of GitLab. Two redirect rules of the `oxideengine.com` zone (302) keep the old addresses
  working, so editors up to build 2026121722, which read `oxideengine.com/download/release.json`, still
  find their update: `oxideengine.com/download/blender/*` → `download.oxideengine.com/blender/${1}`, then
  `oxideengine.com/download/*` → `download.oxideengine.com/editor/${1}`.
- **Documentation** (oxideengine.org): a **Download** button in the header, on every page, and a
  pointer in the Installation page, both to `https://oxideengine.com/#download`.
- Instance limits already raised by the user: `max_pages_size` and `max_artifacts_size` at 2048 MB;
  gitlab.altercode.dev does not go through Cloudflare and nginx has `client_max_body_size 0`.

---

## 0. What exists today (verified)

### GitLab

- **GitLab 19.6.1-ee** server, free plan. Project `altercode/oxideengine` (id 48), private,
  default branch `main`, no pipeline so far, job timeout **60 min** (project setting), Releases and
  Package Registry enabled.
- Submodule `web-docs` → `altercode/oxideengine-docs`, with `update = none`: the engine CI must not
  download it (`GIT_SUBMODULE_STRATEGY: none`).
- Registered runners (both *instance runners*, shared by all projects):

| id | Where | Executor | Tag | Untagged | Notes |
|---|---|---|---|---|---|
| 1 | **arm64** Linux server (Hetzner) | ? | `ongitlab` | no | max timeout 10 min. Useless for us. |
| 2 | **this machine** (XPOL555PC), service `gitlab-runner-altercode`, `B:\gitlab-runner-altercodegitlab` | **docker** (Docker Desktop, **Linux** container) | `xpol555pc` | **yes** | it is the web-docs site runner (`node:24-bookworm`, ~4 min per job) |

  This machine also runs the `gitlab-runner` service registered on gitlab.com (not our concern).

**Consequence:** today there is no runner able to build for Windows MSVC. Runner 2 runs Linux
containers, and it also takes jobs without tags: all engine jobs must have a Windows tag, otherwise
they end up in a Linux container and fail.

### Machine

- Ryzen 9 5950X (16 cores / 32 threads), 64 GB of RAM.
- Free space today: **A: 23 GB, B: 10 GB, C: 23 GB, S: 25 GB, N: 54 GB, E: 186 GB**. A:, B:, S:
  are SATA SSDs, C: and N: are NVMe SSDs; **E: is an external USB disk (LaCie)**, not suited to builds.
  Build dirs grow up to 150 GB: **space is the first problem to solve**, before the CI.
- Rust with rustup (toolchain pinned to **1.100.1** in `rust-toolchain.toml`, also in the game
  template), Visual Studio Community 2022 (MSVC + Windows SDK, `rc.exe` for icons), WiX 5 as a
  dotnet tool. Inno Setup, NSIS and `signtool` are not installed.

### Code (what constrains the plan)

- One version for everything: `[workspace.package] version = "0.1.0"` in the root `Cargo.toml`, all
  crates have `version.workspace = true`. No git tags.
- Binaries: `oxide_editor` (GPUI editor), `oxide` (crate `oxide_cli`), `oxide-dev` (`oxide_devloop`),
  `oxide-package` (`oxide_build`). The `dist` profile (thin LTO, 1 codegen unit, static CRT) already
  exists for game packaging. Phase 4 measurements: cold `dist` build ~24 min, incremental
  ~8.5 min; one game exe ~62 MiB, zip ~21 MiB, PDB ~300 MiB.
- The editor resources (icons, fonts, brand) are embedded in the exe with `include_bytes!`; the project
  icon is resource 2 of the exe (`oxide_editor.exe,-2`).
- **Games are built against the engine sources**: the template's `Cargo.toml` depends on
  `oxide_runtime = { path = "<engine>/crates/oxide_runtime" }`, and copies the engine's `Cargo.lock`.
  The engine root comes from `oxide_devloop::template::engine_root_from_build()`, which uses
  `env!("CARGO_MANIFEST_DIR")`, that is **the path where the editor was built**. An editor built in CI
  and installed elsewhere would point to a folder that does not exist: this must change (phase 0).
- The shared games build folder is already chosen with the `OXIDE_GAMES_BUILD_DIR` variable
  (`crates/oxide_devloop/src/cargo.rs`), otherwise it is the build dir of the engine workspace.
- Project files become `<Name>.oxideprj` (work in progress in another session); the editor will
  register the `.oxideprj` → editor association in HKCU by itself.

---

## 1. CI on GitLab

### 1.1 Where the Windows build runs: the options

| Option | Pros | Cons |
|---|---|---|
| **A. Second runner on this machine, `shell` executor (PowerShell)** | Uses the toolchain and MSVC already installed; **persistent** build dir (incremental builds cost minutes, not half an hour); real GPU available; no cost | Shares CPU, RAM and disks with the work sessions; needs discipline on isolation (own user, `CARGO_HOME`, build dir) |
| B. Docker with Windows containers | Clean, reproducible environment | Docker Desktop works in **one mode at a time**: switching to Windows containers stops the site CI (Linux containers); servercore + Build Tools images of ~20 GB; no GPU; no persistent build dir without volumes; much slower |
| C. Cross-compilation from Linux (`cargo-xwin`) on the Docker runner | No new runner | Tests cannot be **run**; `rc.exe`, GPUI and the `windows` crates still need checking; high complexity for a partial result |
| D. Dedicated Windows machine (VM or rented server) | Does not disturb the work | Monthly costs, setup and maintenance; a cloud VM without a GPU cannot run the graphics tests |

**Recommendation: A.** It is the only one that gives fast incremental builds at no cost. D remains the
next step if the CI disturbs the daily work too much.

### 1.2 The Windows runner (option A)

- New runner registered **only on the project** `altercode/oxideengine` (project runner, not an
  instance runner), `shell` executor with `pwsh`, tag `windows-msvc`, `run_untagged = false`,
  `concurrent = 1` (two Rust builds together exhaust the memory, see the notes on parallel builds).
- Separate Windows service (e.g. `gitlab-runner-oxide`) with its own config, running as a
  **dedicated local user** (e.g. `oxide-ci`) and not as `LocalSystem` or as the work user:
  - its own rustup and cargo: `RUSTUP_HOME`/`CARGO_HOME` in `<CI disk>:\ci\rustup` and `\ci\cargo`, so
    the CI does not touch the user's toolchains and registry;
  - MSVC/Windows SDK: those of Visual Studio 2022 already installed (they are per machine);
  - it cannot close the user's processes by mistake.
- Persistent folders on the CI disk:
  - `builds_dir` of the runner (the checkout) — small;
  - `CARGO_BUILD_BUILD_DIR=<CI disk>:\ci\cargo-build\oxideengine` — **large** (see 1.5);
  - `CARGO_TARGET_DIR` inside the job's build folder (only the final exes).
- The checkout path must stay **stable** (cargo uses absolute paths in fingerprints):
  with `concurrent = 1` and a single project it is.
- **Tests that open windows or use the GPU:** a service runs in session 0, without a desktop. Tests
  that create windows (GPUI, Bevy with `WinitPlugin`) will fail or hang. Two ways:
  mark them `#[ignore]` (or behind a `gpu-tests` feature) and run them in a manual job; or run the
  runner in the interactive session (`gitlab-runner run` in a scheduled task at logon)
  — more fragile. I recommend the first.
- **Priority to interactive work:** `-j8` in the jobs (half of the threads), and the ability to pause
  the runner (`glab api -X PUT runners/<id> -F paused=true`) on heavy build days.

### 1.3 Proposed pipeline

```
stages: [build, package, release]

build-test     push on dev, MR to dev/main     cargo build + cargo nextest (or cargo test)
package        manual on dev; automatic in the release job     dist build + folder + zip + installer
release        manual on dev (see §2)          version, package upload, release and tag
gpu-tests      manual                           #[ignore] tests that need a window/GPU
cleanup        weekly schedule                  build dir cleanup when it exceeds the threshold
```

Sketch (to be refined; **it has not been created**):

```yaml
default:
  tags: [windows-msvc]          # never on the Docker runner
  interruptible: true

variables:
  GIT_DEPTH: "50"
  GIT_SUBMODULE_STRATEGY: none  # web-docs is not needed
  GIT_STRATEGY: fetch
  CARGO_INCREMENTAL: "0"
  CARGO_TERM_COLOR: always
  CARGO_BUILD_JOBS: "8"
  CARGO_BUILD_BUILD_DIR: "A:/ci/cargo-build/oxideengine"   # disk to be decided (D2)
  _LINK_: "-DEBUG:NONE"         # in test jobs: faster links and smaller build dir

build-test:
  stage: build
  rules:
    - if: $CI_PIPELINE_SOURCE == "merge_request_event"
    - if: $CI_COMMIT_BRANCH == "dev"
  script:
    - cargo build --workspace --locked --all-targets
    - cargo nextest run --workspace --locked --profile ci   # JUnit report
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
    _LINK_: ""                  # the PDBs are needed for crash reports
  script:
    - ./tools/release/stage.ps1 -Version $env:OXIDE_VERSION      # dist build + folder
    - iscc /DVersion=$env:OXIDE_VERSION tools/installer/oxide.iss
  artifacts:
    expire_in: 7 days
    paths: [dist/*.exe, dist/*.zip]
```

Choices and reasons:

- **One job for build and test**: with a persistent build dir on the same runner there is nothing to
  pass between jobs; splitting them would only add waiting.
- **`cargo nextest`** instead of `cargo test`: faster on the large workspace, JUnit report that GitLab
  shows in MRs, retry of flaky tests. It must be installed in the CI's `CARGO_HOME` (`cargo install
  cargo-nextest --locked`). Alternatively `cargo test` and no report.
- **No GitLab `cache:` for the build**: it compresses and reloads the cache on every job; with tens of
  GB it would be slower than recompiling. With the `shell` executor, persistence comes from the folders
  on disk. The cargo registry lives in `CARGO_HOME` (1–2 GB), also persistent.
- **Project timeout to raise** from 60 to 180 minutes: a cold `dist` build plus the tests does not fit
  in one hour.
- Clippy and `cargo fmt --check` as separate jobs, **non-blocking** at first (`allow_failure: true`):
  today I do not know whether the code passes them, and a red CI from day one stops being looked at.

### 1.4 Realistic times (estimates on this machine, with `-j8`)

| Job | Cold | With a warm build dir |
|---|---|---|
| `build-test` (dev, whole workspace + tests) | 35–50 min | 5–12 min (depends on which crates change: touching `oxide_runtime` recompiles almost all of our code, not Bevy) |
| `package` (`dist` of 4 binaries, thin LTO) | 30–45 min | 10–20 min (the LTO link of each exe takes minutes) |
| Inno Setup (LZMA2 compression) | 2–4 min | 2–4 min |
| Package upload (~150–300 MB) | 1–5 min | depends on upload bandwidth |
| **Complete release** | **~1 h 15** | **~20–30 min** |

Measured references: `dist` of a game cold ~24 min and incremental ~8.5 min (phase 4, shared machine);
first Development build of a game ~10 min and ~25 GB. The figures must be confirmed by the first real
pipeline.

### 1.5 CI disk space

- Dev+test build dir: I estimate 40–80 GB; plus `dist`: another 20–40 GB. With growth over time (old
  artifacts never deleted by cargo) it reaches the 150 GB already seen.
- It needs **a disk with at least 200 GB free** dedicated to it. Today no SSD has that; E: has 186 but
  it is an external USB disk: builds would be much slower and the CI would depend on a disk that can be
  unplugged.
- Weekly `cleanup` job: if the build dir exceeds the threshold (e.g. 150 GB) it empties it; the next
  build is cold. Finer alternative: `cargo sweep --time 14` (removes artifacts unused for 14 days).
- Optional (user decision, it is a security setting): a Windows Defender exclusion for the CI build
  dir; on Rust builds on Windows it saves a lot of time.

---

## 2. Release 0.1.*

### 2.1 What a release is

- Tag `v0.1.N` on a green commit.
- GitLab release with the same name, release notes (changelog) and links to the packages:
  - `OxideEngine-0.1.N-setup.exe` — the installer;
  - `OxideEngine-0.1.N-win64.zip` — portable version (same folder, without installer);
  - `OxideEngine-0.1.N-symbols.zip` — PDBs to symbolicate crashes (internal use).
- The files go in the project's **Generic Package Registry**
  (`/projects/48/packages/generic/OxideEngine/0.1.N/<file>`): they remain after the job artifacts
  expire and the release links them with `link_type: package`. Cleanup policy: keep the
  last ~20 versions (symbols maybe longer).

### 2.2 Who does the bump: the options

| Option | How | Pros | Cons |
|---|---|---|---|
| **A. Version from the tag, no bump commit** | Manual `release` job on `dev`: computes `0.1.(N+1)` from the last tag, builds with `OXIDE_VERSION=0.1.N+1` in the environment, creates the release and **the tag on the pipeline's commit** (the Releases API creates the tag if missing) | One click; no extra credentials (`CI_JOB_TOKEN` is enough); no commit to pull into the shared folder | `Cargo.toml` stays at `0.1.0`: the binaries must read the version from `option_env!("OXIDE_VERSION")` (falling back to `0.1.0-dev`). The changelog lives in the releases, not in a file |
| B. Manual job that makes a bump commit | The job edits `Cargo.toml`/`Cargo.lock`/`CHANGELOG.md`, commits, creates the tag and pushes | The version in the sources is always true | Needs a **project access token** with `write_repository` as a CI variable; the push to `dev` forces every session to pull into the shared folder (which holds other people's uncommitted changes) |
| C. Local script `tools/release/bump.ps1` | Run by hand (or by me on request): bump, commit, tag, push | No new logic in CI | It commits from the shared folder: `Cargo.lock` is often modified by other sessions today (it is right now too), so the bump commit risks carrying other people's work along |

**Recommendation: A.** It is the one that really makes releases "small and frequent": one click on a
green `dev` pipeline, no token, no commits in the shared folder. For the 0.1 series the version in
`Cargo.toml` is useless to everyone (the crates are not published). The jump to 0.2 is done by hand by
changing `0.1.0` → `0.2.0` in `Cargo.toml` (`Cargo.toml` decides the minor line, the tag decides the
patch).

Details of option A:

- The `release` job has `resource_group: release` (never two releases at once) and the rule
  `if: $CI_COMMIT_BRANCH == "dev"` + `when: manual`; it starts only if `build-test` is green.
- The pipeline of the newly created tag must not rebuild everything: the rules exclude
  `$CI_COMMIT_TAG`.
- Release creation: GitLab CI `release:` keyword, which on the shell runner calls
  `glab` or `release-cli` (one of the two must be installed in the runner's PATH). Package upload with
  `curl --header "JOB-TOKEN: $CI_JOB_TOKEN" --upload-file`.
- Version in the binaries: `OXIDE_VERSION` read by `option_env!` in the editor (About, title), CLI
  (`oxide --version`) and written in the `.oxideprj` as the version of the engine that saved the
  project.

### 2.3 Changelog

- The repository commits are in Italian and without a `Changelog:` trailer, so the GitLab changelog
  API is not useful. The notes are generated from the commit subjects:
  `git log --first-parent --no-merges vPREVIOUS..HEAD --format="- %s"`, dropping the `Merge ...` ones.
- The notes go in the release description; in addition, a "Notes" section that the job takes from an
  optional `RELEASE_NOTES` variable when the job is started by hand (for two lines written by us).
- If one day we want a `CHANGELOG.md` in the repository, it is regenerated from the releases (API) with
  a script: there is no need to commit it on every release.

### 2.4 From which branch

Sessions never merge into `main`. Two ways:

- **release from `dev`** (recommended for 0.1): every green `dev` commit can become a release;
- release from `main`: the user merges `dev` → `main` when they want to release, and the job lives on
  `main`. More control, less frequent releases.

---

## 3. Installer for Windows

### 3.1 What it installs

```
<install folder>\                       e.g. %LOCALAPPDATA%\Programs\OxideEngine
  bin\
    oxide_editor.exe                     embedded icon (resource 1), project icon (resource 2)
    oxide.exe                            CLI
    oxide-dev.exe                        dev loop / hotpatch
    oxide-package.exe                    game packaging
  Engine\                                the sources games are built with
    Cargo.toml                           workspace manifest generated for the installation (see below)
    Cargo.lock
    rust-toolchain.toml
    crates\oxide_runtime\ ...            only the crates oxide_runtime needs (not editor, CLI, tests)
    templates\<id>\                      the project templates, copied as they are from the repository
                                         (blank, first_person, third_person, landscape, ...)
  Samples\                               optional: gameplay_demo
  unins000.exe / .dat                    uninstaller
```

Plus: an entry in **Installed apps** (with version, publisher, icon, size), Start menu shortcuts
(OxideEngine Editor, Documentation → oxideengine.altercode.dev), an optional desktop shortcut,
an optional `bin\` in the user's PATH (for `oxide` from a terminal).

Why the sources: games are Rust crates that depend on `oxide_runtime` by path. Without
`Engine\` a new project would not compile. The repository's root `Cargo.toml` lists members that are
not in the installation (`sandbox`, `games/*`, editor): the staging script generates a
reduced manifest (same `[workspace.dependencies]` and profiles, members only the copied crates), and a
CI test checks that a project created from the template compiles against the staged `Engine\` folder.

### 3.2 Code prerequisites (phase 0)

1. **Engine root at runtime**, not at compile time: `engine_root()` that tries, in order,
   `OXIDE_ENGINE_ROOT`, `<exe folder>\..\Engine` (installation), then `CARGO_MANIFEST_DIR`
   (development from the repository). Templates live in `<engine>\templates\<id>\` and are read from
   disk at project creation: nothing is embedded in the executables. **Done** (December 2026):
   `oxide_devloop::template::engine_root()` and `engine_templates()`.
2. **Version** from `OXIDE_VERSION` (see §2.2).
3. **Games build folder** read from the editor preferences (set by the installer),
   with `OXIDE_GAMES_BUILD_DIR` remaining as an override. Today, without the variable, it falls back to
   the engine workspace build dir: in an installation it would be inside `Engine\`, which is the wrong
   place.
4. **`.oxideprj` association: a single convention** between editor and installer, so the installer
   "takes over" the editor's one:
   - single ProgID `OxideEngine.Project`, in `HKCU\Software\Classes`: `.oxideprj` → `OxideEngine.Project`,
     `DefaultIcon` = `"<bin>\oxide_editor.exe",-2`, `shell\open\command` =
     `"<bin>\oxide_editor.exe" "%1"`;
   - the installed editor **does not rewrite** the association if it already exists and points to an
     existing exe; it writes (or repairs) it only if it is missing or points to a vanished exe — which is
     the case for an editor built from the repository;
   - the installer always writes it (if the option is on) and at uninstall removes it **only if it
     still points to its own folder**, so it does not break a development editor registered later.
5. **GPU/window tests** marked, so that the test job can run as a service (§1.2).

### 3.3 Pages and options during installation

1. Welcome and license (MIT OR Apache-2.0).
2. **Install folder**: per-user default `%LOCALAPPDATA%\Programs\OxideEngine`, without administrator
   permissions. (Alternatively `C:\Program Files\OxideEngine` with UAC: see decisions.)
3. **Build folder**: the folder where cargo puts the games' intermediate files. The page
   shows the disks with their free space and proposes the one with the most space, warning below 50 GB
   ("builds can reach 100–150 GB"). Default `<disk>:\OxideBuild`. It is saved in the editor
   preferences (and can be changed later in Editor Preferences).
4. **Components**: editor and CLI (required), engine sources and templates (required),
   sample project (optional), `.oxideprj` association (on), `oxide` in PATH (on),
   desktop shortcut (off).
5. **Dependencies** (custom page, see 3.4).
6. Optional, at the end of the installation: **"Prepare dependencies"** — compiles the template once in
   the build folder, so the first project does not wait ~10 minutes for Bevy. Off by default
   (it costs ~25 GB and 10 minutes), with the estimate written next to it.
7. Finish: "Launch OxideEngine".

### 3.4 Checking and installing dependencies

They are needed **to compile the game code** (every project today is a Rust crate: the template has
`src/main.rs`). The editor and CLI start without them; but the editor cannot compile or launch the game.

| Dependency | How to check | How to install | Notes |
|---|---|---|---|
| **rustup + toolchain 1.100.1** | `rustup.exe` in PATH or in `%USERPROFILE%\.cargo\bin`; `rustup toolchain list` | Downloads `rustup-init.exe` from static.rust-lang.org (HTTPS, verifies SHA-256 from the published `.sha256`), then `rustup-init -y --profile minimal --default-toolchain 1.100.1` | If rustup is already there: only `rustup toolchain install 1.100.1 --profile minimal`. Does not change the user's default toolchain |
| **MSVC (linker) + Windows SDK** | `vswhere.exe -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath` and presence of a Windows 10/11 SDK (`Windows Kits\10\Lib\<ver>\um\x64\kernel32.lib`) | Downloads the **Visual Studio Build Tools 2022** bootstrapper and launches it with `--passive --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended` | Asks for UAC, 6–8 GB, 10–20 minutes. The Build Tools license is accepted by the user in their installer: it must not be made silent. Anyone who already has Visual Studio with C++ skips the step |
| `rc.exe` (icons of the game exes) | Comes with the Windows SDK | — | Without it, games still compile but without an icon |
| `dx` (hotpatching, optional) | `dx --version` | `cargo install dioxus-cli` | Not in the 0.1 installer: the editor offers it when needed |
| GPU with DX12/Vulkan | — | — | Not the installer's job: the editor gives a clear message if it is missing |

The page shows the status of each (✔ present / ✖ missing with estimated size and time) and an
"Install" button; the user can continue without it, with a warning that games will not compile while
they are missing. The editor repeats the same check at startup (Project Browser) with a link to fix it.

Later (not in 0.1): a **precompiled player** for projects without Rust code (only content
and Tarsia scripts) would let people who do not write code skip installing Rust and MSVC, like the
"Blueprint-only" projects of Unreal.

### 3.5 Update

- Same `AppId` for all versions: the new installation **replaces** the previous one in the same
  folder (0.1.* releases are frequent, keeping them all side by side would take up space and
  duplicate the build cache). It closes the editor if it is open (Restart Manager), keeps
  preferences and the build folder, and refuses downgrades.
- The build cache stays valid: the `Engine\` path does not change, so after an update
  the changed engine crates are rebuilt, not Bevy (if `Cargo.lock` does not change).
- The `.oxideprj` records the engine version; the editor warns when it opens a project saved by a
  newer version.
- **Update from the editor** (2026-12-12, `crates/oxide_editor/src/updates.rs`): the editor reads
  `https://download.oxideengine.com/editor/release.json` when it opens and every hour, and compares the build
  number with its own. "Update Now" (toast, *Help › Check for Updates*, About; `update.*` in the control
  API) downloads the setup, checks its SHA-256, asks the other editors of the same installation to close
  (a named event: each one asks about its unsaved changes), then starts the setup with
  `/SILENT /NOCANCEL /NORESTART /RELAUNCH=1 /WAITPID=<editor> /PROJECT=<project>`: it waits for the
  editor to exit, replaces the installation and opens the new editor on the same project. Portable copies
  and source builds are only pointed to the download page. `OXIDE_UPDATE_URL` points the editor to
  another `release.json`, to try an update before publishing it.
- Side-by-side versions (like the Unreal launcher) only when there are projects pinned to one
  version: this is the natural job of a future launcher.

### 3.6 Uninstall

- Removes: `bin\`, `Engine\`, `Templates\`, `Samples\`, shortcuts, the Installed apps entry,
  `bin\` from PATH, the `.oxideprj` association (only if it still points to the install folder,
  §3.2), the keys in `HKCU\Software\OxideEngine`.
- **Asks** whether to delete the build folder, showing its size (it can be 100+ GB).
- **Does not touch**: the user's projects, the editor preferences ("also remove settings"
  checkbox), rustup and the toolchain, Visual Studio Build Tools (they may be needed for other things:
  the final page says how to remove them by hand).

### 3.7 Tool comparison

| | **Inno Setup 6** | WiX 5 (MSI + Burn) | NSIS 3 | Installer in Rust (custom) |
|---|---|---|---|---|
| Per-user install, no admin | Yes, native (`PrivilegesRequired=lowest`) | Possible, with known per-user MSI limits | Yes | Yes |
| Custom pages (build folder, dependencies) | Pascal Script, simple | Rigid MSI interface; a real UI needs a .NET/C++ Bootstrapper | Yes, hard-to-read script | Total freedom (even GPUI, same style as the editor) |
| Download and launch of rustup-init / Build Tools | Built-in download page with SHA-256 check | Burn chains the packages (good) | Plugin | To be written |
| File associations, PATH, `uninsdeletekey` | Built in (`ChangesAssociations`) | Built in | By hand | To be written |
| Update, closing running apps, rollback | `AppId`, Restart Manager; file rollback | The best (MajorUpgrade, transactions) | Basic | All to be written |
| Use in CI | `iscc.exe` from the command line | `wix build` (already installed here) | `makensis` | `cargo build` |
| Development cost | **Low** | High | Medium | Very high |
| Enterprise distribution (Intune/GPO) | No (exe) | Yes (MSI) | No | No |

**Recommendation: Inno Setup 6** for 0.1: it already does everything needed (per-user, custom pages,
downloaded and verified dependencies, associations, in-place update), it builds in CI with one command
and the script stays readable. WiX only makes sense if an MSI is needed for enterprise environments. A
program in Rust makes sense later as a **launcher** (side-by-side versions, updates, news), not as the
first installer: it would have to reimplement rollback, uninstall and registration in Installed apps.

### 3.8 Code signing

Without a signature, at the first launch of the installer Windows SmartScreen shows "Windows protected
your PC" ("More info" → "Run anyway"), and Defender may be more suspicious of new exes.

- **No signing** while releases are private: acceptable.
- **Azure Trusted Signing** (paid monthly service, requires identity verification): signs from CI
  without hardware tokens.
- Traditional OV/EV certificate: expensive, key on a hardware token, awkward in CI.

---

## 4. Phases

| Phase | Content | Depends on | Outcome |
|---|---|---|---|
| **0. Code prerequisites** | runtime `engine_root()`, `OXIDE_VERSION`, build folder in preferences, `.oxideprj` convention agreed with the projects session, GPU tests marked | — | the editor works outside the repository |
| **1. Runner and build/test CI** | disk space, `oxide-ci` user, shell runner on the project, `.gitlab-ci.yml` with `build-test` on `dev` and MRs, timeout at 180 min | decisions D1–D3 | green pipeline on `dev`, times measured |
| **2. Staging and zip** | `tools/release/stage.ps1`: `dist` build, `bin/ Engine/ Templates/` folder, reduced manifest, test "a project from the template compiles against `Engine\`", portable zip, symbols zip | 0, 1 | artifact downloadable from the `package` job |
| **3. Installer** | `tools/installer/oxide.iss`: pages, dependencies, association, PATH, update, uninstall; test on a clean machine/VM without Rust or Visual Studio | 2 | `OxideEngine-0.1.N-setup.exe` |
| **4. Release** | manual `release` job: version from the tag, upload to the Package Registry, release with notes and links | 3, decisions D4–D6 | first release `v0.1.1` |
| 5. After | signing, precompiled player, launcher/side-by-side versions, shared cache (`sccache`) | — | — |

Work estimate: phase 0 half a day; phase 1 half a day plus the first build; phase 2 half a
day; phase 3 one day (including tests on a clean machine); phase 4 half a day.

---

## 5. Risks

- **Disk space**: all fast disks are almost full. Without 200 GB dedicated, the CI fills a
  disk and also makes the sessions' builds fail.
- **The CI slows down the work**: a cold build occupies the CPU and 20–30 GB of RAM for half an hour;
  `concurrent = 1`, `-j8` and pausing the runner mitigate it, they do not eliminate it.
- **Jobs ending up on the wrong runner**: the Docker runner accepts jobs without tags. Every engine job
  must have `tags: [windows-msvc]` (set in `default:`).
- **Tests that open windows** in a service without a desktop: hung until the timeout if not marked.
- **Engine sources in the installation**: the reduced manifest may diverge from the repository; the
  CI test "project from the template against `Engine\`" is the only defense.
- **Slow first game compilation** on users' machines (Bevy from scratch, ~10 min and ~25 GB),
  and even slower on a laptop: this must be said clearly (installer and editor).
- **Visual Studio Build Tools license**: the user accepts it; for large organizations it requires a
  Visual Studio license. It must not be installed silently.
- **Private releases**: whoever installs must have a GitLab account; the update check
  in the editor does not work without a public channel or a token.
- **SmartScreen** without a signature.
- **Shared folder**: the local `Cargo.lock` is often modified by other sessions; with release option
  A the CI works on a clean checkout and commits nothing, so the problem does not arise.

---

## Decisions to make

| # | Decision | Options | Recommendation |
|---|---|---|---|
| D1 | Where the Windows build runs | A shell runner on this machine · B Windows containers · C cross-compilation · D dedicated machine | **A** |
| D2 | Disk for the CI (≥ 200 GB) | free space on A: (2 TB SSD, 23 GB free today) · a new SSD · E: (external USB, not recommended) | **free ~200 GB on A:** or a new SSD; **to be chosen by the user** |
| D3 | Runner service user | dedicated `oxide-ci` user · the work user · `LocalSystem` | **dedicated user** |
| D4 | Version bump | A version from the tag, manual job · B bump commit in CI · C local script | **A** |
| D5 | Release branch | `dev` · `main` (manual merge by the user) | **`dev`** for the 0.1 series |
| D6 | Who can download | private releases (GitLab accounts only) · public packages (separate public project or link from the site) | **private** now; public when the update check is needed |
| D7 | Installer tool | Inno Setup · WiX · NSIS · Rust | **Inno Setup** |
| D8 | Installation type | per user without admin (`%LOCALAPPDATA%\Programs`) · per machine (`Program Files`, UAC) | **per user** |
| D9 | Side-by-side versions | one installation updated in place · one folder per version | **in place** for 0.1 |
| D10 | Code signing | none · Azure Trusted Signing · OV/EV certificate | **none** while releases are private |
| D11 | Window/GPU tests | separate manual job · runner in the interactive session | **manual job** |
| D12 | Test runner | `cargo nextest` (JUnit report in MRs) · `cargo test` | **nextest** |

## What is needed from the user

- **Explicit OK** to: register the new runner, create `.gitlab-ci.yml`, change the project
  timeout, create tags and releases. None of this has been done.
- **Space**: the CI disk with at least 200 GB free (D2).
- **Windows account** for the runner (D3): creating it requires administrator privileges, and the
  password is chosen and entered by the user in the service configuration.
- **Runner registration token**: with GitLab 19 it is created from the interface (Project → Settings →
  CI/CD → Runners → New project runner) or via API from the `xpol` account; the registration on the
  machine can be done by the user or by me with their OK.
- **Installations on the CI machine**: Inno Setup 6, `glab` (or `release-cli`) and `cargo-nextest`
  in the runner user's environment.
- Optional: a **Defender exclusion** for the CI build dir (security setting: the user
  decides).
- Optional: a **clean Windows machine or VM** (without Rust or Visual Studio) to test the
  installer before the first release.
- For signing (D10), if and when: an Azure account and identity verification.
