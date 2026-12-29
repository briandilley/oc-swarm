# What ./deploy/host does in its own way on a Mac. It reads this file there, and host-linux.sh on Linux. Both have the
# same functions, and this one does nothing by itself.

unit=/Library/LaunchDaemons/swarm-worker.plist
# Its name in the folder of a version. The download has a swarm-worker.plist too, which nobody has filled in.
service_file=service.plist
part=macworker
log=$state/worker.log
see_log="tail $log"
keeper=macOS
docker_guide=https://docs.docker.com/desktop/setup/install/mac-install/
# Before commands of the worker that people type. With it, the worker couldn't read what they save.
sudo=''

# The one who runs this also runs Docker and the worker. Root would find neither that Docker nor its sandboxes.
as_host() {
  "$@"
}
as_worker() {
  "$@"
}

# What launchd says about a service, by the names that systemd has for it. Apple doesn't promise this text to programs,
# so nothing may depend on a line being there.
about() {
  said=$(launchctl print "system/$1" 2>/dev/null) || said=
  line() { echo "$said" | sed -n "s/^	$1 = //p" | head -n 1; }
  case $2 in
    MainPID) process=$(line pid) && echo "${process:-0}" ;;
    ActiveState) if [ "$(line state)" = running ]; then echo active; elif [ -n "$said" ]; then echo activating; else echo inactive; fi ;;
    # It counts anew each time that it gets the service.
    NRestarts) runs=$(line runs) && echo $((${runs:-1} > 1 ? ${runs:-1} - 1 : 0)) ;;
    ExitCode) line 'last exit code' ;;
  esac
}

is_ours() {
  [ -f "$unit" ] && grep -q '<!-- ./deploy/host makes this file' "$unit"
}

# Processes that are a worker with this command, such as `run`.
workers() {
  ps -axww -o pid=,args= | awk -v command="$1" '$2 ~ /(^|\/)swarm-worker$/ {
    for (i = 3; i <= NF; i++) if ($i == command) { print $1; next }
  }'
}

# One at a time. macOS has no flock, so this is a folder with the process in it, where only this user can write. Nothing
# takes it away at the end: whoever comes next sees that the process is gone.
only_one() {
  lock=$(getconf DARWIN_USER_TEMP_DIR)swarm-worker.host
  if mkdir "$lock" 2>/dev/null; then
    echo $$ > "$lock/process"
    return
  fi
  # Of several that want to take it over, only one gets this.
  if mkdir "$lock/taking" 2>/dev/null; then
    holder=$(cat "$lock/process" 2>/dev/null) || holder=
    # Somebody may have made the folder just now, and writes this next.
    [ -n "$holder" ] || { sleep 1 && holder=$(cat "$lock/process" 2>/dev/null); } || holder=
    if [ "$holder" = $$ ] || ! ps -ww -p "${holder:-0}" -o args= 2>/dev/null | grep -q host; then
      echo $$ > "$lock/process"
      rmdir "$lock/taking"
      return
    fi
    rmdir "$lock/taking"
  fi
  fail "This runs already, in another terminal. If it doesn't, delete the folder $lock, and run this again."
}

# For another version of this, while this one waits.
let_another() {
  rm -rf "$lock"
}

check_computer() {
  # In Terminal under Rosetta, uname says that this is a Mac with an Intel processor.
  [ "$(uname -m)" = arm64 ] || [ "$(sysctl -n hw.optional.arm64 2>/dev/null)" = 1 ] ||
    fail "On Macs, the worker needs Apple silicon. This one has an Intel processor."
  [ "$(id -u)" != 0 ] || fail "Run this without sudo, as the user who runs Docker here. The worker runs as that user too. For what needs
an administrator, this asks for the password by itself."
  find_user
  # The sandboxes of this host are in the Docker that its worker has. So this goes on with that one, also if its user has
  # chosen another one for other work since.
  had=
  ! is_ours || had=$(sed -n '/<key>DOCKER_HOST</{n;s|.*<string>\(.*\)</string>.*|\1|p;}' "$unit")
  if [ -n "$had" ] && [ -z "${DOCKER_HOST-}" ]; then export DOCKER_HOST="$had"; fi
}

