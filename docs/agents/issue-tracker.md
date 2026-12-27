# Issues: claiming, labels and handing back

Waft's work lives in GitHub issues on `Today20092/waft`. One feature or fix is one issue and one PR (`AGENTS.md`, "Features and the website"). This page says how an agent takes an issue, keeps its labels right, and lets go of it. Checking for branches and PRs already in flight is in [`../branch-workflow.md`](../branch-workflow.md).

## Route transfer work before claiming

Record what belongs to Waft and what another app could reuse ([ADR 0026](../adr/0026-peerdrop-first.md)). Link the PeerDrop issue for shared work. Keep adoption blocked on the upstream release and record its tag and parity checks here. The one-PR rule applies within each repository.

## Pick an issue

The triage labels say who can take an issue:

| Label             | Meaning                                                                                                                                            |
| ----------------- | -------------------------------------------------------------------------------------------------------------------------------------------------- |
| `ready-for-agent` | Fully specified. An agent can take it without asking anything.                                                                                     |
| `ready-for-human` | Needs the owner: an account, a purchase, hardware or a decision. Don't take it; you may do the parts around it and say what is left for the owner. |
| `needs-info`      | Blocked on a question in the issue. Don't start; answer the question if you can, or wait.                                                          |

An issue with none of these has not been triaged. Take it only when the owner asks you to.

## Priority

The owner sets the priority on the parent issue, and its sub-issues inherit it. An issue with no parent gets its own label. An issue with both takes the higher one.

| Label | Meaning                                                                    |
| ----- | -------------------------------------------------------------------------- |
| `P0`  | Files get lost, Waft misleads people, or other work is blocked. Do it now. |
| `P1`  | The current focus: two parents at most.                                    |
| `P2`  | Worth doing, not now.                                                      |
| none  | Not decided yet.                                                           |

`pnpm ticket next` lists P0 first, and sub-issues in the order their parent shows them. Take the first one you can do. To make one issue wait for another, use GitHub's "blocked by" link: `next` hides an issue until its blockers close.

## Claim it

```sh
pnpm ticket next                                    # issues nobody has claimed, active claims, open PRs
pnpm ticket claim <n> --scope <paths you will touch>
```

**The claim is your session's first write**: run it before you create a branch, edit a file or open a PR. It assigns you, adds the `agent:claimed` label and warns when your paths overlap another claim or an open PR. When it says the issue is taken (exit 2 or 3), pick another one or build on the work there (`../branch-workflow.md`).

A claim lasts 4 hours: renew it with `pnpm ticket heartbeat <n>`. When your PR opens, `pnpm ticket pr <n> <url>` attaches it and the claim stops expiring. `AGENTS.md`, "Agent threads", lists every command.

Only comments by people who can push count as claims. In the shared checkout, your claim carries the start of your thread's id, so two threads there don't take each other's.

## Move the board label

User-facing features carry a board label that usewaft.app/ideas reads. It moves with the work:

| Label      | When                                                                                          |
| ---------- | --------------------------------------------------------------------------------------------- |
| `planned`  | Set when the issue is filed.                                                                  |
| `building` | When its first PR opens: `gh issue edit <n> --remove-label planned --add-label building`.     |
| `done`     | After a release ships it, not when the PR merges: `--remove-label building --add-label done`. |

Fixes and internal work (docs, CI, refactors) have no board label; leave them without one.

## Close it

Write `Closes #<n>` in the PR body, so the merge closes the issue. If the PR does only part of the issue, write `Part of #<n>` and say on the issue what is left.

If an item in the spec is wrong, already done or impossible, say so in the PR body with the reason. Don't drop it silently.

## Hand it back

If you are blocked, or your session must stop before the work is done, release the issue so another agent can take it:

```sh
pnpm ticket release <n> --reason "<what is done, the branch or PR it is on, and what blocks the rest>"
```

If the block is a question for the owner, also add `needs-info` (or `ready-for-human` for an account, purchase, hardware or decision) and remove `ready-for-agent`.
