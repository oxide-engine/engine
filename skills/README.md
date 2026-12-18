# Skills for AI agents

Each folder here is a skill in the open Agent Skills format: a `SKILL.md` with a front
matter (`name`, `description`) and instructions. They teach an agent (Claude Code,
Codex, Cursor, Copilot, Gemini CLI…) to work on an OxideEngine project.

| Skill | What it teaches |
|---|---|
| `oxide-editor` | Driving the editor with `oxide editor <method>`: levels, entities, assets, Play, screenshots, the Output Log |
| `oxide-tarsia` | Writing and checking Tarsia (`.ox`) gameplay scripts and Live patches |

## How they reach a project

The skills ship with the engine (`Engine\skills\` in an installation) and are copied
into projects, in `.claude/skills/` and `.agents/skills/`:

- a new project gets them when it is created (`oxide new`, New Project in the editor);
- opening a project in the editor brings the copies up to date with that editor's
  engine, in the folders that already have them;
- `oxide skills install|update|status` does it by hand, also for the user's home folder
  (`--user`) or any other folder (`--dir`).

The copies are engine files: every update rewrites the `oxide-*` folders. A user who
wants a different skill writes one with another name.

## Writing a skill

- The folder name is the skill's `name` and starts with `oxide-`.
- The `description` says what the skill does and when an agent should use it: it is
  all the agent reads before deciding to load the skill.
- Write for someone who makes a game with OxideEngine, not for engine developers.
- Prefer pointing to commands that print the current truth (`oxide editor help`,
  `oxide tarsia check`) over long lists that age.
- `oxide_cli`'s tests check that every `oxide editor <method>` named in a skill exists,
  that every other `oxide` command is in the CLI's usage, and that every `rust` code
  block in a skill compiles as Tarsia. Code blocks that are not Tarsia use another
  language tag.
