# Tools that agents use in sandboxes: Git, GitHub's `gh` and what is often needed to build programs.
# ./deploy/host downloads the image `swarm-tools`, or makes it from this if there is none. This makes it again, with newer
# tools: docker build --pull -t swarm-tools - < deploy/tools.Dockerfile
FROM buildpack-deps:stable-scm
ADD https://cli.github.com/packages/githubcli-archive-keyring.gpg /etc/apt/keyrings/github.gpg
# Not with --chmod above, because Docker 20 ignores that for downloads.
RUN chmod 644 /etc/apt/keyrings/github.gpg && \
    echo "deb [signed-by=/etc/apt/keyrings/github.gpg] https://cli.github.com/packages stable main" \
      > /etc/apt/sources.list.d/github.list && apt-get update && apt-get install -y gh && \
    { echo "GitHub's gh: see gh licenses. Debian's packages, with licenses in /usr/share/doc and the source at:"; \
      dpkg-query -W -f '${Package} ${Version}: https://snapshot.debian.org/package/${source:Package}/${source:Version}/\n'; } \
      > /licenses.txt