# Docker belongs to one user on a Mac, and its socket is in that user's folder.
find_docker() {
  socket=${DOCKER_HOST:-$(docker context inspect --format '{{.Endpoints.docker.Host}}' 2>/dev/null || :)}
  case $socket in
    unix:///*) ;;
    *) fail "Your docker command uses ${socket:-nothing that this can find}. The worker needs Docker on this Mac itself." ;;
  esac
  # They would end up in the service's file.
  case $socket in *[\<\>\&\"\|\\]*) fail "The worker can't use Docker at $socket, because of a character in that name." ;; esac
  # From here on, every command uses this one.
  export DOCKER_HOST="$socket"
  docker version >/dev/null 2>&1 || fail "Docker doesn't answer at $socket. Start it, and run this again.${had:+
The worker here uses that one, with all sandboxes that this host has. To have it use another Docker, where it has none
yet, run this again with DOCKER_HOST=unix://<path of its socket> before it.}"
}

find_user() {
  user=$(id -un)
  [ -d "$state" ] || return 0
  owner=$(stat -f %Su "$state")
  [ "$owner" = "$user" ] || fail "The worker here belongs to the user $owner. Sign in as $owner, and run this again. Nothing was changed."
}

# A new host's folder. Only root can make it, and only the worker may look into it.
make_state() {
  [ ! -d "$state" ] || return 0
  as_root mkdir -p "$state" && as_root chown "$user" "$state" && chmod 700 "$state" || fail "Can't make $state."
}

# Never two workers for one folder, and never something else in place of what somebody made.
check_others() {
  if [ -f "$unit" ] && ! is_ours; then
    fail "Somebody has set up a worker here by hand, as the service swarm-worker. Nothing was changed.
You can go on with it as before. To have this script look after it instead, put that service away and run
this again. It stays the same host, with all sandboxes:
  sudo launchctl bootout system/swarm-worker
  sudo mv $unit $state/"
  fi
  # A space in a name would make two words of it, and ? stands for any character.
  for file in $(grep -ls 'swarm-worker</string>' /Library/LaunchDaemons/*.plist /Library/LaunchAgents/*.plist \
    "$HOME"/Library/LaunchAgents/*.plist | tr ' ' '?'); do
    [ "$file" != "$unit" ] || continue
    fail "Somebody has set up a worker here by hand, in $file. Nothing was changed.
You can go on with it as before. To have this script look after it instead, stop that service with launchctl
bootout, put the file into another folder, and run this again."
  done
  running=$(about swarm-worker MainPID)
  for process in $(workers run); do
    [ "$process" != "$running" ] || continue
    fail "A worker runs here that this script didn't start: process $process of the user $(ps -o user= -p "$process" | tr -d ' '). Nothing was changed.
You can go on with it as before. To have this script look after it instead, end it, also whatever starts it
again, and run this again. If it used $state, it stays the same host."
  done
  # What this script writes is in one of its versions too.
  set -- "$place"/*/"$service_file"
  if is_ours && [ -f "$1" ]; then
    for file; do ! cmp -s "$file" "$unit" || return 0; done
    fail "Somebody has changed $unit, and an update would lose that.
Put the changed one away, and run this again:
  sudo mv $unit $state/"
  fi
}

# Docker's own disk is inside of its virtual machine, so this only sees the one of the Mac.
check_room() {
  needs=2
  [ -z "$why" ] || needs=6
  [ -n "$now" ] || needs=$((needs * 2))
  free=$(df -Pk "$HOME" | awk 'NR == 2 { print int($4 / 1048576) }') || free=
  [ -z "$free" ] || [ "$free" -ge "$needs" ] || fail "This needs $needs GB on the Mac's disk, and there are $free GB. Nothing was changed."
}

# The version that launchd starts, if this script installed one.
installed() {
  found=$(readlink "$place/swarm-worker" 2>/dev/null) && [ -f "$place/$found" ] || return 0
  echo "${found%/swarm-worker}"
}

write_service() {
  sed -e "s|<string>swarm</string>|<string>$user</string>|" -e "s|unix:///var/run/docker.sock|$socket|" \
    -e 's|^<plist .*|&\
<!-- ./deploy/host makes this file, and writes it again with an update. -->|' \
    "$scripts/../crates/worker/launchd/swarm-worker.plist" > "$out/new/$service_file" &&
    plutil -lint -s "$out/new/$service_file" || fail "The service can't be written. Nothing was changed."
}

# Whether this Mac has what building needs. Docker can't build programs for macOS.
check_builder() {
  for tool in cargo node npm cc; do
    command -v "$tool" >/dev/null || fail "The worker has to be built, because $why.
That needs $tool, which is missing. See \"Use a Mac as a host\" in the project's guide."
  done
}

build_worker() {
  mkdir "$out/built" && ./ready-made/macworker "$SWARM_VERSION" "$out/built" >/dev/null &&
    mkdir "$out/new" && tar -xzf "$out/built/oc-swarm-worker-macos-arm64.tar.gz" -C "$out/new" --no-same-owner &&
    rm -r "$out/built" || fail "The worker can't be built, as it says above. Nothing was changed."
}

# Whether the worker that runs is the one that just came.
is_current() {
  [ -n "$now" ] && is_ours && cmp -s "$out/new/$service_file" "$unit" || return 1
  for file in "$out"/new/*; do cmp -s "$file" "$place/$now/${file##*/}" || return 1; done
  process=$(about swarm-worker MainPID)
  # ps only knows the link, and lsof the file itself.
  [ "$process" != 0 ] && lsof -a -p "$process" -d txt -Fn 2>/dev/null | grep -qx "n$place/$now/swarm-worker"
}

