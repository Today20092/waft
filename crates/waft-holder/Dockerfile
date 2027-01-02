# waft-holder in a small image: one static binary, no shell. docs/headless-holder.md
#   docker build -f crates/waft-holder/Dockerfile -t waft-holder .
# Each architecture builds on itself (Alpine's Rust links musl statically), so CI
# uses an amd64 and an arm64 runner and no cross-compiler.
FROM rust:1.101-alpine@sha256:8d4d01b8a90fa378730b35ca7a07c6dae02c95a3b4ca5e4905807206f26ae997 AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p waft-holder \
    && install -D target/release/waft-holder /out/waft-holder \
    && mkdir /out/data

FROM gcr.io/distroless/static-debian13:nonroot@sha256:8ce6dd87e9823c5b48dcfb2c8604714ccb351ce59607327bcc4957448da279b5
LABEL org.opencontainers.image.source="https://github.com/Today20092/waft" \
      org.opencontainers.image.licenses="MIT OR Apache-2.0"
COPY --from=build /out/waft-holder /usr/local/bin/waft-holder
# A new volume takes its owner from here: there is no shell to change it later.
COPY --from=build --chown=65532:65532 /out/data /data
ENV WAFT_HOLDER_DATA_DIR=/data WAFT_HOLDER_CONFIG=/data/waft-holder.toml
VOLUME /data
USER 65532:65532
HEALTHCHECK --interval=30s --timeout=10s --start-period=60s CMD ["waft-holder", "health"]
ENTRYPOINT ["waft-holder"]
CMD ["run"]
