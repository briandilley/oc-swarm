# Runs as root in the virtual machine that `new_host.rs` starts. Alex adds this computer to the swarm as
# the page says, restarts it, updates it and removes it. The first start of the computer does the first
# half, and the second one the rest.
set -eu
place=/usr/local/lib/swarm-worker
state=/var/lib/swarm-worker
server=https://127.0.0.1:8080
said=/tmp/said

step() { echo "# $1 after $(cut -d ' ' -f 1 /proc/uptime) seconds"; }
wrong() {
  echo "WRONG: $1"
  tail -n 40 "$said" || :
  journalctl -q -n 30 -o cat -u swarm-worker
  docker ps -a
  [ -z "${sandbox-}" ] || ask GET "/sandboxes/$sandbox"
  exit 1
}
# What someone's browser asks the server.
ask() {
  method=$1 path=$2 && shift 2
  curl -ksS --fail-with-body -b /root/cookies -c /root/cookies -X "$method" -H 'sec-fetch-site: same-origin' \
    -H 'content-type: application/json' "$server/api$path" "$@"
}
wait_for() {
  tries=0
  until eval "$1"; do
    tries=$((tries + 1))
    [ "$tries" -lt "${2:-60}" ] || wrong "never: $1"
    sleep 1
  done
}
# Whoever isn't root has to read the service and enter the folders, or the next update takes the service for somebody else's.
rights_are_right() {
  one=$(find $place /etc/systemd/system/swarm-worker.service ! -type l \( ! -perm -444 -o -type d ! -perm -111 \))
  [ -z "$one" ] || wrong "not everyone may read $one"
  one=$(find $state -perm /077)
  [ -z "$one" ] || wrong "others may read $one"
}
is_online() { [ "$(ask GET "/hosts/$1" | jq .online)" = true ]; }
process() { systemctl show -p MainPID --value swarm-worker; }
version() { readlink $place/swarm-worker; }

# As Alex in a copy of the project. What they type comes first.
alex() {
  typed=$1 && shift
  printf '%s' "$typed" | runuser -l alex -c "cd oc-swarm && $*" > "$said" 2>&1
}
works() { alex "$@" || wrong "failed: $2"; }
fails() {
  words=$1 && shift
  ! alex "$@" || wrong "worked: $2"
  says "$words"
}
says() { tr '\n' ' ' < "$said" | grep -qF -- "$1" || wrong "doesn't say: $1"; }

# Where Docker would get packages from the internet, this stands in for it. It takes the next program from
# /tests/next, and does what is in /tests/meanwhile before.
stand_in() {
  cat > /usr/local/bin/docker <<'END'
#!/bin/sh
case " $* " in
  *" --target host "*)
    [ ! -f /tests/meanwhile ] || . /tests/meanwhile
    case " $* " in *" --build-arg SWARM_VERSION "*) echo "$SWARM_VERSION" > /tests/built/version ;; esac
    exec tar -C /tests/next -cf - . ;;
  *" -t swarm-tools "*) cat > /dev/null; exec /usr/bin/docker tag node:24-alpine swarm-tools ;;
esac
exec /usr/bin/docker "$@"
END
  chmod +x /usr/local/bin/docker
}
# The same program with something at its end, which changes nothing about what it does.
new_worker() { echo "$1" >> /tests/next/swarm-worker; }

start_server() {
  hostnamectl hostname tower
  printf '%s\n' '127.0.0.1 localhost' '127.0.1.1 tower' > /etc/hosts
  su postgres -c "psql -q" <<'END'
ALTER USER postgres PASSWORD 'test';
ALTER SYSTEM SET fsync = off;
SELECT pg_reload_conf() \g /dev/null
END
  mkdir -p /etc/swarm
  for key in encryption certificate; do od -An -N32 -tx1 /dev/urandom | tr -d ' \n' > /etc/swarm/$key; done
  cat > /etc/systemd/system/server.service <<'END'
[Unit]
After=postgresql.service
[Service]
Environment=DATABASE_URL=postgres://postgres:test@127.0.0.1:5432/postgres
Environment=SWARM_LISTEN=0.0.0.0:8080 SWARM_URL=https://127.0.0.1:8080 SWARM_CERTIFICATE_NAMES=localhost,127.0.0.1
Environment=SWARM_ENCRYPTION_KEY_FILE=/etc/swarm/encryption SWARM_CERTIFICATE_KEY_FILE=/etc/swarm/certificate
Environment=SWARM_WAITING_FILES=/var/lib/swarm-waiting-files
ExecStart=/tests/swarm-server
Restart=always
[Install]
WantedBy=multi-user.target
END
  systemctl daemon-reload
  systemctl enable -q --now server
  wait_for 'journalctl -q -o cat -u server | grep -q /setup/'
  link=$(journalctl -q -o cat -u server | grep -o '/setup/[^ ]*' | head -n 1)
  ask POST "$link" -d '{"username":"alex","password":"correct horse battery"}'
  person=$(ask GET /people | jq -r '.[0].id')
}