# Has launchd start this version from now on. Each step replaces one file at once, and the old and the new ones fit
# together, because the power may go in between. launchd only takes files that belong to root, and nobody else may change.
switch_to() {
  as_root install -m 644 -o root -g wheel "$place/$1/$service_file" "$unit.new" && write_out "$unit.new" &&
    as_root mv -f "$unit.new" "$unit" &&
    as_root ln -sfn "$1/swarm-worker" "$place/new" && as_root mv -f "$place/new" "$place/swarm-worker" &&
    write_out "$place" "${unit%/*}"
}

# launchctl returns at once, while the worker still saves people's logins. launchd ends it after 90 seconds.
stop_worker() {
  launchctl print system/swarm-worker >/dev/null 2>&1 || return 0
  # 36 is "in progress", which some versions of macOS say while the worker still ends.
  as_root launchctl bootout system/swarm-worker || [ $? = 36 ] || return 1
  tries=0
  while launchctl print system/swarm-worker >/dev/null 2>&1; do
    tries=$((tries + 1))
    [ "$tries" -lt 100 ] || return 1
    sleep 1
  done
}

# It reads the service's file only when it gets the service.
restart() {
  stop_worker || return 1
  : > "$out/started"
  # Someone may have turned it off, and then it wouldn't start.
  as_root launchctl enable system/swarm-worker && as_root launchctl bootstrap system "$unit"
}

last_words() {
  tail -n "${1:-5}" "$log" 2>/dev/null || :
  # The log is missing then, and this is all that anybody can see.
  case $(about swarm-worker ExitCode) in
    78*) echo "macOS can't start it. Look whether $state and $log belong to $user." ;;
  esac
}

# For good, so that nothing starts it with the Mac any more.
remove_service() {
  stop_worker || fail "The worker doesn't stop, as it says above."
  as_root rm "$unit"
}

# How many sandboxes run here without Docker. There are none on a Mac yet.
other_sandboxes() {
  echo 0
}

say_at_the_end() {
  echo "macOS may say that a background item was added. Leave that on, or the worker won't start any more.
This host is only online while the Mac is awake and Docker runs. Docker Desktop only runs while you are signed in.
More about that: https://github.com/briandilley/oc-swarm/blob/main/docs/guide/mac.md"
}
