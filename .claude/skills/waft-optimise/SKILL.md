---

name: waft-optimise
description: Make Waft faster or smaller with one measured fix per PR. Use when a scheduled optimiser run starts, or when asked to speed up a timing or shrink a size or count from `pnpm bench`.
---

# Optimise Waft

One run, one fix, proven by `pnpm bench`. Read `docs/performance.md` first: it says what each
metric measures and how much a timing swings.

1. **Check the limit.** At most 2 optimiser PRs a week: count PRs titled `perf(` opened in the last
   7 days (`gh pr list --state all --search "perf( in:title created:>=YYYY-MM-DD"`). At 2, stop
   and say so. Done when you know you are under the limit.
2. **Pick the target.** In order: an open issue titled `Bench regression:`; then the metric the
   nightly history (`~/.cache/waft-bench/history.jsonl`, last line) shows furthest from what the
   code should manage; without a history, run `pnpm bench net counts`. Skip a metric an open PR
   already works on. Done when you can name the metric, its value, and the code path that spends it.
3. **Find the cost.** Read that path and measure it with small sizes (`BENCH_RUNS=1
   BENCH_SEND_MIB=64 BENCH_FILES=1000`). Done when you can point at the lines that cost the time,
   bytes or round trips.
4. **Make one fix**, the smallest that removes that cost, on a branch from `origin/main` in your
   own worktree.
5. **Prove it.** Run `pnpm bench <group> --compare origin/main` at default sizes. Keep the fix
   only when the target improves by 10% or more (20% for a timing on a busy PC) and no budget
   metric gets worse. When a budget metric improved, lock it in with
   `pnpm bench <group> --accept "<what changed>"`: a lower budget needs no person. Done when the
   table shows the gain, or when you have dropped the fix and written why on the issue.
6. **Ship it.** `pnpm check:all` green, then a PR titled `perf(<area>): <metric> <before> →
   <after>` with the compare table and the cause in two sentences. Turn on auto-merge:
   `gh pr merge <n> --auto --squash`. A raised budget turns CI's budgets check red until the owner
   adds the `budget-accepted` label, so such a PR waits for them by design.
