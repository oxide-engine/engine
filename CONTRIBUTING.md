# Contributing to OxideEngine

Thanks for your interest. OxideEngine is young and changes fast, so the most useful contributions right now are bug reports, feedback from trying to make something with it, and small focused fixes.

## Issues

Open them on GitHub: <https://github.com/oxide-engine/engine/issues>. Search first, in case someone already reported the same thing.

Issues are the place for:

- **bugs**: a crash, something that renders wrong, a command that does not do what it says;
- **ideas and feature requests**: say what you are trying to make, not only the feature you want;
- **questions** about how something works or how to do something;
- **documentation problems**: a page that is wrong, missing or hard to follow.

### What to put in a bug report

- What you did, step by step, and what you expected instead.
- The version and build number, from **Help › About OxideEngine** (or the commit, if you built from source).
- Windows version and GPU model.
- The relevant lines of the **Output Log**. If a game crashed, the log around the crash.
- If you can, the smallest project or scene that shows the problem, or a screenshot.

One problem per issue: it is easier to follow and to close.

## Sending a change

For anything bigger than a small fix, open an issue first and describe what you want to do. The engine changes every day, and a quick conversation avoids work that no longer applies.

Development happens on the `dev` branch. The GitHub repository is a mirror of the repository where the work is done, so a pull request is not merged with the button: it is applied to `dev` with you as the author of the commits, reaches GitHub with the next synchronization, and the pull request is then closed with a link to the commit.

Before you open a pull request:

```powershell
cargo build --workspace
```

```powershell
cargo test -p <crate>
```

Build and test the crates you touched. Linking with Bevy's debug information is slow; `$env:_LINK_ = '-DEBUG:NONE'` makes it much faster.

## Rules of the codebase

- **English everywhere**: identifiers, comments, log and error messages, test names, documentation. Parts of the code and of the design documents are still in Italian; new and rewritten lines are in English.
- **Windows only.** The pinned toolchain is in `rust-toolchain.toml`.
- **The editor never links Bevy**, directly or through another crate. The crates that do not depend on Bevy or GPUI (`oxide_protocol`, `oxide_project`, `oxide_import`, `oxide_beat`, `oxide_build`, `oxide_devloop`, `oxide_cli`) stay that way. Bevy is declared only in `[workspace.dependencies]`, at an exact version.
- **The editor and the game are separate processes.** This is a design decision, not something to change.
- **No backward compatibility yet.** When a file format, the protocol or the control API changes, change it and update the files in the repository in the same commit. No migration code.
- **Shaders are WGSL or WESL.**
- **Every new Bevy system gets a test** that runs `IntoSystem::into_system(system).initialize(&mut World::new())`, so access conflicts show up in tests instead of when the game starts.
- **Every editor feature is reachable from the command line**: add the method to `oxide_protocol::editor_control` together with the feature. The editor follows another engine for layout, commands and shortcuts, and each new feature gets its own icon and a tooltip with its shortcut.
- **Editor text goes through the translation layer**: `i18n::tr("…")` and `i18n::trf("… {name}", &[("name", &value)])`.
- **Assets**: add only files you made yourself or whose license allows redistribution, and say where they come from.

## License of contributions

OxideEngine is licensed under MIT or Apache-2.0, at the user's choice. Unless you explicitly state otherwise, any contribution you intentionally submit for inclusion in OxideEngine, as defined in the Apache-2.0 license, is dual licensed in the same way, without additional terms or conditions.
