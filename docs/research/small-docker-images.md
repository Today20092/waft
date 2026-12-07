# Small Docker images for waft-holder

Question: how should `waft-holder` (the headless daemon in [#291](https://github.com/Today20092/waft/issues/291)) ship as a Docker image that is tiny on disk and in RAM, and that a coding agent can install correctly? And what is the "Docker Roast" tool the user remembers?

Checked 2026-12-07 against Waft's code at `main` (3c9a328), iroh 1.6.0, tokio 1.54.1, and the tools' own repos and docs linked below.

**Short answer:** build one fully static `x86_64`/`aarch64` musl binary with mimalloc as its allocator, cross-compiled on the build machine with `cargo-zigbuild`, and copy it into `gcr.io/distroless/static-debian13:nonroot`. That base is about 2 MiB, needs no registry login, runs on amd64, arm64 and 32-bit arm (Raspberry Pi), and already has CA certificates, tzdata, `/tmp` and a non-root user (uid 65532). The image will be the binary plus about 2 MiB. Post-hoc minifiers (SlimToolkit/Mint) gain nothing on a static binary. A health check needs a `waft-holder health` subcommand, because the image has no shell or curl.

**"Docker Roast":** no tool with exactly that name shows up. The likely match is **droast** ([immanuwell/dockerfile-roast](https://github.com/immanuwell/dockerfile-roast)), an MIT-licensed Dockerfile _linter_ "that actually has opinions". It lints the Dockerfile; it doesn't shrink images. To make an image smaller the user may be thinking of SlimToolkit (now called Mint).

## 1. "Docker Roast" is droast, a Dockerfile linter

### Verified

- Searches for "Docker Roast", "docker-roast" and "dockerroast" find no image tool with that name. The closest is the repo `immanuwell/dockerfile-roast`, whose CLI is `droast`. Its description: "a dockerfile linter that actually has opinions" ([README](https://github.com/immanuwell/dockerfile-roast)).
- MIT, 1.1k stars, created 2026-04-12, latest release 1.8.0 on 2026-11-28 ([repo](https://github.com/immanuwell/dockerfile-roast), [releases](https://github.com/immanuwell/dockerfile-roast/releases)). It installs with `cargo install dockerfile-roast`, Homebrew, a Docker image (`immanuwell/droast`, also on GHCR), a GitHub Action, and VS Code and Neovim extensions ([README](https://github.com/immanuwell/dockerfile-roast)).
- It checks the Dockerfile text, not the built image. Rules relevant here: DF011 "Use multi-stage builds when they reduce the final image", DF020 "Set an explicit non-root `USER`", DF041 "Keep only one effective `HEALTHCHECK`" ([DOCS.md](https://github.com/immanuwell/dockerfile-roast/blob/main/DOCS.md)). It can import a Hadolint config and run in Hadolint-compatible mode ([README](https://github.com/immanuwell/dockerfile-roast)).

### What Waft takes from it

droast is a cheap CI check for the holder's Dockerfile (non-root user, pinned bases, one health check). It doesn't make the image smaller. Use it alongside `dive` (§2), which measures the built image.

## 2. Tools that shrink or inspect images

| Tool                                         | What it does                                                                                                                                                              | Licence             | Status                                                                                                                                                                                                                                                                                                                                        |
| -------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **SlimToolkit → Mint** (`slim`, then `mint`) | Runs the container, watches what it touches, throws the rest away ("minify it by up to 30x") ([slim README](https://github.com/slimtoolkit/slim))                         | Apache-2.0          | `slimtoolkit/slim` last released 1.40.11 on 2024-02-02. The project was renamed **Mint** because SlimToolkit "was too similar to a commercial company name", a CNCF requirement ([mint README](https://github.com/mintoolkit/mint)); Mint's latest release is 1.41.8 on 2025-12-12 ([releases](https://github.com/mintoolkit/mint/releases)). |
| **dive**                                     | Shows each layer and wasted space; `CI=true dive` fails a build below `lowestEfficiency` or above `highestWastedBytes` ([README](https://github.com/wagoodman/dive))      | MIT                 | Active (pushed 2026-12-07); latest release v0.13.1, 2025-03-29.                                                                                                                                                                                                                                                                               |
| **Docker Scout**                             | Builds an SBOM and matches it against vulnerability data. A security tool, not a shrinker. The Personal plan covers 1 repository ([docs](https://docs.docker.com/scout/)) | Proprietary service | Active.                                                                                                                                                                                                                                                                                                                                       |

### Verified

- Slim's own examples show where it helps: big distro bases. "from rust:1.31 - 2GB => 14MB", but only "1.83X" on `node:distroless` and "3.32X" on `python2.7:distroless` ([slim README, Minification Examples](https://github.com/slimtoolkit/slim)).
- It relies on dynamic analysis and probing; some stacks "require advanced container probing to make sure that all dynamically loaded components are detected", and `--include-path` may be needed ([mint README](https://github.com/mintoolkit/mint)).

### What Waft takes from it

**Inference:** a static binary on a 2 MiB base leaves Mint nothing to remove, and its probing could drop a path the holder only touches rarely (for example the TLS roots on the first relay connection). Skip it. Use `dive` in CI to keep the image honest.

## 3. Base images compared

Sizes are each base's own published figures. The holder's binary comes on top and isn't measured yet (§8).

| Base                                | Base size                                                                                                    | CA certs                  | Non-root user                         | tzdata     | Shell                         | Licence / access                                                                                           | Arches                                                                        |
| ----------------------------------- | ------------------------------------------------------------------------------------------------------------ | ------------------------- | ------------------------------------- | ---------- | ----------------------------- | ---------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------- |
| `scratch`                           | 0: "no-op", adds no layer ([Docker docs](https://docs.docker.com/build/building/base-images/))               | no                        | no `/etc/passwd`; numeric `USER` only | no         | no                            | n/a                                                                                                        | any                                                                           |
| `gcr.io/distroless/static-debian13` | "around 2 MiB" ([README](https://github.com/GoogleContainerTools/distroless))                                | yes                       | `nonroot` tag, uid 65532              | yes        | no; `:debug` tags add busybox | Apache-2.0 repo, public, no login                                                                          | amd64, arm64, arm, s390x, ppc64le, riscv64                                    |
| `gcr.io/distroless/cc-debian13`     | not published; static + glibc, libssl, libgcc                                                                | yes                       | same                                  | yes        | same                          | same                                                                                                       | same                                                                          |
| `cgr.dev/chainguard/static`         | Rust hello-world example 3.98 MB ([overview](https://images.chainguard.dev/directory/image/static/overview)) | yes (`SSL_CERT_FILE` set) | default user 65532                    | not stated | no                            | free tier: `:latest`/`:latest-glibc` only; other tags need contact                                         | see SBOM                                                                      |
| Docker Hardened Images              | not published for a static base                                                                              | yes                       | non-root by default                   | —          | distroless variants           | Apache-2.0, but pulls need `docker login dhi.io` ([get started](https://docs.docker.com/dhi/get-started/)) | Alpine and Debian bases, glibc and musl ([DHI](https://docs.docker.com/dhi/)) |
| `alpine`                            | "~5 MiB" ([distroless README](https://github.com/GoogleContainerTools/distroless))                           | package                   | create one                            | package    | yes (busybox)                 | not checked                                                                                                | not checked                                                                   |

### Verified

- `distroless/static` holds "ca-certificates, A /etc/passwd entry for a root user, A /tmp directory, tzdata"; `base` adds glibc and libssl; `cc` adds libgcc1 on top of `base` ([base/README.md](https://github.com/GoogleContainerTools/distroless/blob/main/base/README.md), [cc/README.md](https://github.com/GoogleContainerTools/distroless/blob/main/cc/README.md)). The `nonroot` user is uid 65532 ([common/variables.bzl](https://github.com/GoogleContainerTools/distroless/blob/main/common/variables.bzl)).
- Distroless has no shell, so `ENTRYPOINT` must use the exec (JSON array) form. The `:debug` and `:debug-nonroot` tags add a busybox shell ([README](https://github.com/GoogleContainerTools/distroless)). It is based on Debian 13 (trixie) ([README](https://github.com/GoogleContainerTools/distroless)).
- Chainguard `static`: "a single user `nonroot` with uid `65532`", no apk, no shell, default user 65532, `SSL_CERT_FILE=/etc/ssl/certs/ca-certificates.crt` ([overview](https://images.chainguard.dev/directory/image/static/overview), [specifications](https://images.chainguard.dev/directory/image/static/specifications)). The free page says "Need access to a specific tag? Contact us", and advises pinning by digest ([overview](https://images.chainguard.dev/directory/image/static/overview)).
- Packages inside Chainguard `static` carry Apache-2.0, CC-PDDC, LGPL-2.1-or-later, MIT and MPL-2.0 ([overview](https://images.chainguard.dev/directory/image/static/overview)).
- DHI's Community tier is free under Apache 2.0 with non-root, distroless variants ([DHI](https://docs.docker.com/dhi/)), but the quickstart starts with `docker login dhi.io` using a Docker account ([get started](https://docs.docker.com/dhi/get-started/)).
- A numeric `USER <UID>[:<GID>]` is valid. "When the user doesn't have a primary group then the image ... will be run with the `root` group", so give the GID too ([Dockerfile reference, USER](https://docs.docker.com/reference/dockerfile/#user)).

### Licences

- Build tools never ship in the binary, so `deny.toml` doesn't apply to them; all are permissive anyway: droast MIT, Slim/Mint Apache-2.0, dive MIT, cargo-chef Apache-2.0, cargo-zigbuild MIT, cross Apache-2.0 (GitHub licence metadata of each repo).
- **Flag:** a published image redistributes its base layer. distroless and Chainguard bases contain Debian or Wolfi packages under their own licences (Chainguard lists LGPL-2.1-or-later and MPL-2.0, see above). They aren't linked into Waft, so this doesn't touch Waft's MIT OR Apache-2.0 code, but the image should point to the base's SBOM. `scratch` avoids this entirely.

## 4. Rust specifics

### Waft today

- Root `Cargo.toml` `[profile.release]` sets `opt-level = "s"` and `lto = true`, and nothing else; `[profile.perf]` inherits it with `lto = false`. So `codegen-units` is 16, `strip` is `"none"`, `panic` is `"unwind"` (Cargo's release defaults, [Cargo book](https://doc.rust-lang.org/cargo/reference/profiles.html#release)). No crate sets a `#[global_allocator]`.
- TLS uses ring with rustls everywhere (`rustls`, `tokio-rustls`, `rcgen` in [crates/waft-core/Cargo.toml](../../crates/waft-core/Cargo.toml)); there is no OpenSSL or aws-lc in `Cargo.lock`.
- **The binary needs no CA file.** iroh's default root store is `Mode::EmbeddedWebPki`, "a compiled-in copy of the root certificates trusted by Mozilla" ([iroh-relay/src/tls.rs#L30-L62](https://github.com/n0-computer/iroh/blob/v1.6.0/iroh-relay/src/tls.rs#L30-L62)), and Waft's own client for api.usewaft.app is "built on webpki roots and ring, as iroh's relay client is" ([src-tauri/src/usage.rs](../../src-tauri/src/usage.rs)). The holder should reuse that client.

### musl or glibc

- musl links statically and is MIT: "Binaries statically linked with musl have no external dependencies, even for features like DNS lookups" ([about musl](https://musl.libc.org/about.html)).
- Both `x86_64-unknown-linux-musl` and `aarch64-unknown-linux-musl` are Tier 2 with host tools, on musl 1.2.5 ([rustc platform support](https://doc.rust-lang.org/rustc/platform-support.html)). The C runtime link mode follows the `crt-static` target feature ([Rust reference, linkage](https://doc.rust-lang.org/reference/linkage.html)).
- ring "requires a C (but not C++) toolchain"; cross-compiling needs `TARGET_CC` and `TARGET_AR` ([ring BUILDING.md](https://github.com/briansmith/ring/blob/main/BUILDING.md)). ring's CI builds `aarch64-unknown-linux-musl`, `armv7-unknown-linux-musleabihf` and `x86_64-unknown-linux-musl` ([ring ci.yml](https://github.com/briansmith/ring/blob/main/.github/workflows/ci.yml)).
- **musl's allocator is slow.** ripgrep's author: musl's allocator "appears to be substantially worse" than glibc's and "slow[s] down ripgrep quite a bit", so ripgrep uses jemalloc on 64-bit musl only ([ripgrep main.rs#L19-L40](https://github.com/BurntSushi/ripgrep/blob/248ec5d50573f25117ae3a65a74658f1870a6920/crates/core/main.rs#L19-L40)). musl 1.2.1 replaced its old allocator with "mallocng", which returns freed memory "on a much finer granularity" ([musl releases](https://musl.libc.org/releases.html)): good for RAM, not built for speed.
- **The fix is one line:** `#[global_allocator] static GLOBAL: MiMalloc = MiMalloc;` with the `mimalloc` crate (MIT; needs a C compiler) ([mimalloc_rust README](https://github.com/purpleprotocol/mimalloc_rust)); mimalloc itself is MIT ([microsoft/mimalloc](https://github.com/microsoft/mimalloc)). `tikv-jemallocator` is MIT/Apache-2.0 ([Cargo.toml](https://github.com/tikv/jemallocator/blob/main/jemallocator/Cargo.toml)), but its CI tests `x86_64-unknown-linux-musl` and not `aarch64-unknown-linux-musl` ([README, Platform support](https://github.com/tikv/jemallocator)). For a Pi, that tips it to mimalloc.
- **Flag:** musl.libc.org lists advisories for "all releases through 1.2.5" (CVE-2025-26519) and "through 1.2.6" (CVE-2026-107891, `regcomp` with untrusted regular expressions) ([musl.libc.org](https://musl.libc.org/)). Rust's targets bundle musl 1.2.5, so image scanners may flag the binary. **Not checked:** whether Rust patches its bundled copy; Waft's Rust code doesn't call `regcomp` or `iconv` directly.
- The glibc alternative: a `*-linux-gnu` binary on `distroless/cc-debian13`, with glibc's malloc and no allocator crate. `cargo-zigbuild` can target an old glibc (`--target aarch64-unknown-linux-gnu.2.17`), but static glibc "is **not supported** ... Use a `*-musl` target instead if you need a fully static binary" ([cargo-zigbuild README](https://github.com/rust-cross/cargo-zigbuild)).

### Cross-compiling amd64 and arm64

- Docker's docs warn that QEMU emulation "can be much slower than native builds, especially for compute-heavy tasks like compilation", and suggest cross-compiling in a multi-stage build instead ([multi-platform builds](https://docs.docker.com/build/building/multi-platform/)). The build stage runs on `$BUILDPLATFORM` and reads `$TARGETARCH` ([Dockerfile reference, automatic platform ARGs](https://docs.docker.com/reference/dockerfile/#automatic-platform-args-in-the-global-scope)).
- `cargo-zigbuild` uses Zig as the C compiler and linker, which covers ring's and mimalloc's C code for both targets; it publishes a Docker image `ghcr.io/rust-cross/cargo-zigbuild` ([README](https://github.com/rust-cross/cargo-zigbuild)).

### Fast rebuilds

- **BuildKit cache mounts:** Docker's Rust example caches `target/` and a single `CARGO_HOME` (`RUN --mount=type=cache,target=/app/target/ --mount=type=cache,target=/var/cache/cargo CARGO_HOME=/var/cache/cargo cargo build`) ([optimize cache](https://docs.docker.com/build/cache/optimize/)). Cache-mount contents aren't part of the image, so copy the binary out of `target/` in the same `RUN`.
- **cargo-chef:** `cargo chef prepare` writes a `recipe.json` of the dependency skeleton, and `cargo chef cook --release` builds only dependencies, cached as a normal layer until `recipe.json` changes ([cargo-chef README](https://github.com/LukeMathWalker/cargo-chef)). Its musl example passes `--target x86_64-unknown-linux-musl` to both `cook` and `build` (same README). Layers survive in a registry cache on CI runners, where local cache mounts don't.

### Release profile for size

From the [Cargo book](https://doc.rust-lang.org/cargo/reference/profiles.html):

- `opt-level = "s"` optimises for size; `"z"` also turns off loop vectorisation. "It is recommended to experiment" (Waft already uses `"s"`).
- `lto = true` is "fat" LTO across all crates (already set).
- `codegen-units`: the release default is 16; fewer units allow more optimisation at slower builds.
- `strip = true` equals `strip = "symbols"`; the default is `"none"`.
- `panic = "abort"`: "Terminate the process upon panic."

**Inference:** add a `[profile.holder]` that inherits `release` with `codegen-units = 1` and `strip = true`, so the desktop release isn't changed. Leave `panic = "abort"` out until it's measured: it turns any panic in any task into a daemon exit, which the restart policy then hides.

## 5. Keeping RAM low

### Verified

- tokio's multi-thread runtime starts one worker per core: "The default value is the number of cores available to the system", overridable by `TOKIO_WORKER_THREADS` or `Builder::worker_threads` ([tokio Builder](https://docs.rs/tokio/latest/tokio/runtime/struct.Builder.html#method.worker_threads)). The count comes from `std::thread::available_parallelism`, which reads cgroup quotas on Linux but may overcount when it can't query them ([std docs](https://doc.rust-lang.org/std/thread/fn.available_parallelism.html)).
- Blocking-pool threads (file I/O, DNS) default to a cap of 512 and exit after 10 seconds idle ([tokio Builder](https://docs.rs/tokio/latest/tokio/runtime/struct.Builder.html#method.max_blocking_threads)).

### To measure, not found in primary sources

- Resident memory of an idle holder, and while serving one send, with 1, 2 and default worker threads (or a `current_thread` runtime).
- The iroh-blobs fs store's memory and file-handle use with many held sends. I found no n0 doc on tuning it.
- mimalloc versus the musl default versus a glibc build, both RSS and send speed (`pnpm bench net` style).

## 6. Agent-friendly install

### Verified

- `HEALTHCHECK CMD` takes a shell command or an exec array; exit 0 is healthy and 1 unhealthy; `--start-period` gives start-up time ([Dockerfile reference, HEALTHCHECK](https://docs.docker.com/reference/dockerfile/#healthcheck)). Compose's `healthcheck.test` takes `["CMD", ...]`; `CMD-SHELL` needs `/bin/sh` ([Compose workload spec](https://docs.docker.com/reference/compose-file/workload-spec/#healthcheck)), which distroless and scratch lack.
- Compose has `read_only` ("a read-only filesystem"), `user`, `tmpfs`, `cap_drop` and `security_opt: [no-new-privileges]` ([Compose container spec](https://docs.docker.com/reference/compose-file/container-spec/)).
- A new named volume is filled from the image's content at the mount path: "content at the target destination gets copied into a mounted volume if empty" ([volumes](https://docs.docker.com/engine/storage/volumes/)).
- Host networking shares the host's network stack, ignores `-p`, and is for Docker Engine on Linux ([host network driver](https://docs.docker.com/engine/network/drivers/host/)).

### What Waft takes from it

- **Health:** add `waft-holder health`, run in exec form. **Inference:** the daemon writes a heartbeat file under `/data` (or answers on a Unix socket), and `health` exits 1 if it is stale or the endpoint has no relay. No HTTP port, no curl.
- **Non-root, read-only root:** run as `65532:65532`, `read_only: true`, all state in the `/data` volume, a `tmpfs` at `/tmp` in case a dependency writes there. Create `/data` owned by 65532 in the image (`COPY --chown` from the build stage, since there is no shell to `chown`). **Not checked:** that the owner carries into a fresh named volume; test it.
- **Network:** iroh only needs outbound UDP and HTTPS, so the default bridge network works without published ports. LAN discovery (`iroh-mdns-address-lookup`, multicast) won't cross the bridge; `network_mode: host` gives it on Linux. Whether the holder needs LAN discovery is a product decision.
- **Config:** a TOML file mounted read-only plus `WAFT_*` environment variables that override it, and a `waft-holder config check` that prints the effective config, so an agent can verify its install.

### Sketch (not built or tested)

```dockerfile
# syntax=docker/dockerfile:1
FROM --platform=$BUILDPLATFORM ghcr.io/rust-cross/cargo-zigbuild:<pinned> AS build
ARG TARGETARCH
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/src/target \
    --mount=type=cache,target=/var/cache/cargo \
    T=$([ "$TARGETARCH" = arm64 ] && echo aarch64 || echo x86_64)-unknown-linux-musl && \
    rustup target add $T && \
    CARGO_HOME=/var/cache/cargo cargo zigbuild --profile holder -p waft-holder --target $T && \
    cp target/$T/holder/waft-holder /waft-holder && mkdir /data

FROM gcr.io/distroless/static-debian13:nonroot
COPY --from=build /waft-holder /usr/local/bin/waft-holder
COPY --from=build --chown=65532:65532 /data /data
VOLUME /data
USER 65532:65532
HEALTHCHECK --start-period=30s CMD ["/usr/local/bin/waft-holder", "health"]
ENTRYPOINT ["/usr/local/bin/waft-holder"]
CMD ["run", "--config", "/etc/waft-holder.toml"]
```

```yaml
services:
  waft-holder:
    image: ghcr.io/today20092/waft-holder:<version>
    restart: unless-stopped
    read_only: true
    user: "65532:65532"
    cap_drop: [ALL]
    security_opt: [no-new-privileges]
    tmpfs: [/tmp]
    volumes:
      - waft-data:/data
      - ./waft-holder.toml:/etc/waft-holder.toml:ro
    environment:
      TOKIO_WORKER_THREADS: "2"
    # network_mode: host   # Linux only: lets LAN discovery work
volumes:
  waft-data:
```

## 7. Recommendation

1. **Binary:** static musl for `x86_64` and `aarch64` (optionally `armv7` for 32-bit Pi OS), mimalloc as global allocator, a `holder` profile with `codegen-units = 1` and `strip = true`. One file that also runs on a Pi without Docker.
2. **Base:** `gcr.io/distroless/static-debian13:nonroot`, pinned by digest. It costs about 2 MiB over `scratch` and brings the user, `/tmp`, CA certs (for a proxy or a future system-roots option) and a `:debug-nonroot` variant for troubleshooting, with no login and every Pi arch. `scratch` is the fallback if 2 MiB matters; Chainguard (tag limits) and DHI (login) add friction for agent installs.
3. **Build:** cross-compile with `cargo-zigbuild` on `$BUILDPLATFORM` (no QEMU), cache mounts locally, cargo-chef or a registry cache on CI. `dive` and droast as CI checks.
4. **Run:** non-root, read-only root, one `/data` volume, config file plus env, `waft-holder health` in exec form.
5. **Skip:** SlimToolkit/Mint and Alpine; neither beats a static binary on distroless.

## 8. What to measure

- Image size per arch (`docker image ls`, `dive`), and the binary size with each profile change (`codegen-units = 1`, `strip`, `panic = "abort"`, `opt-level = "z"`). Hold it with a `pnpm bench` budget like the app's.
- Idle and busy RSS (`docker stats`) for musl+mimalloc, musl default and glibc on `cc`, on an amd64 box and a Raspberry Pi 4 or 5.
- Send throughput through the holder for the same three builds.
- Cold start to "relay connected" (sets `--start-period`).
- That a fresh named volume comes up writable by uid 65532, and that the holder works with `read_only: true`.

## Not verified / inferences

- **Inference:** that Mint would gain nothing; I didn't run it on a Waft build.
- **Inference:** the heartbeat design for `health`, the `holder` profile and both sketches. Nothing here is built.
- **Not checked:** whether jemalloc or mimalloc behave on Raspberry Pi kernels with 16 KiB pages; test on a Pi 5.
- **Not checked:** whether Rust patches its bundled musl for the advisories above.
- **Not checked:** distroless image licences package by package (only Chainguard publishes a summary on its page); read the SBOM before publishing.
- I dropped 2 secondary sources found while searching for "Docker Roast" (a Wasmer listing and a GitHub Marketplace news blog) in favour of the droast repo itself. Every link above was opened and checked.
