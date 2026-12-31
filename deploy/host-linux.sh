# What ./deploy/host does in its own way on Linux. It reads this file there, and host-macos.sh on a Mac. Both have the same
# functions, and this one does nothing by itself.

unit=/etc/systemd/system/swarm-worker.service
# Its name in the folder of a version.
service_file=swarm-worker.service
part=worker
socket=/var/run/docker.sock
see_log="sudo journalctl -u swarm-worker"
keeper=systemd
docker_guide=https://docs.docker.com/engine/install/
# Before commands of the worker that people type.
sudo="sudo "

# As someone who may read the worker's folder and use its Docker.
as_host() {
  as_root "$@"
}

# As the worker's user, for whatever writes into its folder.
as_worker() {
  if [ "$user" = root ]; then as_root "$@"; else as_root runuser -u "$user" -- "$@"; fi
}

# What systemd says about a service.
about() {
  systemctl show -p "$2" --value "$1" 2>/dev/null
}

is_ours() {
  [ -f "$unit" ] && grep -q '^# ./deploy/host makes this file' "$unit"
}

# Whether systemd starts it, or would at the next start of the computer.
is_used() {
  case $(systemctl is-enabled "$1" 2>/dev/null) in enabled*) return 0 ;; esac
  case $(about "$1" ActiveState) in inactive | failed | "") return 1 ;; esac
}

# Processes that are a worker with this command, such as `run`.
workers() {
  for one in $(grep -lx swarm-worker /proc/[0-9]*/comm 2>/dev/null); do
    one=${one%/comm}
    case " $(tr '\0' ' ' < "$one/cmdline" 2>/dev/null)" in *" $1 "*) echo "${one#/proc/}" ;; esac
  done
}

# One at a time on this computer, whoever runs it and with whichever version. Everybody may read this folder, and it is
# there if systemd is.
only_one() {
  [ -d /etc/systemd/system ] && command -v flock >/dev/null || return 0
  exec 9< /etc/systemd/system
  flock -n 9 || fail "This runs already, in another terminal."
}

# For another version of this, while this one waits.
let_another() {
  exec 9<&-
}

check_computer() {
  case $(uname -m) in
    x86_64 | aarch64) ;;
    *) fail "The worker needs a 64-bit processor from Intel, AMD or ARM, and this Linux is for $(uname -m)." ;;
  esac
  [ -d /run/systemd/system ] || fail "This computer doesn't use systemd, which has to start the worker and keep it running.
You can still build and run the worker by hand. The project's guide says how."
  [ "$(id -u)" = 0 ] || command -v sudo >/dev/null ||
    fail "Installing the worker needs root's rights, and there is no sudo here. Run this as root."
}

# The Docker of the whole computer, and whether this user may use it.
find_docker() {
  uses=${DOCKER_HOST:-$(docker context inspect --format '{{.Endpoints.docker.Host}}' 2>/dev/null || :)}
  case $uses in
    "" | unix:///var/run/docker.sock | unix:///run/docker.sock) ;;
    *) fail "Your docker command uses $uses. The worker needs the Docker
that belongs to this whole computer, at $socket. Docker Desktop, Docker without root and
Docker on another computer don't work for this. If you also have the usual one, choose it first:
  unset DOCKER_HOST; docker context use default" ;;
  esac
  problem=$(docker version --format '{{.Server.Version}}' 2>&1) || case $problem in
    *"permission denied"*) fail "You may not use Docker here. Either run this with sudo, or give yourself that right, sign out, and
sign in again. Whoever has it can become root on this computer:
  sudo usermod -aG docker $(id -un)" ;;
    *) fail "Docker doesn't answer. Start it, and run this again:
  sudo systemctl enable --now docker" ;;
  esac
}

