FROM node:24-alpine AS pages
WORKDIR /src/web
COPY web/package.json web/package-lock.json ./
RUN npm ci --no-audit --no-fund
COPY web ./
# The parts that both use.
COPY plugin/src ../plugin/src
# One of the tests uses it, and building checks those too.
COPY plugin/tests/model-server.ts ../plugin/tests/model-server.ts
RUN npm run build

# The agent daemon with OpenCode in it, which hosts get from the server. This stage keeps its source
# and tests, and the last one only takes the program.
FROM node:24-alpine AS agent
WORKDIR /src/agent
COPY agent/package.json agent/package-lock.json ./
RUN npm ci --no-audit --no-fund
COPY agent ./
COPY plugin/src ../plugin/src
# One of the tests uses it.
COPY plugin/tests/model-server.ts ../plugin/tests/model-server.ts
COPY crates/protocol ../crates/protocol
COPY crates/worker/src/claude.rs ../crates/worker/src/claude.rs
RUN node build.mjs && gzip -9 < ../target/sandbox/agent-daemon.mjs > /agent-daemon.mjs.gz

FROM rust:1.95-alpine AS build
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
# The server compares the packages of other OpenCode versions with ours.
COPY agent/package-lock.json agent/
COPY --from=pages /src/web/dist web/dist
# From `./version`, because Git's folder isn't here.
ARG SWARM_VERSION=
ENV SWARM_VERSION=$SWARM_VERSION
RUN cargo build --release --locked -p swarm-server

# The worker with everything that has to be next to it, for ./deploy/host. The server's images don't
# have this, so building those skips it.
FROM rust:1.95-alpine AS worker
RUN apk add --no-cache musl-dev curl
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
COPY --from=agent /src/target/sandbox/agent-daemon.mjs /host/
ARG SWARM_VERSION=
ENV SWARM_VERSION=$SWARM_VERSION
# What Cargo has built stays on this computer, so that an update takes less time. It goes by the times of
# files, and another copy of this source can have older ones with something else in them.
RUN --mount=type=cache,id=swarm-worker-target,target=/src/target,sharing=locked \
  --mount=type=cache,id=swarm-worker-crates,target=/usr/local/cargo/registry,sharing=locked \
  find crates -type f -exec touch {} + && \
  cargo build --release --locked -p swarm-worker && ./crates/helper/build && \
  arch=$(uname -m) && cp target/release/swarm-worker "target/sandbox/swarm-helper-$arch" \
    "target/sandbox/rg-$arch" /host/ && strip /host/swarm-worker

FROM scratch AS host
COPY --from=worker /host /

# What the container `builder` needs: the source and the tests of the agent daemon, and the program
# from above. The daemon's packages come later, for whichever version someone tries.
FROM agent AS builder-source
# Anthropic's license doesn't let anyone pass this on. So each installation gets its own from npm.
RUN node -e 'import("./tests/anthropic.mjs").then((all) => all.getPackage())' && \
  mv node_modules/.cache ../claude && rm -rf node_modules

FROM node:24-alpine AS builder-files
RUN apk add --no-cache git openssl
COPY --from=builder-source /src /swarm
# Nobody can read this program, only run it. Then Linux also keeps everything else in the container out
# of the process that it runs in. See `agent/builder.mjs`.
RUN chmod 711 /usr/local/bin/node && chmod -R a+rX /swarm && node /swarm/agent/builder.mjs check && \
  mkdir /run/builder && chown 65532:65532 /run/builder

# Everything in one layer, or it would have Node twice.
FROM scratch AS builder
COPY --from=builder-files / /
ENV PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
WORKDIR /work
USER 65532:65532
CMD ["node", "--disable-sigusr1", "/swarm/agent/builder.mjs"]

# The last one is the server.
FROM scratch
COPY --from=build /src/target/release/swarm-server /swarm-server
COPY --from=agent /agent-daemon.mjs.gz /agent-daemon.mjs.gz
# A new volume gets the owner of this folder, and the server makes a socket there.
COPY --from=builder-files --chown=65532:65532 /run/builder /run/builder
ENV SWARM_AGENT_PROGRAM=/agent-daemon.mjs.gz
# `./upgrade` reads from these which source fits the server that runs.
ARG SWARM_VERSION=
ARG SWARM_COMMIT=
LABEL org.opencontainers.image.version=$SWARM_VERSION org.opencontainers.image.revision=$SWARM_COMMIT
USER 65532:65532
ENTRYPOINT ["/swarm-server"]
