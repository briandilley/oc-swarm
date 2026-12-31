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
# The licenses of what is in there. OpenCode's package comes without its own.
COPY deploy/licenses/opencode.txt /get/
RUN mkdir -p /image/usr/share/doc /image/usr/share/common-licenses && \
  cp -r /usr/share/doc/libc6 /usr/share/doc/libgcc-s1 /usr/share/doc/libstdc++6 /image/usr/share/doc/ && \
  cp -L /usr/share/common-licenses/GPL-2 /usr/share/common-licenses/GPL-3 /usr/share/common-licenses/LGPL-2.1 \
    /usr/share/common-licenses/LGPL-3 /image/usr/share/common-licenses/ && \
  { echo "OpenCode $(cat /image/swarm/version), https://github.com/anomalyco/opencode, made with Bun, https://bun.sh/docs/project/licensing"; \
    echo; cat opencode.txt; printf '\n%s\n' "Debian's libraries, with licenses in /usr/share/doc and the source at:"; \
    dpkg-query -W -f '${Package} ${Version}: https://snapshot.debian.org/package/${source:Package}/${source:Version}/\n' \
      libc6 libgcc-s1 libstdc++6; echo; } > /opencode.txt
COPY plugin/package.json /image/swarm/plugin/
COPY plugin/src /image/swarm/plugin/src
# Each person has a Linux user there, and a copy of the source can have stricter rights.
RUN chmod -R a+rX /image

FROM rust:1.95-alpine AS keeper
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
RUN cargo build --release --locked -p swarm-phones
COPY LICENSE ./
COPY deploy/licenses deploy/licenses
COPY --from=opencode /opencode.txt /
RUN ./deploy/licenses/crates swarm-phones > /crates.txt && cat LICENSE /opencode.txt /crates.txt > /licenses.txt

FROM scratch
COPY --from=opencode /image /
COPY --from=keeper /src/target/release/swarm-phones /swarm-phones
COPY --from=keeper /licenses.txt /licenses.txt
ENTRYPOINT ["/swarm-phones"]