# The one whom the folder belongs to, or root.
find_user() {
  user=root
  [ -d "$state" ] || return 0
  user=$(stat -c %U "$state")
  [ "$user" != UNKNOWN ] || fail "$state belongs to a user that doesn't exist any more. Give it to the one
that should run the worker, such as with: sudo chown -R root: $state"
  if [ "$user" != root ]; then
    group=$(stat -c %G "$socket")
    id -nG "$user" | tr ' ' '\n' | grep -qx "$group" ||
      fail "The worker here belongs to the user $user, who may not use Docker. This changes that:
  sudo usermod -aG $group $user"
    echo "The worker runs as the user $user, because $state belongs to them."
  fi
  # The program has said so already if it asked for the password.
  if [ "$(id -u)" = 0 ] || [ -n "${SWARM_HAS_ROOT-}" ]; then return 0; fi
  if [ -n "$(installed)" ]; then
    echo "This computer is a host. Looking at it needs root's rights, so this may ask for your password."
  else
    echo "Only root can see whether this computer is a host already."
  fi
}

# The worker makes its folder itself.
make_state() {
  :
}

# Never two workers for one folder, and never something else in place of what somebody made.
check_others() {
  if [ -f "$unit" ] && ! is_ours; then
    fail "Somebody has set up a worker here by hand, as the service swarm-worker. Nothing was changed.
You can go on with it as before. To have this script look after it instead, put that service away and run
this again. It stays the same host, with all sandboxes:
  sudo systemctl disable --now swarm-worker
  sudo mv $unit $unit.before"
  fi
  for file in $(grep -ls '^Exec.*swarm-worker' /etc/systemd/system/*.service /run/systemd/system/*.service \
    /usr/local/lib/systemd/system/*.service /usr/lib/systemd/system/*.service /lib/systemd/system/*.service); do
    name=${file##*/}
    [ "$file" != "$unit" ] && is_used "$name" || continue
    fail "Somebody has set up a worker here by hand, as the service ${name%.service}. Nothing was changed.
You can go on with it as before. To have this script look after it instead, turn that service off and run
this again. It stays the same host, with all sandboxes:
  sudo systemctl disable --now ${name%.service}"
  done
  for process in $(workers run); do
    # One in a container has files of its own. If it does use ours, look_at_state finds out.
    ! grep -Eq '/docker[-/][0-9a-f]{64}' "/proc/$process/cgroup" 2>/dev/null || continue
    ! grep -q '/swarm-worker\.service$' "/proc/$process/cgroup" 2>/dev/null || continue
    fail "A worker runs here that this script didn't start: process $process of the user $(stat -c %U "/proc/$process"). Nothing was changed.
You can go on with it as before. To have this script look after it instead, end it, also whatever starts it
again, and run this again. If it used $state, it stays the same host."
  done
  # What this script writes is in one of its versions too.
  set -- "$place"/*/"$service_file"
  if is_ours && [ -f "$1" ]; then
    for file; do ! cmp -s "$file" "$unit" || return 0; done
    fail "Somebody has changed $unit, and an update would lose that.
Put your own lines into the file that this opens, which updates keep:
  sudo systemctl edit swarm-worker
Then put the changed one away, and run this again:
  sudo mv $unit $unit.before"
  fi
}

check_room() {
  folder=$(docker info --format '{{.DockerRootDir}}' 2>/dev/null) || folder=
  if [ -z "$why" ]; then doing=Downloading needs=1; else doing=Building needs=2; fi
  [ -n "$now" ] || needs=$((needs * 3))
  free=$(df -Pk "$folder" 2>/dev/null | awk 'NR == 2 { print int($4 / 1048576) }') || free=
  [ -z "$free" ] || [ "$free" -ge "$needs" ] || fail "$doing needs $needs GB where Docker keeps its files, and there are $free GB in $folder.
Nothing was changed."
  free=$(df -Pk /usr/local | awk 'NR == 2 { print int($4 / 1024) }')
  [ "$free" -ge 200 ] || fail "Installing needs 200 MB in /usr/local, and there are $free MB. Nothing was changed."
}

# The version that systemd starts, if this script installed one.
installed() {
  found=$(readlink "$place/swarm-worker" 2>/dev/null) && [ -f "$place/$found" ] || return 0
  echo "${found%/swarm-worker}"
}

write_service() {
  sed "s/^User=.*/User=$user/" "$scripts/../crates/worker/systemd/swarm-worker.service" > "$out/new/$service_file"
}

