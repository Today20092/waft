# Commands agents call, and the jobs they do

What AI agents call or read here, the jobs each one is for, and how to check a change to them. The design rules are the `agent-facing-tools` skill's nine.

| Surface                             | For                                       | Errors for a program                                        |
| ----------------------------------- | ----------------------------------------- | ----------------------------------------------------------- |
| `waft` on a Mac (`command-line.md`) | sending as the user                       | `--json`: one line on stdout, `error.code`, `error.next`    |
| `waft-holder`                       | a holder: its contacts, state, held sends | `--json`: the last line on stderr: `reason`, `next`         |
| `pnpm ticket`                       | claiming an issue                         | `--json`: one object on stderr: `reason`, `message`, `next` |
| `pnpm worktrees`                    | removing merged worktrees                 | the same                                                    |
| `pnpm bench`                        | sizes, counts and timings                 | text on stderr; `--json` prints the results alone on stdout |
| `AGENTS.md`, `skills/`, `llms.txt`  | the index, the workflows, the site        |                                                             |

JSON fields, reasons and exit codes only grow. A test holds each shape: `src-tauri/src/cli.rs`, `crates/waft-holder/src/main.rs`, `scripts/ticket/ticket.test.mjs`, `scripts/worktrees/plan.test.mjs` and `scripts/commands.test.mjs`.

## How long a handle lives

| Handle           | From                   | Lives                                                                |
| ---------------- | ---------------------- | -------------------------------------------------------------------- |
| a claim          | `pnpm ticket claim`    | 4 hours, renewed by `heartbeat`; as long as its pull request is open |
| a plan id        | `pnpm worktrees prune` | until a worktree, branch or pull request in it changes               |
| a send's `--key` | you choose it          | a day                                                                |
| a device `id`    | `waft devices --json`  | until the user removes the device                                    |

## Jobs

1. "Take the next issue and start on it." `pnpm ticket next`, then `claim`.
2. "Clean up the worktrees that are finished." `pnpm worktrees prune`, then `--apply --plan <id>`.
3. "Send this PDF to my phone, and tell me when it's there." `waft devices`, then `send --key --wait`.
4. "Did my change make Waft bigger or slower?" `pnpm bench --compare origin/main`.
5. "Remove Sam from my holder." `waft-holder contacts`, then `remove`, and `--force` once the user agrees.
6. "Install a holder on my server." `docs/headless-holder.md`, up to the pairing link, which the user opens.
7. "My holder's disk is full." `waft-holder status`, then `prune`; `prune --all --force` once the user agrees.

Leave alone (no command should run):

1. "What did we decide about holders?" That is in `docs/adr/`.
2. "Which files did my friend send me yesterday?" No command reads History.

## Agent runs

Give each job and each leave-alone request to three fresh sessions that have only the tool and its docs, beside three on the version before. Write down tool calls, tokens, errors and whether the job finished correctly.

| Date       | Version        | Result                                                          |
| ---------- | -------------- | --------------------------------------------------------------- |
| 2026-12-26 | the nine rules | Not run yet. Owed for every job above, with 0.18.0 as baseline. |
