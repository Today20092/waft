# Issues: claiming, labels and handing back

Waft's work lives in GitHub issues on `Today20092/waft`. One feature or fix is one issue and one PR (`AGENTS.md`, "Features and the website"). This page says how an agent takes an issue, keeps its labels right, and lets go of it. Checking for branches and PRs already in flight is in [`../branch-workflow.md`](../branch-workflow.md).

## Pick an issue

The triage labels say who can take an issue:

| Label             | Meaning                                                                                                                                            |
| ----------------- | -------------------------------------------------------------------------------------------------------------------------------------------------- |
| `ready-for-agent` | Fully specified. An agent can take it without asking anything.                                                                                     |
| `ready-for-human` | Needs the owner: an account, a purchase, hardware or a decision. Don't take it; you may do the parts around it and say what is left for the owner. |
| `needs-info`      | Blocked on a question in the issue. Don't start; answer the question if you can, or wait.                                                          |

An issue with none of these has not been triaged. Take it only when the owner asks you to.

## Claim it

Before you claim, check that nobody owns it:

```sh
gh issue view <n> --json assignees,title --jq '.assignees[].login'
gh pr list --search "<n> in:body"
```

If it has another assignee or an open PR, build on that work or leave it (`../branch-workflow.md`). If it is free, claim it:

```sh
gh issue edit <n> --add-assignee @me
```

**This is your session's first write**: run it before you create a branch, edit a file or open a PR. The assignee is how other agents see the issue is taken, so claim before anything else.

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

If you are blocked, or your session must stop before the work is done, unclaim the issue so another agent can take it:

```sh
gh issue edit <n> --remove-assignee @me
gh issue comment <n> --body "<what is done, the branch or PR it is on, and what blocks the rest>"
```

If the block is a question for the owner, also add `needs-info` (or `ready-for-human` for an account, purchase, hardware or decision) and remove `ready-for-agent`.
