# Everyday tools, for a sandbox and for what they connect to. The key is only good for this.
FROM node:24-alpine
RUN apk add --no-cache git openssh postgresql17
RUN ssh-keygen -A && adduser -D git && echo 'git:*' | chpasswd -e
# Everyone's home in a sandbox.
RUN install -d -o node -g node /home/agent \
  && su node -c "cd /home/agent && mkdir -m 700 .ssh \
      && ssh-keygen -q -t ed25519 -N '' -f .ssh/id_ed25519 \
      && echo 'StrictHostKeyChecking accept-new' > .ssh/config" \
  && install -d -o git -m 700 /home/git/.ssh \
  && install -o git -m 600 /home/agent/.ssh/id_ed25519.pub /home/git/.ssh/authorized_keys
RUN su git -c "git init -q -b main ~/shop && cd ~/shop && echo cloned > page.txt && git add . \
      && git -c user.name=Alex -c user.email=alex@swarm.test commit -qm Start"
RUN install -d -o postgres /run/postgresql \
  && su postgres -c "initdb -A trust -D ~/data && echo 'host all all all trust' >> ~/data/pg_hba.conf"
