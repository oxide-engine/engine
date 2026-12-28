# Git in the editor

When a project is in a git repository, the editor says what is not committed and can commit it. It is the small part: push, branches, history and comparisons stay in your git program (#143).

It uses the `git` program of the machine, so your name, credentials, hooks, signature and Git LFS are the usual ones. The code is in `crates/oxide_project/src/git.rs` (git) and `crates/oxide_editor/src/git` (the interface).

## The panel

The button in the **status bar** shows the branch and how many files are not committed. A click (or `Ctrl+Alt+G`) opens the panel:

- the files that are new (`N`), changed (`M`), renamed (`R`), deleted (`D`) or in conflict (`!`), by folder. All of them are chosen; the boxes take out what should wait;
- the message and **Commit** (`Ctrl+Enter`). Only the chosen files go in, as they are on the disk, also if something else was added in a terminal;
- on each file, **Discard Changes** takes it back to the last commit. A file git does not have goes to the Recycle Bin.

The panel says when something is in the way, with the button that solves it:

| | |
|---|---|
| Unsaved levels or assets | **Save All**: a commit takes what is on the disk |
| No repository | **Start Version Control** makes one, with the two files below |
| No git on the machine | **Get Git** |
| Git does not know your name | it asks for the name and the email, once, and saves them in the settings of git |
| A file over 50 MB that is not in Git LFS | it says so: GitHub refuses those over 100 MB |

An arrow in the title counts the commits that are only on this machine.

## `.gitignore` and `.gitattributes`

New projects have both. In a project without them, or with lines missing, the panel shows the lines and **Add These Lines** puts them at the end; what is there stays. It asks git what the files already do, so a rule written in another way is not proposed again.

- `.gitignore`: what the editor and the build make (`/target`, `/.oxide/`, `/Build/`, `/Saved`, `*.pdb`).
- `.gitattributes`: pictures, models, sounds and other large files in **Git LFS**, if it is installed; `.oxassets` keeps both sides of a merge (it has one asset per line). A type that is already in the history without LFS is left alone, because git would see every one of those files as changed.

## In the Content Browser

New and changed assets have a letter in the corner, folders that hold some have a dot. **Not Committed** in the filters shows only those. With a right click: **Commit…** (the panel, with only those files chosen) and **Discard Changes…**.

## What happens outside the editor

The editor looks again after a file changes, when a commit or a checkout is made anywhere, and every few seconds while it is in use. It asks git on another thread, without locks, so a command in a terminal never fails because of it. In a repository where git is slow it asks less often.

## From the command line

```powershell
oxide editor git.status                                   # branch, files, what is missing
oxide editor git.commit message="New level" paths='["Content/levels"]'
oxide editor git.discard paths='["Content/materials/red.oxmat"]'
oxide editor git.ignore apply=true
oxide editor git.start
```

Paths are from the folder of the project; without `paths`, `git.commit` takes everything. `git.discard` always wants them, and does not ask.
