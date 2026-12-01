# Agent skill

A skill that lets a coding agent (Claude Code, Codex, Cursor and others)
search and manage your store with castle's [JSON output](commands.md#json-output):
"find the photos from the 2019 trip and export them", "tag everything under
that folder as taxes-2023".

## Install

With the [skills](https://github.com/vercel-labs/skills) CLI (needs Node.js):

```sh
npx skills add buntec/castle          # into the current project; asks which agents
npx skills add buntec/castle -g       # for all your projects
npx skills add buntec/castle -a claude-code -y
```

- castle itself must be on `PATH` ([installing](install.md)); the skill checks
  with `castle --version`.
- The skill is [`skills/castle/SKILL.md`](../skills/castle/SKILL.md): one file,
  to copy by hand into an agent's skills folder if you prefer.
- `npx skills update` fetches a newer version.

## What the agent does

- Runs read-only commands (`find` without `--export`, `show`, `stats`, `dups`,
  `tags`) freely, with `--json`.
- Says what it will run before anything that changes the store or writes files:
  `tag`, `untag`, `correct`, `ocr`, `ingest`, `export`, `find --export`, `open`,
  `replicate`.
- Runs `remove` only after you confirm, naming the files: it cannot be undone.
- Never sends file contents, names or paths to outside services.
- Uses the store `castle config` shows. Experiments go to a throwaway store
  (`--store`) with made-up files.

The skill links to this website for details; `castle <command> --help` covers
the installed version.