check_builder() {
  docker buildx version >/dev/null 2>&1 ||
    fail "The worker has to be built, because $why.
Docker's part for building is missing. Install the package docker-buildx-plugin if you have Docker's own
packages, or docker-buildx from Debian or Ubuntu. Then run this again."
}

build_worker() {
  DOCKER_BUILDKIT=1 docker build --target host --build-arg SWARM_VERSION --output type=tar,dest=- \
    -f Dockerfile .. > "$out/all.tar" &&
    mkdir "$out/new" && tar -xf "$out/all.tar" -C "$out/new" --no-same-owner && rm "$out/all.tar" ||
    fail "The worker can't be built, as it says above. Nothing was changed. If it says \"signal: 9\" or \"Killed\", this
computer has too little free memory."
}

# Whether the worker that runs is the one that just came.
is_current() {
  [ -n "$now" ] && is_ours && cmp -s "$out/new/$service_file" "$unit" || return 1
  for file in "$out"/new/*; do cmp -s "$file" "$place/$now/${file##*/}" || return 1; done
  process=$(about swarm-worker MainPID)
  [ "${process:-0}" != 0 ] && [ "$(as_root readlink "/proc/$process/exe")" = "$place/$now/swarm-worker" ]
}

# Has systemd start this version from now on. Each step replaces one file at once, and the old and the new
# ones fit together, because the power may go in between.
switch_to() {
  as_root cp "$place/$1/$service_file" "$unit.new" && write_out "$unit.new" &&
    as_root mv "$unit.new" "$unit" &&
    as_root ln -sfn "$1/swarm-worker" "$place/new" && as_root mv -f "$place/new" "$place/swarm-worker" &&
    write_out "$place" "${unit%/*}" &&
    as_root systemctl daemon-reload && as_root systemctl enable -q swarm-worker
}

restart() {
  as_root systemctl restart swarm-worker || return 1
  : > "$out/started"
}

last_words() {
  set -- as_root journalctl -q -u swarm-worker -n "${1:-5}" -o cat --no-pager
  [ ! -f "${out-}/started" ] || set -- "$@" --since "@$(stat -c %Y "$out/started")"
  # systemd says so much about each new start that the worker's own words, which say why, wouldn't be among the last lines.
  words=$("$@" -t swarm-worker 2>/dev/null) || words=
  if [ -n "$words" ]; then printf '%s\n' "$words"; else "$@" 2>/dev/null || :; fi
}

# Also not at the next start of the computer.
stop_worker() {
  as_root systemctl disable -q --now swarm-worker
}

# For good.
remove_service() {
  stop_worker || fail "The worker doesn't stop, as it says above."
  as_root rm "$unit" && as_root systemctl daemon-reload
}

# Virtual machines, and sandboxes directly on this host.
other_sandboxes() {
  echo $(($(workers run-vm | wc -l) + $(systemctl list-units --no-legend 'swarm-accounts@*' | wc -l)))
}

# What host-macos.sh does for sandboxes directly on a Mac. On Linux, an administrator does it by hand.
check_accounts() {
  [ -z "$macos_sandboxes" ] || fail "--macos-sandboxes is only for Macs. Nothing was changed. How this computer can have sandboxes directly on it:
https://github.com/briandilley/oc-swarm/blob/main/docs/guide/directly-on-a-host.md"
}
install_accounts() {
  :
}
remove_accounts() {
  :
}
say_what_accounts_stay() {
  :
}

# What host-macos.sh does because macOS asks somebody whether the worker may use the local network. Linux doesn't.
ask_first() {
  :
}
say_if_kept_out() {
  :
}
remove_program() {
  :
}
remove_unused_program() {
  :
}

say_at_the_end() {
  :
}
