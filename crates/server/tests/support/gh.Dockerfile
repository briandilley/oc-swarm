# The image from git.Dockerfile, and the real `gh`. Alpine has a current one.
FROM swarm-test-git-hosts
RUN /sbin/apk add -q --no-cache github-cli
