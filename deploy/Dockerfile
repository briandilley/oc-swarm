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
RUN cargo build --release --locked -p swarm-server

FROM scratch
COPY --from=build /src/target/release/swarm-server /swarm-server
COPY --from=agent /agent-daemon.mjs.gz /agent-daemon.mjs.gz
ENV SWARM_AGENT_PROGRAM=/agent-daemon.mjs.gz
USER 65532:65532
ENTRYPOINT ["/swarm-server"]
