# Agent skill

Castle ships an agent skill so coding agents (Claude Code, Codex, Cursor, and
others) can search and manage your store using Castle's
[JSON output](commands.md#json-output).

## Install

Using the [skills](https://github.com/vercel-labs/skills) CLI (requires Node.js):

```sh
npx skills add buntec/castle              # current project; prompts for agents
npx skills add buntec/castle -g           # all projects
npx skills add buntec/castle -a claude-code -y
```

- `castle` must be on `PATH` (see [Installing](install.md)); the skill verifies this with `castle --version`.
- The skill is a single file, [`skills/castle/SKILL.md`](../skills/castle/SKILL.md), which you can also copy manually into an agent's skills directory.
- Run `npx skills update` to update it.

## What the agent does

- Runs read-only commands (`find` without `--export`, `show`, `stats`, `dups`, `tags`) freely with `--json`.
- Announces what it is about to run before mutating the store or writing files (`tag`, `untag`, `correct`, `ocr`, `ingest`, `export`, `find --export`, `open`, `replicate`).
- Runs `remove` only after explicit confirmation naming the files, since deletion is permanent.
- Never sends file contents, names, or paths to external services.
- Targets the store reported by `castle config`, and uses a temporary `--store` with synthetic files for any experiments.

The skill links to this site for reference; `castle <command> --help` documents
the installed binary.
