# The container in which each person has an OpenCode for their phones. It has nothing but that, our plugin and the
# keeper: no shell, no Git and no other program. ADR 0057 says why.
FROM node:24-slim AS opencode
WORKDIR /get
# The version that the plugin's tests run with, checked against the same sums.
COPY plugin/package.json plugin/package-lock.json ./
RUN npm ci --no-audit --no-fund --ignore-scripts
# On x86, the one that also runs on older processors.
RUN set -e; mkdir -p /image/bin /image/swarm /image/people; \
  kind=$(node -p 'process.arch === "x64" ? "x64-baseline" : process.arch'); \
  cp "node_modules/@opencode/cli-linux-$kind/bin/opencode" /image/bin/opencode; \
  for library in $(ldd /image/bin/opencode | grep -o '/[^ ]*'); do \
    mkdir -p "/image$(dirname "$library")"; cp -L "$library" "/image$library"; \
  done; \
  node -p 'require("./node_modules/@opencode/cli/package.json").version' > /image/swarm/version; \
  echo '{ "update": "disable", "plugins": ["/swarm/plugin"], "permissions": [{ "action": "*", "resource": "*", "effect": "deny" }] }' \
    > /image/swarm/opencode.json
COPY plugin/package.json /image/swarm/plugin/
COPY plugin/src /image/swarm/plugin/src

FROM rust:1.95-alpine AS keeper
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
RUN cargo build --release --locked -p swarm-phones

FROM scratch
COPY --from=opencode /image /
COPY --from=keeper /src/target/release/swarm-phones /swarm-phones
ENTRYPOINT ["/swarm-phones"]
