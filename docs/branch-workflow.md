# Branches and worktrees

Many agents and threads work on Waft at once. This page says how to avoid doing the same work twice, how to keep your own checkout, and how to clean up after a merge. Claiming the issue itself is in [`agents/issue-tracker.md`](agents/issue-tracker.md).

## 1. Look for work in flight

Before you make a branch, check whether someone is already on it:

```sh
gh pr list                                  # open PRs; add --search "<words>" to narrow
git fetch && git branch -r                  # remote branches, including ones with no PR yet
gh issue view <n> --comments                # assignee, linked PRs, status comments
```

Look for PRs and branches in the same area as your issue, not only ones that name its number. When you find one:

- **An open PR that does the job, or most of it:** build on it. Review it, fix what it lacks on its branch (or on a branch off it), and get it merged. Don't start over. A ready fix that sits unmerged while a release cuts is a bug of its own.
- **A remote branch with no PR:** read its commits (`git log origin/main..origin/<branch>`). If it is recent, start from it; if it is stale or superseded, say so on the issue and start fresh.
- **An assignee who is not you:** leave the issue to them unless it has had no activity for days; then ask on the issue first.

## 2. Make your own worktree

Never work in the shared checkout at the repo root: other threads use it, and `.claude/hooks/git-guard.mjs` blocks `checkout`, `switch`, `reset`, `stash` and `pull` there. Make a worktree off the latest `origin/main` instead:

```sh
git fetch
git worktree add ../waft-<n>-<slug> -b <type>/<n>-<slug> origin/main
```

`<type>` is the conventional-commit type of the work (`feat`, `fix`, `docs`, `perf`, `chore`). Inside a worktree a tool already made for you, branch with `git switch -c <type>/<n>-<slug> origin/main`.

`git worktree add` runs `.githooks/post-checkout`, which writes `.cargo/worktree.toml`, so each checkout gets its own build of the workspace crates (`waft-core`, `waft-web`, `waft`, `waft-holder`, and the `vendor/` forks) in the shared `CARGO_TARGET_DIR` and two worktrees don't rebuild over each other. In a checkout made some other way, or one whose file predates a crate, run `sh .githooks/post-checkout` once; `pnpm install` runs it too.

The stash stack is shared by every worktree. Set work aside with a WIP commit on your branch, not `git stash`.

## 3. Keep the branch current

If `main` moves and your PR conflicts, rebase onto it in your worktree and force-push your own branch:

```sh
git fetch && git rebase origin/main
git push --force-with-lease
```

## 4. Merge without switching anyone's checkout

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