# As CI makes one for a version. Its checksum is in $tools after that.
publish_tools() {
  one=127.0.0.1:5000/tools:$1
  made=$(docker create "${2:-node:24-alpine}" true)
  docker commit --change "LABEL org.opencontainers.image.version=$1 org.opencontainers.image.revision=${revision:-$(git_as_alex "rev-parse v1.2.4^{commit}")}" \
    "$made" "$one" > /dev/null
  docker rm "$made" > /dev/null
  docker push -q "$one" > /dev/null
  tools=$(docker inspect -f '{{index .RepoDigests 0}}' "$one")
  tools=${tools#*@sha256:}
  docker image rm "$one" > /dev/null
}
# What the version from before had, as a host got it then.
has_tools() {
  docker pull -q "127.0.0.1:5000/tools@sha256:$1" > /dev/null
  docker tag "127.0.0.1:5000/tools@sha256:$1" swarm-tools
  docker image rm "127.0.0.1:5000/tools@sha256:$1" > /dev/null
}
tools_are() { [ "$(docker inspect -f '{{index .Config.Labels "org.opencontainers.image.version"}}' swarm-tools)" = "$1" ] || wrong "swarm-tools isn't from $1"; }

first_half() {
  mv /tests/project /home/alex/oc-swarm
  chown -R alex: /home/alex/oc-swarm
  install -d -o alex /tests/built
  alex '' 'git init -q . && git add . && git -c user.name=Alex -c user.email=alex@swarm.test commit -qm All &&
    git -c user.name=Alex -c user.email=alex@swarm.test tag -a -m Version v1.2.3'

  step "what is missing"
  fails "isn't a host yet" '' ./deploy/host
  gpasswd -d alex docker > /dev/null
  fails "sudo usermod -aG docker alex" '' ./deploy/host $server
  usermod -aG docker alex
  systemctl stop -q docker.socket docker
  fails "sudo systemctl enable --now docker" '' ./deploy/host $server
  systemctl start docker
  fails "Docker without root" '' DOCKER_HOST=unix:///run/user/1000/docker.sock ./deploy/host $server
  # Computers that this one isn't.
  instead() { printf '#!/bin/sh\n%s\n' "$2" > "/usr/local/bin/$1" && chmod +x "/usr/local/bin/$1"; }
  instead uname 'echo FreeBSD'
  fails "A host needs Linux or macOS. Nothing was changed." '' ./deploy/host $server
  instead uname '[ "$1" = -s ] && echo Linux || echo armv7l'
  fails "this Linux is for armv7l" '' ./deploy/host $server
  rm /usr/local/bin/uname
  mv /usr/local/bin/docker /tests/docker
  instead docker '[ "$1" != buildx ] && exec /tests/docker "$@"'
  fails "docker-buildx" '' ./deploy/host $server
  instead docker '[ "$1" = --version ] && echo "podman version 5.4.2"'
  fails "Podman" '' ./deploy/host $server
  mv /tests/docker /usr/local/bin/docker
  fails "server doesn't answer" '' ./deploy/host https://127.0.0.1:1
  fallocate -l 8G /much
  fails "Building needs 6 GB" '' ./deploy/host $server
  rm /much
  fails "The code isn't part of it" '' ./deploy/host $server a-code
  [ ! -e $place ] && [ ! -e $state ] || wrong "something is there already"

  step "a new copy between two versions"
  copy() { runuser -l alex -c "cd oc-swarm && git -c user.name=Alex -c user.email=alex@swarm.test $*"; }
  # The version before knows nothing of this. It only says how it was started, and what someone typed.
  printf '%s\n' '#!/bin/sh' 'read -r code; echo "older: $* $code"' > /home/alex/oc-swarm/deploy/host
  arch=$(docker version --format '{{.Server.Arch}}')
  { echo "OpenCode Swarm 1.2.4"; echo; for part in worker server builder phones tools; do
    echo "download $part $arch sha256:$(printf x | sha256sum | cut -d ' ' -f 1) 1000000"; done; } > /tmp/message
  chmod a+r /tmp/message
  copy "commit -qam Older"
  copy "tag -a -F /tmp/message v1.2.4"
  copy "checkout -q v1.2.3 -- deploy/host"
  copy "commit -qam Newer"
  copy "branch -M main"
  copy "init -q --bare ../origin.git"
  copy "remote add origin ../origin.git"
  copy "push -q origin main"
  newest=$(copy "rev-parse HEAD")
  stays() {
    fails "server doesn't answer" '' "${as-}" ./deploy/host https://127.0.0.1:1 "$@"
    ! grep -q "Taking version" "$said" && [ "$(copy "rev-parse HEAD")" = "$newest" ] || wrong "the copy was changed"
  }
  stays --build
  # As root, Git would leave files that Alex can't change.
  as=sudo
  stays
  as=
  [ -z "$(find /home/alex/oc-swarm ! -user alex)" ] || wrong "not all of the copy is Alex's any more"
  # Whoever has one of these had a host here before.
  for one in $place $state; do mkdir $one; stays; rmdir $one; done
  # Someone started a server here with sudo, so its keys are root's.
  install -d -m 700 /home/alex/oc-swarm/deploy/secrets
  echo 0123 > /home/alex/oc-swarm/deploy/secrets/encryption-key
  stays
  for one in start "start --build" "backup /home/alex/backups" "upgrade /home/alex/backups" "restore /home/alex/one.backup"; do
    fails "The keys of this server belong to root, in deploy/secrets. Nothing was changed. Run the same command with sudo." \
      '' ./deploy/$one
    [ "$(wc -l < "$said")" = 2 ] || wrong "it says more than that"
    [ "$(copy "rev-parse HEAD")" = "$newest" ] && [ ! -e /home/alex/backups ] || wrong "something was changed"
  done
  # This doesn't need the keys. But there is a server, so the copy stays as it is.
  fails "Nothing can be downloaded, because this copy has changes that are in no published version." '' ./deploy/download
  ! grep -q "Taking version" "$said" && [ "$(copy "rev-parse HEAD")" = "$newest" ] || wrong "the copy was changed"
  # Root gets past that.
  fails "Say which backup" '' sudo ./deploy/restore
  rm -r /home/alex/oc-swarm/deploy/secrets
  works 'the code
' ./deploy/host $server --fingerprint 3f9a --no-tools
  says "Taking version 1.2.4, because"
  says "older: $server --fingerprint 3f9a --no-tools the code"
  [ "$(copy "rev-parse HEAD")" = "$(copy "rev-parse v1.2.4^{commit}")" ] || wrong "the copy has another version"

  step "updates with sudo in Alex's copy"
  is_alexs() {
    [ -z "$(find /home/alex/oc-swarm -path '*/deploy/secrets' -prune -o ! -user alex -print)" ] || wrong "not all of the copy is Alex's any more"
  }
  copy "reset -q --hard origin/main"
  # The next version only says how its upgrade was started.
  runuser -l alex -c 'git clone -q -b main origin.git next && cd next && git config user.name Alex && git config user.email alex@swarm.test
    printf "%s\n" "#!/bin/sh" "echo \"newer: \$*\"" "[ ! -e /tmp/broken ]" > deploy/upgrade
    git commit -qam Next && git tag -a -m Version v1.2.5 && git push -q origin main v1.2.5'
  docker tag node:24-alpine oc-swarm-server:local
  install -d -m 700 /home/alex/oc-swarm/deploy/secrets
  echo 0123 > /home/alex/oc-swarm/deploy/secrets/encryption-key
  # What earlier versions left there.
  (cd /home/alex/oc-swarm && SUDO_UID=$(id -u alex) git fetch -q origin)
  [ -n "$(find /home/alex/oc-swarm/.git -user root)" ] || wrong "nothing in there is root's"
  touch /home/alex/oc-swarm/version
  chown root: /home/alex/oc-swarm/version /home/alex/oc-swarm/crates/worker
  # And what someone could put there, so that root gives them something else.
  outside=/srv/outside
  mkdir -p $outside/folder
  for one in linked named folder/file swarm-worker.service; do echo root > $outside/$one; done
  in_git=/home/alex/oc-swarm/.git
  ln -s $outside/linked $in_git/link
  ln -s $outside $in_git/folder
  ln $outside/named $in_git/name
  (umask 077 && echo backup > $in_git/backup)
  # Others may read these files, but not enter their folder.
  install -d -m 700 $in_git/closed
  mkdir $in_git/backups /home/alex/oc-swarm/deploy/downloads
  for one in .git/closed/file .git/backups/one.backup deploy/downloads/file deploy/.env; do echo root > /home/alex/oc-swarm/$one; done
  blob=$(copy "rev-parse HEAD:version")
  for one in secrets/encryption-key downloads/file .env; do copy "update-index --add --cacheinfo 100644,$blob,deploy/$one"; done
  stay_roots() {
    for one in .git/name .git/backup .git/closed .git/closed/file .git/backups .git/backups/one.backup deploy/secrets \
      deploy/secrets/encryption-key deploy/downloads deploy/downloads/file deploy/.env; do
      [ "$(stat -c %U /home/alex/oc-swarm/$one)" = root ] || wrong "someone got root's $one"
    done
  }
  units=/home/alex/oc-swarm/crates/worker/systemd
  mv $units /home/alex/units
  ln -s $outside $units
  fails "Files of this copy were changed" '' sudo ./update
  [ -z "$(find $outside ! -user root)" ] || wrong "something outside belongs to $(find $outside ! -user root -printf '%u: %p ')"
  stay_roots
  [ "$(stat -c %U $in_git/link)$(find $in_git -user root | wc -l)" = alex6 ] || wrong "not everything else was given back"
  # The keys stay root's too if someone has opened their folder.
  chmod 755 /home/alex/oc-swarm/deploy/secrets
  fails "Files of this copy were changed" '' sudo ./update
  stay_roots
  chmod 700 /home/alex/oc-swarm/deploy/secrets
  rm $units $in_git/link $in_git/folder $in_git/name $in_git/backup
  rm -r $outside $in_git/closed $in_git/backups /home/alex/oc-swarm/deploy/downloads /home/alex/oc-swarm/deploy/.env
  mv /home/alex/units $units
  copy "reset -q"
  is_alexs
  rm $in_git/FETCH_HEAD
  (cd /home/alex/oc-swarm && SUDO_UID=$(id -u alex) git fetch -q origin)
  touch /tmp/broken
  fails "newer: --without-update /home/alex/backups" '' sudo ./deploy/upgrade /home/alex/backups
  says "The source is back"
  [ "$(copy "rev-parse HEAD")" = "$newest" ] || wrong "the source didn't go back"
  is_alexs
  rm /tmp/broken
  works '' sudo ./deploy/upgrade /home/alex/backups
  [ "$(grep -c "Updating this copy as alex, whom it belongs to." "$said")" = 1 ] || wrong "it doesn't say so once"
  [ "$(copy "rev-parse HEAD")" = "$(copy "rev-parse v1.2.5^{commit}")" ] || wrong "it wasn't updated"
  is_alexs
  works '' ./update
  says "the newest stable version already"
  echo >> /home/alex/oc-swarm/version
  fails "Files of this copy were changed" '' sudo ./update
  copy "checkout -q version"
  # Ctrl+C in a terminal, while it waits for the other end.
  printf '%s\n' '#!/bin/sh' 'touch /tmp/waits; sleep 1000' > /tmp/slow && chmod a+rx /tmp/slow
  copy "config remote.origin.uploadpack /tmp/slow"
  { wait_for '[ -e /tmp/waits ]' 20 >&2; printf '\003'; sleep 3; } |
    runuser -l alex -c 'script -qec "cd oc-swarm && sudo ./update; echo ended with \$?" /dev/null' > "$said" 2>&1 || :
  ! pgrep -f "/tmp/slow|\./update" || wrong "it goes on after Ctrl+C"
  ! grep -q "ended with 0" "$said" || wrong "it says that it worked"
  is_alexs
  copy "config --unset remote.origin.uploadpack"
  # Someone without a name here.
  chown -R 4321 /home/alex/oc-swarm
  fails "This copy belongs to 4321, so run ./update as 4321, without sudo." '' sudo ./update
  chown -R alex: /home/alex/oc-swarm
  rm -r /home/alex/oc-swarm/deploy/secrets /home/alex/next
  docker image rm oc-swarm-server:local > /dev/null
  copy "remote remove origin"
  copy "tag -d v1.2.4 v1.2.5" > /dev/null
  copy "reset -q --hard v1.2.3"
  rm -r /home/alex/origin.git

  step "a new host"
  host=$(ask POST /hosts -d '{"name":"Tower"}' | jq -r .id)
  shown=$(ask POST "/hosts/$host/code")
  code=$(echo "$shown" | jq -r .code)
  command=$(echo "$shown" | jq -r .fromSource)
  # As strict as some people have it for themselves, and some computers for sudo.
  echo 'Defaults umask=0077' > /etc/sudoers.d/strict
  fails "didn't join" 'a-wrong-code
' "umask 077; $command"
  [ -z "$(ls $place)" ] && [ ! -e /etc/systemd/system/swarm-worker.service ] || wrong "something is there already"
  works "$code
" "umask 077; $command"
  cat "$said"
  says "This host is online."
  rights_are_right
  ! grep -q "stays as it is" "$said" || wrong "there was no image before"
  is_online "$host" || wrong "it isn't online"
  # Docker builds with the version of this copy, and the page shows what the program says. `./check-images`
  # tests that it is the same one.
  says "The worker has version 1.2.3."
  [ "$(cat /tests/built/version)" = 1.2.3 ] || wrong "it was built as another version"
  case $(ask GET "/hosts/$host" | jq -r .workerVersion) in "" | null | unknown) wrong "the page doesn't show the version" ;; esac
  docker image inspect swarm-tools > /dev/null
  ! journalctl -q | grep -qF -- "$code" || wrong "the code is in the logs"
  ! grep -rqF -- "$code" /etc/systemd "$place" "$said" || wrong "the code is in a file"

  step "the same again"
  before=$(process)
  works '' "$command"
  says "up to date"
  works '' ./deploy/host
  [ "$(process)" = "$before" ] || wrong "it started again"
  fails "a host already, of the swarm at $server" '' ./deploy/host https://127.0.0.1:1

  step "joining again"
  code=$(ask POST "/hosts/$host/code" | jq -r .code)
  fails "stays the host that it was" 'a-wrong-code
' "$command" --join-again
  [ "$(process)" = "$before" ] && is_online "$host" || wrong "a wrong code changed something"
  works "$code
" "$command" --join-again
  says "This host is online."
  is_online "$host" || wrong "it isn't online"
  before=$(process)

  step "a sandbox"
  # Someone else's worker in a container, such as one of its tests, is in nobody's way from here on.
  printf '#!/bin/sh\nsleep 1000000\n' > /tests/swarm-worker && chmod +x /tests/swarm-worker
  docker run -d --name another --restart always -v /tests/swarm-worker:/swarm-worker --label swarm.host=another \
    --label swarm.sandbox=another node:24-alpine /swarm-worker run > /dev/null
  wait_for 'cat /proc/[0-9]*/comm | grep -qx swarm-worker'
  [ "$(cat /proc/[0-9]*/comm | grep -cx swarm-worker)" = 2 ] || wrong "the other worker isn't there"
  ask POST "/hosts/$host/machines" -d '{"name":"Linux containers","system":"linux"}'
  machine=$(ask GET "/hosts/$host" | jq -r '.machines[0].id')
  ask PUT "/hosts/$host/machines/$machine/access/person-$person"
  # The worker first finds out whether it can offer that.
  wait_for 'ask PATCH "/hosts/$host/machines/$machine" -d "{\"network\":{\"network\":\"normal\"},\"sandboxes\":
    {\"backend\":\"docker\",\"image\":\"swarm-tools\",\"cpuMillis\":500,\"memoryMb\":256}}" 2> /dev/null'
  sandbox=$(ask POST "/machines/$machine/sandboxes" -d '{"name":"Shop"}' | jq -r .id)
  wait_for '[ "$(ask GET "/sandboxes/$sandbox" | jq -r .state)" = running ]' 90
  container=$(docker ps -q --filter "label=swarm.sandbox=$sandbox")
  docker exec "$container" sh -c 'echo kept > /workspace/note'
  goes_on() {
    is_online "$host" || wrong "it isn't online"
    [ "$(docker ps -q --filter "label=swarm.sandbox=$sandbox")" = "$container" ] || wrong "the sandbox is gone"
    [ "$(docker exec "$container" cat /workspace/note)" = kept ] || wrong "its file is gone"
    [ "$(docker inspect -f '{{.State.StartedAt}}' "$container")" = "$started" ] || wrong "the sandbox started again"
  }
  started=$(docker inspect -f '{{.State.StartedAt}}' "$container")

  step "an update"
  new_worker one
  works '' ./deploy/host
  cat "$said"
  says "Containers go on. Agents that are at work stop"
  [ "$(process)" != "$before" ] || wrong "the old one still runs"
  [ "$(find $place -mindepth 1 -maxdepth 1 | wc -l)" = 2 ] || wrong "older versions are left"
  goes_on
  rights_are_right
  rm /etc/sudoers.d/strict
  before=$(process)
  new_worker root
  works '' 'umask 077; sudo ./deploy/host'
  [ "$(process)" != "$before" ] || wrong "the old one still runs"
  goes_on
  rights_are_right

  step "an update that can't be built"
  before=$(process) installed=$(version)
  new_worker two
  echo 'echo "ERROR: no such package" >&2; exit 1' > /tests/meanwhile
  fails "can't be built" '' ./deploy/host
  rm /tests/meanwhile
  [ "$(process) $(version)" = "$before $installed" ] || wrong "something was changed"

  step "an update that doesn't work"
  cp /tests/next/swarm-worker /tests/kept
  printf '#!/bin/sh\n[ "$1" != --version ] || exit 0\necho "it is broken"\nexit 1\n' > /tests/next/swarm-worker
  fails "The worker from before runs again, and this host is online." '' ./deploy/host
  says "it is broken"
  mv /tests/kept /tests/next/swarm-worker
  [ "$(version)" = "$installed" ] || wrong "it didn't go back"
  [ "$(find $place -mindepth 1 -maxdepth 1 | wc -l)" = 2 ] || wrong "the broken version is left"
  goes_on

  step "updates that end in the middle"
  # A power cut before each step that needs root's rights.
  cat > /usr/local/bin/sudo <<'END'
#!/bin/sh
if [ -f /tests/cut/at ]; then
  echo x >> /tests/cut/calls
  [ "$(wc -l < /tests/cut/calls)" != "$(cat /tests/cut/at)" ] || kill -9 0
fi
exec /usr/bin/sudo "$@"
END
  chmod +x /usr/local/bin/sudo
  mkdir -m 777 /tests/cut
  at=0
  while :; do
    at=$((at + 1))
    echo $at > /tests/cut/at
    # Restarting would empty /tmp.
    rm -rf /tests/cut/calls /tmp/tmp.*
    new_worker "cut $at"
    ! alex '' setsid -w ./deploy/host || break
    # Nothing else may end it.
    [ "$(wc -l < /tests/cut/calls)" = $at ] || wrong "it ended by itself after the cut at $((at - 1))"
    wait_for 'is_online "$host"'
    [ -x "$place/$(version)" ] || wrong "there is no worker after the cut at $at"
    systemctl is-enabled -q swarm-worker || wrong "it wouldn't start with the computer after the cut at $at"
  done
  echo "ended before each of $((at - 1)) steps"
  [ "$at" -gt 10 ] || wrong "that wasn't all of them"
  rm -r /tests/cut /usr/local/bin/sudo
  goes_on
  [ "$(find $place -mindepth 1 -maxdepth 1 | wc -l)" = 2 ] || wrong "older versions are left"

  step "downloads instead of building"
  # As CI makes them, for a commit of its own.
  arch=$(/usr/bin/docker version --format '{{.Server.Arch}}')
  files=/tests/files/v1.2.4
  archive=$files/oc-swarm-worker-linux-$arch.tar.gz
  mkdir -p $files
  git_as_alex() { runuser -l alex -c "cd oc-swarm && git -c user.name=Alex -c user.email=alex@swarm.test $*"; }
  git_as_alex "commit -q --allow-empty -m Next"
  publish() {
    tar -C /tests/next -czf "$archive" .
    chmod -R a+rX /tests/files
    printf '%s\n' "OpenCode Swarm 1.2.4" "" "- download worker $arch sha256:0 1 (#1)" "" \
      "download worker $arch sha256:$(sha256sum < "$archive" | cut -d ' ' -f 1) $(wc -c < "$archive")" \
      "download tools $arch sha256:${tools:-$(printf x | sha256sum | cut -d ' ' -f 1)} 1000000" > /tmp/message
    chmod a+r /tmp/message
    git_as_alex "tag -f -a -F /tmp/message v1.2.4" > /dev/null
  }
  echo "SWARM_FILES_FROM=file:///tests/files" > /home/alex/oc-swarm/deploy/.env
  # Nothing may be built, and what that needs isn't there.
  mv /usr/local/bin/docker /tests/docker
  instead docker 'case $1 in buildx | build) echo "it builds" >&2; exit 1 ;; esac; exec /usr/bin/docker "$@"'
  before=$(process) installed=$(version)
  new_worker download
  publish
  cp "$archive" /tests/right
  printf x | dd of="$archive" bs=1 seek=5000 conv=notrunc 2> /dev/null
  fails "Stop: The worker isn't what was built for version 1.2.4" '' ./deploy/host
  says "Nothing was changed."
  head -c 5000 /tests/right > "$archive"
  fails "ended in the middle" '' ./deploy/host
  rm "$archive"
  fails "can't be downloaded" '' ./deploy/host
  [ "$(process) $(version)" = "$before $installed" ] || wrong "something was changed"
  mv /tests/right "$archive"
  works '' ./deploy/host
  cat "$said"
  says "Downloading the worker, version 1.2.4."
  [ "$(process)" != "$before" ] || wrong "the old one still runs"
  cmp "$place/$(version)" /tests/next/swarm-worker || wrong "another worker was installed"
  goes_on
  # The same one doesn't come again.
  before=$(process)
  mv "$archive" /tests/right
  works '' ./deploy/host
  says "The worker of version 1.2.4 is here already."
  says "up to date"
  says "The image swarm-tools stays as it is, from 20"
  [ "$(process)" = "$before" ] || wrong "it started again"
  mv /tests/right "$archive"
  # Unless something happened to it.
  echo damaged >> "$place/$(dirname "$(version)")/agent-daemon.mjs"
  works '' ./deploy/host
  says "Downloading the worker, version 1.2.4."
  cmp "$place/$(dirname "$(version)")/agent-daemon.mjs" /tests/next/agent-daemon.mjs || wrong "it is still damaged"
  goes_on

  step "newer tools"
  docker run -d --name registry -p 127.0.0.1:5000:5000 registry:2 > /dev/null
  wait_for 'curl -fsS -o /dev/null http://127.0.0.1:5000/v2/'
  echo "SWARM_IMAGES_FROM=127.0.0.1:5000" >> /home/alex/oc-swarm/deploy/.env
  publish_tools 1.2.2
  older=$tools
  printf '%s\n' "OpenCode Swarm 1.2.2" "" "download tools $arch sha256:$older 1000000" > /tmp/message
  git_as_alex "tag -a -F /tmp/message v1.2.2 v1.2.3^{commit}"
  has_tools "$older"
  old=$(docker image inspect -f '{{.Id}}' swarm-tools)
  docker create --name uses-it swarm-tools true > /dev/null
  publish_tools 1.2.4
  publish
  before=$(process)
  works '' ./deploy/host
  cat "$said"
  says "Downloading the image swarm-tools for sandboxes, version 1.2.4."
  says "New sandboxes get these tools. Those that are here already keep theirs."
  says "Sandboxes here still use older tools, so that image stays too."
  tools_are 1.2.4
  docker image inspect "$old" > /dev/null || wrong "the image from before is gone, and something uses it"
  [ "$(process)" = "$before" ] || wrong "the worker started again"
  goes_on
  docker rm uses-it > /dev/null
  works '' ./deploy/host
  ! grep -q "swarm-tools\|older tools" "$said" || wrong "it says something about tools that are right"
  ! docker image inspect "$old" > /dev/null 2>&1 || wrong "the image from before stays"
  [ ! -e $place/tools-before ] || wrong "it still remembers the image from before"

  # Somebody's own, made from ours, so it says the same about itself.
  has_tools "$older"
  made=$(docker create swarm-tools true)
  docker commit "$made" swarm-tools > /dev/null
  docker rm "$made" > /dev/null
  own=$(docker image inspect -f '{{.Id}}' swarm-tools)
  works '' ./deploy/host
  says "The image swarm-tools stays as it is, from 20"
  says "because it isn't one that we published"
  [ "$(docker image inspect -f '{{.Id}}' swarm-tools)" = "$own" ] || wrong "somebody's own image is gone"
  # One of ours that somebody also calls something else.
  has_tools "$older"
  docker tag swarm-tools mine
  works '' ./deploy/host
  tools_are 1.2.4
  docker image inspect mine > /dev/null || wrong "a name that somebody gave is gone"
  docker image rm mine > /dev/null
  # Nobody answers that could say so.
  has_tools "$older"
  docker stop -t 0 registry > /dev/null
  works '' ./deploy/host
  says "because nothing here can tell now whether it is one that we published"
  tools_are 1.2.2
  docker rm registry > /dev/null
  docker tag node:24-alpine swarm-tools
  sed -i '/^SWARM_IMAGES_FROM/d' /home/alex/oc-swarm/deploy/.env
  goes_on

  # One that was built right, and doesn't work.
  cp /tests/next/swarm-worker /tests/kept
  printf '#!/bin/sh\n[ "$1" != --version ] || exit 0\necho "it is broken"\nexit 1\n' > /tests/next/swarm-worker
  publish
  fails "The worker from before runs again, and this host is online." '' ./deploy/host
  mv /tests/kept /tests/next/swarm-worker
  goes_on

  # Without the internet, with files that someone carried here.
  new_worker carried
  publish
  carried=/home/alex/oc-swarm/deploy/downloads/1.2.4-$arch
  mkdir -p "$carried"
  mv "$archive" "$carried"
  made=$(/usr/bin/docker create swarm-tools)
  commit=$(git_as_alex "rev-parse HEAD")
  /usr/bin/docker commit --change "LABEL org.opencontainers.image.revision=$commit" "$made" oc-swarm-download-tools:1.2.4 > /dev/null
  /usr/bin/docker rm "$made" > /dev/null
  /usr/bin/docker save -o "$carried/images.tar" oc-swarm-download-tools:1.2.4
  /usr/bin/docker image rm oc-swarm-download-tools:1.2.4 swarm-tools > /dev/null
  (cd "$carried" && sha256sum ./*.tar ./*.tar.gz > checksums)
  chown -R alex: /home/alex/oc-swarm/deploy/downloads
  works '' ./deploy/host
  cat "$said"
  says "Taking the worker from deploy/downloads/1.2.4-$arch"
  [ "$(/usr/bin/docker inspect -f '{{index .Config.Labels "org.opencontainers.image.revision"}}' swarm-tools)" = "$commit" ] ||
    wrong "swarm-tools wasn't carried here"
  goes_on
  rm -r "$carried" /home/alex/oc-swarm/deploy/.env
  mv /tests/docker /usr/local/bin/docker
  works '' ./deploy/host --build
  says "from source, because you asked for that"
  goes_on
  # Everything after this gets built again, because nobody published what this copy has now.
  git_as_alex "tag -d v1.2.4" > /dev/null

  step "a service that was changed"
  echo '# mine' >> /etc/systemd/system/swarm-worker.service
  new_worker three
  fails "sudo systemctl edit swarm-worker" '' ./deploy/host
  sed -i '$d' /etc/systemd/system/swarm-worker.service
  works '' ./deploy/host
  goes_on

  echo "host=$host person=$person sandbox=$sandbox machine=$machine" > /root/known
}

second_half() {
  . /root/known
  step "the computer started again"
  wait_for 'systemctl is-active -q server && is_online "$host"' 120
  # Whoever it belongs to starts it again.
  wait_for '[ "$(ask GET "/sandboxes/$sandbox" | jq -r .state)" = stopped ]' 90
  ask PATCH "/sandboxes/$sandbox" -d '{"running":true}'
  wait_for '[ "$(ask GET "/sandboxes/$sandbox" | jq -r .state)" = running ]' 90
  container=$(docker ps -q --filter "label=swarm.sandbox=$sandbox")
  [ "$(docker exec "$container" cat /workspace/note)" = kept ] || wrong "its file is gone"

  step "a worker that is stopped"
  ask PATCH "/hosts/$host" -d '{"outageLimitSeconds":15}'
  sleep 6
  systemctl stop swarm-worker
  docker ps -q | grep -q "$container" || wrong "the container ended with the worker"
  wait_for '! docker ps -q | grep -q "$container"' 40
  systemctl start swarm-worker
  wait_for 'is_online "$host"'

  step "removing it"
  fails "First press \"Remove\" on its page" 'no
' ./deploy/host --remove
  is_online "$host" || wrong "it was removed without an answer"
  ask DELETE "/hosts/$host"
  wait_for '[ -z "$(docker ps -aq --filter "label=swarm.host=$host" --filter label=swarm.sandbox)" ]' 120
  # Older images of swarm-tools: one that nothing uses, one that a sandbox uses, and one that somebody gave a name.
  made=$(docker create swarm-tools true)
  for one in free used named; do
    id=$(docker commit -c "LABEL older=$one" "$made")
    echo "$id" >> $place/tools-before
    eval "$one=$id"
  done
  docker rm "$made" > /dev/null
  docker tag "$named" theirs
  docker create --name uses-it "$used" true > /dev/null
  works '' ./deploy/host --remove
  cat "$said"
  ! docker image inspect "$free" > /dev/null 2>&1 || wrong "the older image that nothing uses stays"
  grep -qx " *docker image rm swarm-tools $used" "$said" || wrong "it doesn't show exactly the image that is used"
  docker image inspect "$used" "$named" > /dev/null || wrong "an image is gone that it may not delete"
  docker rm uses-it > /dev/null
  docker image rm "$used" theirs > /dev/null
  [ ! -e $place ] && [ ! -e /etc/systemd/system/swarm-worker.service ] || wrong "something is left"
  [ -z "$(process | grep -v '^0$')" ] || wrong "it still runs"
  [ -d $state ] || wrong "the state is gone"
  # Not the containers of others.
  says "docker ps --all --quiet --filter label=swarm.host=$host |"
  docker ps --format '{{.Names}}' | grep -qx another || wrong "the other host's container is gone"
  fails "There is no worker here" '' ./deploy/host --remove
  rm -r $state

  step "a worker that somebody set up by hand"
  useradd --create-home --user-group --groups docker swarm
  install -d -o swarm -g swarm $state
  install -D -t $place /tests/next/*
  host=$(ask POST /hosts -d '{"name":"Studio"}' | jq -r .id)
  shown=$(ask POST "/hosts/$host/code")
  by_hand=$(echo "$shown" | jq -r .byHand)
  echo "$shown" | jq -r .code | runuser -u swarm -- $place/$by_hand
  printf '%s\n' '[Service]' User=swarm "ExecStart=$place/swarm-worker run" Restart=always '[Install]' \
    WantedBy=multi-user.target > /etc/systemd/system/my-swarm.service
  systemctl daemon-reload
  systemctl enable -q --now my-swarm
  wait_for 'is_online "$host"'
  before=$(systemctl show -p MainPID --value my-swarm)
  fails "as the service my-swarm" '' ./deploy/host
  fails "as the service my-swarm" '' "$(echo "$shown" | jq -r .fromSource)"
  [ "$(systemctl show -p MainPID --value my-swarm)" = "$before" ] && is_online "$host" || wrong "it was changed"
  systemctl disable -q --now my-swarm
  # In a terminal, and with nothing that would start it again.
  runuser -u swarm -- $place/swarm-worker run 2> /dev/null &
  wait_for 'is_online "$host"'
  fails "A worker runs here that this script didn't start" '' ./deploy/host
  pkill -f "^$place/swarm-worker run"
  wait
  works '' ./deploy/host
  cat "$said"
  is_online "$host" || wrong "it isn't online"
  [ "$(stat -c %U "/proc/$(process)")" = swarm ] || wrong "it runs as another user"
  [ "$(find $place -mindepth 1 -maxdepth 1 | wc -l)" = 2 ] || wrong "the files from before are left"

  step "an update while the server is away"
  systemctl stop server
  new_worker four
  touch -d '5 minutes ago' $state/last-answer
  works '' ./deploy/host
  says "it isn't connected, as before"
  systemctl start server
  wait_for 'is_online "$host"' 90

  with_the_program
  step "done"
}

# Without any source, as the host's page says. Files here stand in for what GitHub says. A program of a test has its version
# at its end, and its worker and server only say that they are for development.
with_the_program() {
  step "a host with the program oc-swarm"
  ask DELETE "/hosts/$host"
  # Its log already says so about the host before this one.
  wait_for 'journalctl -q -o cat -u swarm-worker | grep -E " online |removed this host" | tail -n 1 | grep -q removed' 60
  works '' ./deploy/host --remove
  rm -r $state /home/alex/oc-swarm
  mkdir /home/alex/oc-swarm && chown alex: /home/alex/oc-swarm
  arch=$(/usr/bin/docker version --format '{{.Server.Arch}}')
  files=/tests/files
  rm -rf $files
  mkdir -p $files/about/git/ref/tags $files/about/git/tags $files/about/compare
  cat > /tests/files.mjs <<'END'
import { createReadStream } from "node:fs"
import { createServer } from "node:http"
createServer((request, response) => {
  const file = createReadStream(`/files${decodeURIComponent(request.url)}`)
  file.on("error", () => response.writeHead(404).end()).on("open", () => file.pipe(response))
}).listen(9000, "127.0.0.1")
END
  docker run -d --name files --network host -v $files:/files:ro -v /tests/files.mjs:/files.mjs:ro node:24-alpine node /files.mjs > /dev/null
  commit() { printf '%040d' "$(echo "$1" | tr -d .)"; }
  # Leaves the program in /tests/programs/$1.
  release() {
    new_worker "$1"
    folder=$files/v$1
    mkdir -p "$folder" "/tests/programs/$1"
    worker=$folder/oc-swarm-worker-linux-$arch.tar.gz program=$folder/oc-swarm-linux-$arch.tar.gz
    tar -C /tests/next -czf "$worker" .
    line() { echo "download $1 $arch sha256:$(sha256sum < "$2" | cut -d ' ' -f 1) $(wc -c < "$2")"; }
    lines=$(line worker "$worker"; line server "$worker"; [ -z "${tools-}" ] || echo "download tools $arch sha256:$tools 1000000")
    { cat /tests/oc-swarm; printf '\n# release for tests\nversion %s\ncommit %s\n%s\n' "$1" "$(commit "$1")" "$lines"; } > "/tests/programs/$1/oc-swarm"
    chmod 755 "/tests/programs/$1/oc-swarm"
    tar -C "/tests/programs/$1" -czf "$program" oc-swarm
    jq -n --arg sha "tag-$1" '{ object: { type: "tag", sha: $sha } }' > "$files/about/git/ref/tags/v$1"
    jq -n --arg tag "v$1" --arg sha "$(commit "$1")" --arg message "OpenCode Swarm $1

$lines
$(line program "$program")" '{ tag: $tag, message: $message, object: { type: "commit", sha: $sha } }' > "$files/about/git/tags/tag-$1"
    # Whatever came before is part of it.
    for older in $versions; do
      echo '{ "status": "ahead" }' > "$files/about/compare/$(commit "$older")...$(commit "$1")?per_page=1"
      echo '{ "status": "behind" }' > "$files/about/compare/$(commit "$1")...$(commit "$older")?per_page=1"
    done
    versions="$versions $1"
    chmod -R a+rX $files
  }
  # The real worker asks the real server, which says that it is for development. Then this says another version in its place.
  server_has() {
    echo "$1" > /tests/server-has
    chmod 644 /tests/server-has
    mv /tests/next/swarm-worker /tests/next/real-worker
    cat > /tests/next/swarm-worker <<'END'
#!/bin/sh
real=$(dirname "$(readlink -f "$0")")/real-worker
[ "$1" = server-version ] || exec "$real" "$@"
said=$("$real" "$@") && [ "$said" = development ] && cat /tests/server-has
exit
END
    chmod 755 /tests/next/swarm-worker
  }
  says_itself() { mv /tests/next/real-worker /tests/next/swarm-worker; }
  versions=''
  release 1.3.0
  install -m 755 /tests/programs/1.3.0/oc-swarm /usr/local/bin/oc-swarm
  for one in SWARM_FILES_FROM=http://127.0.0.1:9000 SWARM_RELEASES_FROM=http://127.0.0.1:9000/about; do
    works '' oc-swarm settings $one
  done

  host=$(ask POST /hosts -d '{"name":"Attic"}' | jq -r .id)
  shown=$(ask POST "/hosts/$host/code")
  command=$(echo "$shown" | jq -r .command)
  code=$(echo "$shown" | jq -r .code)
  fails "The code isn't part of it" '' "$command $code"
  ! grep -qF -- "$code" "$said" || wrong "it shows the code"
  works '' oc-swarm host --help
  says "oc-swarm host <server> [--fingerprint <fingerprint>]"
  is_untouched() {
    [ -z "$(ls $place 2> /dev/null)" ] && [ ! -e $state/key ] && [ ! -e /etc/systemd/system/swarm-worker.service ] || wrong "$1"
  }
  fails "This computer didn't join, and nothing runs here yet." 'wrong
' "$command --no-tools"
  is_untouched "a wrong code changed something"
  fails "Somebody built this server from source, as version development" "$code
" "$command --no-tools"
  is_untouched "it installed something that doesn't fit the server"

  # The server is older than the program. The code is typed once, and none of these attempts used it up.
  server_has 1.2.9
  versions=''
  release 1.2.9
  release 1.3.0
  install -m 755 /tests/programs/1.3.0/oc-swarm /usr/local/bin/oc-swarm
  works "$code
" "$command --no-tools"
  cat "$said"
  says "The server has version 1.2.9, and this program has 1.3.0."
  says "Downloading the worker, version 1.2.9."
  says "The worker has version 1.2.9."
  [ "$(/usr/local/bin/oc-swarm --version)" = "oc-swarm 1.3.0" ] || wrong "the program went back"
  ! grep -qF -- "$code" "$said" || wrong "it shows the code"
  says_itself
  says "This host is online."
  says "To update it later: oc-swarm update"
  ! grep -q "deploy/" "$said" || wrong "it names a script"
  is_online "$host" || wrong "it isn't online"
  [ "$(cat $state/server-version)" = development ] || wrong "the worker doesn't keep the version of its server"
  works '' oc-swarm status
  says "Host: its worker runs"

  # Nothing that is out fits such a server.
  before=$(process)
  release 1.3.1
  works '' oc-swarm update
  says "Somebody built the server from source, as version development"
  [ "$(process)" = "$before" ] || wrong "the worker was changed"

  # As if the server had that version. The worker writes down the real one again once it is online.
  printf 1.3.1 > $state/server-version
  works '' oc-swarm update
  cat "$said"
  says "This program has version 1.3.1 now. Before, it was 1.3.0."
  says "Downloading the worker, version 1.3.1."
  [ "$(/usr/local/bin/oc-swarm --version)" = "oc-swarm 1.3.1" ] || wrong "the program is still the old one"
  [ "$(stat -c '%U %a' /usr/local/bin/oc-swarm)" = "root 755" ] || wrong "the program belongs to someone else now"
  [ "$(process)" != "$before" ] || wrong "the old worker still runs"
  is_online "$host" || wrong "it isn't online"

  # A newer program, for a server that isn't as new.
  release 1.3.2
  release 1.3.3
  install -m 755 /tests/programs/1.3.3/oc-swarm /usr/local/bin/oc-swarm
  before=$(process)
  printf 1.3.2 > $state/server-version
  works '' "$command --no-tools"
  cat "$said"
  says "The server has version 1.3.2, so this gets the program of that version for the host."
  says "The worker has version 1.3.2."
  [ "$(/usr/local/bin/oc-swarm --version)" = "oc-swarm 1.3.3" ] || wrong "the program went back"
  [ "$(process)" != "$before" ] || wrong "the old worker still runs"
  is_online "$host" || wrong "it isn't online"

  # With a new code for the same server.
  server_has 1.3.2
  versions='1.2.9 1.3.0 1.3.1'
  release 1.3.2
  release 1.3.3
  install -m 755 /tests/programs/1.3.3/oc-swarm /usr/local/bin/oc-swarm
  before=$(process)
  code=$(ask POST "/hosts/$host/code" | jq -r .code)
  works "$code
" "$command --join-again --no-tools"
  cat "$said"
  says "The server has version 1.3.2, and this program has 1.3.3."
  says "The worker has version 1.3.2."
  [ "$(process)" != "$before" ] || wrong "the old worker still runs"
  is_online "$host" || wrong "it isn't online"
  says_itself

  # A worker from before it kept that, and one that doesn't work.
  before=$(process)
  rm $state/server-version
  works '' oc-swarm update
  says "is too old to say which version its server has. So this brings it to version 1.3.3"
  [ "$(process)" != "$before" ] || wrong "the old worker still runs"
  cp /tests/next/swarm-worker /tests/kept
  printf '#!/bin/sh\n[ "$1" != --version ] || exit 0\necho "it is broken"\nexit 1\n' > /tests/next/swarm-worker
  release 1.3.4
  printf 1.3.4 > $state/server-version
  fails "The worker from before runs again, and this host is online." '' oc-swarm update
  says "The host wasn't updated, as it says above. To try again: oc-swarm update"
  is_online "$host" || wrong "it isn't online"
  mv /tests/kept /tests/next/swarm-worker

  # The worker has the version of its server, and only the image is missing. The program is newer, so it has other tools.
  step "only the image with tools is missing"
  docker run -d --name registry -p 127.0.0.1:5000:5000 registry:2 > /dev/null
  wait_for 'curl -fsS -o /dev/null http://127.0.0.1:5000/v2/'
  works '' oc-swarm settings SWARM_IMAGES_FROM=127.0.0.1:5000
  revision=$(commit 1.3.5) && publish_tools 1.3.5
  # Unlike the others here, this one says its version.
  mv /tests/next/swarm-worker /tests/next/real-worker
  cat > /tests/next/swarm-worker <<'END'
#!/bin/sh
[ "$1" != --version ] || { echo "swarm-worker 1.3.5"; exit; }
exec "$(dirname "$(readlink -f "$0")")/real-worker" "$@"
END
  chmod 755 /tests/next/swarm-worker
  release 1.3.5
  mv /tests/next/real-worker /tests/next/swarm-worker
  tools='' && release 1.3.6
  install -m 755 /tests/programs/1.3.6/oc-swarm /usr/local/bin/oc-swarm
  printf 1.3.5 > $state/server-version
  works '' oc-swarm host
  says "The worker has version 1.3.5."
  works '' oc-swarm status
  says "Host: its worker runs, version 1.3.5"
  is_online "$host" || wrong "it isn't online"
  # As the script says it to people who want newer ones.
  docker tag swarm-tools swarm-tools:before && docker image rm swarm-tools > /dev/null
  printf 1.3.5 > $state/server-version
  works '' oc-swarm host
  says "Downloading the image swarm-tools for sandboxes, version 1.3.5."
  tools_are 1.3.5
  printf 1.3.5 > $state/server-version
  works '' oc-swarm host
  says "The host already has the version that its server said last: 1.3.5"
  # Nothing that is out fits this server, so at least it says how to get back the one from before.
  docker image rm swarm-tools > /dev/null
  printf development > $state/server-version
  works '' oc-swarm update
  says "docker tag swarm-tools:before swarm-tools"
  works '' docker tag swarm-tools:before swarm-tools
  works '' oc-swarm update
  ! grep -q "swarm-tools" "$said" || wrong "it says something about an image that is there"

  fails 'type remove:' '' oc-swarm host --remove
  works 'remove
' oc-swarm host --remove
  [ ! -e $place ] || wrong "something is left"
}

if [ -f /root/known ]; then
  second_half
else
  stand_in
  docker load -qi /tests/images.tar
  start_server
  first_half
fi
