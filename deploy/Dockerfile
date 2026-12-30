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
COPY deploy/licenses /licenses
RUN node /licenses/packages.mjs . > /licenses.txt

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
COPY deploy/licenses /licenses
RUN node /licenses/packages.mjs . > /licenses.txt

# What the container `github` needs besides the keeper: GitHub's own `gh`, unchanged, and the authorities that vouch
# for GitHub. For another version, take both sums from its release, and check GitHub's proof of where it was built:
#   gh attestation verify gh_2.108.0_linux_amd64.tar.gz -R cli/cli
# The tests in crates/github then say whether the keeper still understands it.
FROM node:24-alpine AS github-files
RUN set -e; version=2.108.0; case $(uname -m) in \
    x86_64) kind=amd64 sum=09e70fd99387e52be0194131aafbac111d3404970ccc0a936f77654bba5f691e ;; \
    aarch64) kind=arm64 sum=46bb1b078dc84ce817b6a14dc1eeb3e1d7c7e6c16f61a84b73ed8a2f4466df02 ;; \
  esac; name=gh_${version}_linux_$kind; \
  wget -qO /tmp/gh.tar.gz "https://github.com/cli/cli/releases/download/v$version/$name.tar.gz"; \
  echo "$sum  /tmp/gh.tar.gz" | sha256sum -c -; tar -xzf /tmp/gh.tar.gz -C /tmp; \
  mkdir -p /github /run/github; chown 65532:65532 /run/github; \
  cp "/tmp/$name/bin/gh" /github/gh; cp /etc/ssl/certs/ca-certificates.crt /github/ca.pem; \
  { printf '\n%s\n\n' "GitHub's gh $version, https://github.com/cli/cli"; cat "/tmp/$name/LICENSE"; \
    HOME=/tmp GH_TELEMETRY=false /github/gh licenses; \
    printf '\n%s\n' "/github/ca.pem is Mozilla's list from Alpine's ca-certificates: MPL-2.0, https://mozilla.org/MPL/2.0/"; \
  } > /licenses.txt; rm -r /tmp/*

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
RUN cargo build --release --locked -p swarm-server -p swarm-github
# Most licenses of what is in there ask that their text comes along.
COPY LICENSE ./
COPY deploy/licenses deploy/licenses
COPY --from=pages /licenses.txt /pages.txt
COPY --from=agent /licenses.txt /agent.txt
COPY --from=github-files /licenses.txt /github.txt
RUN ./deploy/licenses/crates swarm-server swarm-github > /crates.txt && \
  cat LICENSE /crates.txt /pages.txt /agent.txt /github.txt > /licenses.txt

# The worker with everything that has to be next to it, for ./deploy/host. The server's images don't
# have this, so building those skips it.
FROM rust:1.95-alpine AS worker
RUN apk add --no-cache musl-dev curl
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
COPY --from=agent /src/target/sandbox/agent-daemon.mjs /host/
COPY LICENSE ./
COPY deploy/licenses deploy/licenses
COPY --from=agent /licenses.txt /agent.txt
ARG SWARM_VERSION=
ENV SWARM_VERSION=$SWARM_VERSION
# What Cargo has built stays on this computer, so that an update takes less time. It goes by the times of
# files, and another copy of this source can have older ones with something else in them.
RUN --mount=type=cache,id=swarm-worker-target,target=/src/target,sharing=locked \
  --mount=type=cache,id=swarm-worker-crates,target=/usr/local/cargo/registry,sharing=locked \
  find crates -type f -exec touch {} + && \
  cargo build --release --locked -p swarm-worker && ./crates/helper/build && \
  arch=$(uname -m) && cp target/release/swarm-worker "target/sandbox/swarm-helper-$arch" \
    "target/sandbox/rg-$arch" /host/ && strip /host/swarm-worker && \
  ./deploy/licenses/crates swarm-worker swarm-helper > /crates.txt && \
  cat LICENSE target/sandbox/rg-license.txt /crates.txt /agent.txt > /host/licenses.txt

FROM scratch AS host
COPY --from=worker /host /

# What the container `builder` needs: the source and the tests of the agent daemon, and the program
# from above. The daemon's packages come later, for whichever version someone tries. So does Anthropic's,
# whose license doesn't let anyone pass it on: nothing of it may be in an image that others download.
FROM agent AS builder-source
RUN rm -rf node_modules

FROM node:24-alpine AS license-texts
RUN apk add --no-cache spdx-licenses-text

FROM node:24-alpine AS builder-files
RUN apk add --no-cache git openssl
COPY --from=builder-source /src /swarm
# Alpine's packages come without the texts of their licenses.
COPY LICENSE /tmp/
COPY --from=license-texts /usr/share/spdx/text /tmp/texts
RUN cd /tmp && { cat LICENSE; printf '\n%s\n' "Node's license is in /usr/local/LICENSE. The other programs are Alpine's packages:"; \
  awk -F: '/^P:/ { name = $2 } /^V:/ { version = $2 } /^L:/ { license = $2 } \
    /^c:/ { print name " " version ": " license ", https://gitlab.alpinelinux.org/alpine/aports/-/tree/" $2 }' /lib/apk/db/installed; \
  for one in GPL-2.0-only GPL-3.0-only LGPL-2.1-only LGPL-3.0-only Apache-2.0 MPL-2.0 MIT BSD-2-Clause BSD-3-Clause Zlib curl; do \
    printf '\n%s\n%s\n\n' ---------------------------------------- "$one"; cat "texts/$one.txt" || exit 1; done; } > /licenses.txt && \
  rm -r LICENSE texts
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
COPY --from=build /licenses.txt /licenses.txt
# New volumes get the owner of these folders, and the server writes there. Both are empty.
COPY --from=builder-files --chown=65532:65532 /run/builder /run/builder
COPY --from=builder-files --chown=65532:65532 /run/builder /run/waiting-files
# The container `github` runs this instead of the server. So it needs no image of its own.
COPY --from=github-files /github /github
COPY --from=build /src/target/release/swarm-github /github/keeper
COPY --from=github-files --chown=65532:65532 /run/github /run/github
ENV SWARM_AGENT_PROGRAM=/agent-daemon.mjs.gz
# `./upgrade` reads from these which source fits the server that runs.
ARG SWARM_VERSION=
ARG SWARM_COMMIT=
LABEL org.opencontainers.image.version=$SWARM_VERSION org.opencontainers.image.revision=$SWARM_COMMIT
USER 65532:65532
ENTRYPOINT ["/swarm-server"]
