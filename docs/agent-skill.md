# Agent skill

An agent skill that lets coding agents (Claude Code, Codex, Cursor, and others)
search and manage your store with Castle's
[JSON output](commands.md#json-output): "find the photos from the 2019 trip and
export them", "tag everything under that folder as taxes-2023".

## Install

[Install Castle](install.md) and put `castle` on your agent's `PATH`. Then run
this once for your user account.

```sh
castle skill install
```

- The shortcut in `~/.agents/skills/castle/SKILL.md` tells the agent to run
  `castle skill show`. The guide comes from the installed binary, so it
  follows Castle upgrades automatically.
- If `~/.claude` exists, Castle also links the shortcut into
  `~/.claude/skills/castle` for Claude Code. It leaves an existing Claude
  skill in place. If a redirected Claude directory would send the relative
  link to a different location, Castle skips the link and warns you.
  Run the installer again if you add Claude Code later.
- Run `castle skill install` again to refresh the shortcut itself, or
  `castle skill remove` to remove it and its Claude link. Both commands
  leave edited shortcuts and full copies alone.

To switch from a copy installed with `npx`, run these in order.

```sh
npx skills remove castle
castle skill install
```

## Alternative install with npx

The [skills](https://github.com/vercel-labs/skills) CLI requires Node.js.
It installs a full copy of [SKILL.md](../skills/castle/SKILL.md) from the
repository's main branch. That copy can describe a different Castle version.
Update it separately with `npx skills update`.

```sh
npx skills add buntec/castle              # current project; prompts for agents
npx skills add buntec/castle -g           # all projects
npx skills add buntec/castle -a claude-code -y
```

## What the agent does

- Runs read-only commands (`find` without `--export`, `show`, `stats`, `dups`,
  `tags`) freely with `--json`.
- Says what it will run before mutating the store or writing files (`tag`,
  `untag`, `correct`, `ocr`, `ingest`, `export`, `find --export`, `open`,
  `replicate`).
- Runs `remove` only after explicit confirmation naming the files, since
  deletion cannot be undone.
- Never sends file contents, names, or paths to external services.
- Uses the store `castle config` reports, and runs experiments against a
  temporary `--store` with synthetic files.

The skill links to this site for details; `castle <command> --help` covers the
installed version.
