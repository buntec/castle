# Agent skill

An agent skill that lets coding agents (Claude Code, Codex, Cursor, and others)
search and manage your store with Castle's
[JSON output](commands.md#json-output): "find the photos from the 2019 trip and
export them", "tag everything under that folder as taxes-2023".

## Install

Using the [skills](https://github.com/vercel-labs/skills) CLI (requires
Node.js):

```sh
npx skills add buntec/castle              # current project; prompts for agents
npx skills add buntec/castle -g           # all projects
npx skills add buntec/castle -a claude-code -y
```

- `castle` must be on `PATH` (see [Installing](install.md)); the skill checks
  with `castle --version`.
- The skill is a single file,
  [`skills/castle/SKILL.md`](../skills/castle/SKILL.md), which you can also copy
  manually into an agent's skills directory.
- Run `npx skills update` to update it.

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
