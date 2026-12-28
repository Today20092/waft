#!/usr/bin/env bash
# Everything CI's ci.yml checks, in one command: green here means green CI (bar the phone builds).
#   pnpm check:all
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
# Checked up front so a long run does not fail at the licence step.
command -v cargo-deny >/dev/null || { echo "check:all needs cargo-deny: run \`cargo install cargo-deny --locked\`" >&2; exit 1; }

# ring needs clang for wasm; CI's Linux runner has it on PATH.
llvm="C:/Program Files/LLVM/bin"
if [[ -d $llvm ]]; then
	export CC_wasm32_unknown_unknown="${CC_wasm32_unknown_unknown:-$llvm/clang.exe}"
	export AR_wasm32_unknown_unknown="${AR_wasm32_unknown_unknown:-$llvm/llvm-ar.exe}"
fi

step() { printf '\n== %s\n' "$*"; "$@"; }

step pnpm lint
step pnpm typecheck
step pnpm test
# Sizes (reported only) and connection budgets (bench/budgets.json); CI also measures wasm, desktop and android after building them.
step pnpm build
step pnpm bench web counts
# Needs Chromium once: pnpm exec playwright install chromium.
step pnpm e2e:gallery
# The transfer test needs a fresh browser core (an old public/wasm tests old code), so build it, then delete the output.
bindgen="C:/Users/User/.cache/waft-tools/bin/wasm-bindgen.exe"
if [[ -z ${WASM_BINDGEN:-} && -f $bindgen ]]; then export WASM_BINDGEN=$bindgen; fi
step pnpm build:wasm --dev
step pnpm e2e:transfer
rm -rf public/wasm
step cargo fmt --all --check
step cargo clippy --workspace --all-targets -- -D warnings
step cargo clippy -p waft-web -p waft-core --target wasm32-unknown-unknown -- -D warnings
step cargo test -p waft-core
step cargo test -p waft-holder
step cargo test -p waft
step pnpm bindings
step git diff --exit-code src/core/bindings.ts
# licences.yml.
step cargo deny check advisories licenses bans
for pkg in site services/api; do
	step pnpm -C "$pkg" check
	step pnpm -C "$pkg" test
done
step pnpm -C site build
printf '\nAll checks passed.\n'
