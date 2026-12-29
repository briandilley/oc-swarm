# Tools that agents use in sandboxes: Git, GitHub's `gh` and what is often needed to build programs.
# ./deploy/host makes the image `swarm-tools` from this if there is none. This makes it again, with newer
# tools: docker build --pull -t swarm-tools - < deploy/tools.Dockerfile
FROM buildpack-deps:stable-scm
ADD --chmod=644 https://cli.github.com/packages/githubcli-archive-keyring.gpg /etc/apt/keyrings/github.gpg
RUN echo "deb [signed-by=/etc/apt/keyrings/github.gpg] https://cli.github.com/packages stable main" \
      > /etc/apt/sources.list.d/github.list && apt-get update && apt-get install -y gh
