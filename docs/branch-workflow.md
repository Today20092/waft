# Branches and worktrees

Many agents and threads work on Waft at once. This page says how to avoid doing the same work twice, how to keep your own checkout, and how to clean up after a merge. Claiming the issue itself is in [`agents/issue-tracker.md`](agents/issue-tracker.md).

## 1. Look for work in flight

Before you make a branch, check whether someone is already on it:

```sh
gh pr list                                  # open PRs; add --search "<words>" to narrow
git fetch && git branch -r                  # remote branches, including ones with no PR yet
pnpm ticket status                          # claimed issues, their paths and PRs
```

Look for PRs and branches in the same area as your issue, not only ones that name its number. When you find one:

- **An open PR that does the job, or most of it:** build on it. Review it, fix what it lacks on its branch (or on a branch off it), and get it merged. Don't start over. A ready fix that sits unmerged while a release cuts is a bug of its own.
- **A remote branch with no PR:** read its commits (`git log origin/main..origin/<branch>`). If it is recent, start from it; if it is stale or superseded, say so on the issue and start fresh.
- **Another thread's claim:** leave the issue to it. A claim without a PR expires after 4 hours, and `pnpm ticket reap` clears it.

## 2. Make your own worktree

Never work in the shared checkout at the repo root: other threads use it, and `.claude/hooks/git-guard.mjs` blocks `checkout`, `switch`, `reset`, `stash` and `pull` there. Make a worktree off the latest `origin/main` instead:

```sh
git fetch
git worktree add ../waft-<n>-<slug> -b <type>/<n>-<slug> origin/main
```

`<type>` is the conventional-commit type of the work (`feat`, `fix`, `docs`, `perf`, `chore`). Inside a worktree a tool already made for you, branch with `git switch -c <type>/<n>-<slug> origin/main`.

`git worktree add` runs `.githooks/post-checkout`, which writes `.cargo/worktree.toml`, so each checkout gets its own build of the workspace crates (`waft-core`, `waft-web`, `waft`, `waft-holder`, and the `vendor/` forks) in the shared `CARGO_TARGET_DIR` and two worktrees don't rebuild over each other. In a checkout made some other way, or one whose file predates a crate, run `sh .githooks/post-checkout` once; `pnpm install` runs it too.

The stash stack is shared by every worktree. Set work aside with a WIP commit on your branch, not `git stash`.

### Handing work to another agent

One branch has one writer. When you hand an implementation to another agent (a subagent, a delegate, another thread), it owns the branch and its worktree until it reports back: don't edit, commit, rebase or push there meanwhile. To change course, message it, or stop it first and take the branch over.

Ask for this report, and check each line yourself before you build on it:

```text
Branch: <name>, pushed at <commit>       git ls-remote origin <name>
PR: <url>                                gh pr view <url>
Review: <what was run>; <n> findings: <fixed or dismissed, and why>
Checks: <commands run and their result>; CI <green, red or running>
Left: <what it didn't do or couldn't prove, or "nothing">
```

Work with a line missing is not done. "Should pass" is not a result.

## 3. Keep the branch current

If `main` moves and your PR conflicts, rebase onto it in your worktree and force-push your own branch:

```sh
git fetch && git rebase origin/main
git push --force-with-lease
```

## 4. Merge without switching anyone's checkout

### Who merges

Decided by the owner on 30 December 2026. It is the same rule as PeerDrop's.

**An agent merges a pull request of this repository** when every check on its head commit is green. An ordinary change needs no separate review.

**Two kinds of change need a review first:** security (cryptography, saved keys and secrets, pairing, codes, who may send or read, path checks) and the checks themselves (CI workflows, hooks, `deny.toml`, `pnpm check:*`, this rule). An agent that did not write the change reviews the head commit and comments on the pull request. The comment also answers: what can a stranger now do, read or skip that they could not before? Every "must fix" is fixed before the merge.

**Only the owner** decides on a pull request from a fork, a release, a tag, publishing, a deploy, a new version number of Waft, and a change to this rule.

A pull request that says it waits for something, such as a test on real phones, stays open until that is done. When two pull requests change the same lock file, update the second from `main` before you merge it: GitHub can call a merge clean and still leave the lock file incomplete.

### How

Open the PR with `Closes #<n>`, then turn on auto-merge:

```sh
gh pr merge <pr> --squash --auto
```

Leave out `--delete-branch` (`-d`): after the merge, gh switches the local checkout to `main`, which can be the shared one. The git guard hook blocks it.

## 5. Clean up merged branches

Once the PR is merged, delete its remote branch yourself:

```sh
git push origin --delete <branch>
```

Then remove your worktree and local branch from any checkout other than the one you remove:

```sh
git worktree remove ../waft-<n>-<slug>
git branch -D <branch>
```

Only delete branches you own, or ones whose PR is merged or closed. To find stale remote branches whose PR is merged:

```sh
gh pr list --state merged --limit 200 --json headRefName --jq '.[].headRefName' | sort -u > merged.txt
git branch -r --format='%(refname:lstrip=3)' | sort -u | comm -12 - merged.txt
```

Delete those with `git push origin --delete <branch>`. A branch with no PR at all may hold unfinished work: check its last commit date and the related issue before you delete it.

GitHub can delete head branches on merge by itself (Settings → General → "Automatically delete head branches"). It is off on this repo today; turning it on is the owner's call, and would make step 5's `git push origin --delete` unnecessary.

## 6. Builds and disk space on the owner's PC

`pnpm worktrees prune` lists finished worktrees and prints the command that removes them, and a nightly workflow does it (`AGENTS.md`, "Agent threads").

Cargo never deletes old builds. A daily Windows task, `Waft prune cargo target`, runs `C:/Users/User/.cache/waft-tools/prune-target.py`, which deletes build units untouched for 24 h. To free space sooner, pass a shorter age: `python C:/Users/User/.cache/waft-tools/prune-target.py 6`. It deletes nothing while any `cargo` or `rustc` runs, since an up-to-date dependency a running build needs looks idle.
