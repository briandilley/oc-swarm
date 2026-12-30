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
# For sandboxes directly on this Mac: the program that makes their accounts, see crates/accounts/README.md. It runs as root, so
# it is where only root can change something. /usr/local belongs to somebody on some Macs.
accounts_unit=/Library/LaunchDaemons/swarm-accounts.plist
accounts_program=/Library/PrivilegedHelperTools/swarm-accounts
accounts_settings=/etc/swarm-accounts.conf
accounts_log=/Library/Logs/swarm-accounts.log
# With its real name, because the program follows no link, and /var is one.
accounts_folder=/private/var/swarm-sandboxes
no_answer="
macOS can also keep an app out of your network. If you didn't type this in Terminal, but in another app such as iTerm, open System
Settings, \"Privacy & Security\", \"Local Network\", and turn on that app."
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

# How many sandboxes run here without Docker. Each has an account with such a number.
other_sandboxes() {
  if has_accounts; then
    ps -axo uid= | awk '$1 >= 70000 && $1 <= 99998 && !seen[$1]++ { all++ } END { print all + 0 }'
  else
    echo 0
  fi
}

# Whether somebody asked for sandboxes directly on this Mac before.
has_accounts() {
  [ -f "$accounts_unit" ] && grep -q '<!-- ./deploy/host makes this file' "$accounts_unit"
}

# Whoever has them gets a new version of their program with each update. Everyone else only if they ask.
check_accounts() {
  asked_for_accounts=$macos_sandboxes
  if has_accounts; then macos_sandboxes=yes; fi
  [ -n "$asked_for_accounts" ] || return 0
  if [ -e "$accounts_unit" ] && ! has_accounts; then
    fail "Somebody has set up $accounts_unit by hand. Nothing was changed.
To have this script look after it instead, put it away, and run the same command again:
  sudo launchctl bootout system/swarm-accounts
  sudo mv $accounts_unit $accounts_unit.before"
  fi
  other=$(sed -n 's/^ *worker *= *//p' "$accounts_settings" 2>/dev/null) || other=
  [ -z "$other" ] || [ "$other" = "$(id -u)" ] ||
    fail "$accounts_settings is for a worker of the user with the number $other, and the one here is $user, with $(id -u). Nothing was
changed. Correct that line, and run the same command again."
}

# Half of what this Mac has. Docker's memory is taken away before that, because Docker may use all of it at the same time.
# It shares the cores, so those are only halved.
write_accounts_settings() {
  all=$(($(sysctl -n hw.memsize) / 1048576)) cores=$(sysctl -n hw.ncpu)
  dockers=$(docker info --format '{{.MemTotal}}' 2>/dev/null) || dockers=
  case $dockers in "" | *[!0-9]*) dockers=0 ;; esac
  dockers=$((dockers / 1048576)) memory=$(((all - dockers) / 2))
  [ "$memory" -ge 1024 ] || memory=1024
  cat > "$out/accounts.conf" <<END
# For sandboxes directly on this Mac. ./deploy/host has made this file once, and never changes it again. What you change here
# counts at once.

# The number of the user that runs the worker.
worker = $(id -u)
# Where the sandboxes' folders are. Has to be short, and without links.
folder = $accounts_folder
# How many accounts there can be.
most-accounts = 20
# What all of these sandboxes may use together: memory in MB, programs, and cores in percent of one. The swarm starts no
# more of them than fit, but macOS doesn't stop one that uses more.
all-memory = $memory
all-processes = $(($(sysctl -n kern.maxproc) / 2))
all-processors = $((cores * 50))
END
  as_root install -m 644 -o root -g wheel "$out/accounts.conf" "$accounts_settings.new" &&
    as_root mv -f "$accounts_settings.new" "$accounts_settings" && write_out "$accounts_settings" "${accounts_settings%/*}" || return 1
  echo "
There can be 20 sandboxes directly on this Mac. Together, those that run get $((memory / 1024)) GB of memory and $((cores / 2)) cores. That is
half of the $((all / 1024)) GB here without the $((dockers / 1024)) GB that Docker may use, and half of the $cores cores. The swarm starts no
more than fit, but macOS doesn't stop one that uses more. To change it: sudo nano $accounts_settings"
}

# The service's file comes last, so whatever ends this before that, someone can ask for it again.
install_accounts() {
  [ -n "$macos_sandboxes" ] || return 0
  again_with="To try only this again: $do_host --macos-sandboxes"
  sed -e "s|<integer>501</integer>|<integer>$(id -u)</integer>|" -e 's|^<plist .*|&\
<!-- ./deploy/host makes this file, and writes it again with an update. -->|' "$place/$now/swarm-accounts.plist" > "$out/accounts.plist" &&
    plutil -lint -s "$out/accounts.plist" || fail "The worker runs, but this version has nothing for sandboxes directly on this Mac."
  runs=
  ! launchctl print system/swarm-accounts >/dev/null 2>&1 || runs=yes
  # Exists while the service has to start anew, so that an update makes up for what ended in the middle.
  accounts_start=$place/accounts-start
  same= starts=
  if cmp -s "$place/$now/swarm-accounts" "$accounts_program" && cmp -s "$out/accounts.plist" "$accounts_unit"; then same=yes; fi
  # launchd starts the program for each connection, so a new one needs nothing. Only the service's file is read once.
  # If somebody has turned it off, it stays off, unless they ask for it now.
  if [ -e "$accounts_start" ]; then
    starts=yes
  elif [ -n "$runs" ]; then
    cmp -s "$out/accounts.plist" "$accounts_unit" || starts=yes
  elif [ -n "$asked_for_accounts" ]; then
    starts=yes
  fi
  [ -z "$starts" ] || as_root touch "$accounts_start" || fail "The worker runs, but nothing can be written into $place. $again_with"
  if [ ! -f "$accounts_settings" ]; then
    write_accounts_settings || fail "The worker runs, but the settings for its sandboxes can't be written, as it says above. $again_with"
  elif [ -n "$asked_for_accounts" ]; then
    echo "
The settings for sandboxes directly on this Mac stay as they are: $accounts_settings"
  fi
  if [ -z "$same" ]; then
    helpers=${accounts_program%/*}
    # As macOS makes it, because programs of others use it too.
    { [ -d "$helpers" ] || as_root install -d -m 1755 -o root -g wheel "$helpers"; } &&
      as_root install -m 755 -o root -g wheel "$place/$now/swarm-accounts" "$accounts_program.new" &&
      as_root mv -f "$accounts_program.new" "$accounts_program" && write_out "$accounts_program" "$helpers" &&
      as_root install -m 644 -o root -g wheel "$out/accounts.plist" "$accounts_unit.new" && write_out "$accounts_unit.new" &&
      as_root mv -f "$accounts_unit.new" "$accounts_unit" && write_out "${accounts_unit%/*}" ||
      fail "The worker runs, but the program for its sandboxes can't be installed, as it says above. $again_with"
    [ -n "$asked_for_accounts" ] || echo "The program for sandboxes directly on this Mac has the worker's version now."
  fi
  if [ -n "$starts" ]; then
    stop_accounts && as_root launchctl enable system/swarm-accounts && as_root launchctl bootstrap system "$accounts_unit" &&
      as_root rm "$accounts_start" ||
      fail "The worker runs, but macOS doesn't start the program for its sandboxes, as it says above. $again_with"
  elif [ -z "$runs" ]; then
    echo "The program for sandboxes directly on this Mac is turned off, and stays off. To turn it on: $do_host --macos-sandboxes"
  fi
  [ -z "$asked_for_accounts" ] || echo "This Mac can have sandboxes directly on it now. To allow that, open the host's page, and press \"Turn on\" at
\"Sandboxes directly on this host\"."
}

stop_accounts() {
  launchctl print system/swarm-accounts >/dev/null 2>&1 || return 0
  as_root launchctl bootout system/swarm-accounts || [ $? = 36 ] || return 1
  tries=0
  while launchctl print system/swarm-accounts >/dev/null 2>&1; do
    tries=$((tries + 1))
    [ "$tries" -lt 30 ] || return 1
    sleep 1
  done
}

# After the worker. The program itself has to end what runs in the sandboxes, so it only goes once that is done.
remove_accounts() {
  # Somebody has set it up by hand.
  if [ -e "$accounts_unit" ] && ! has_accounts; then return 0; fi
  tries=0
  while [ "$(other_sandboxes)" != 0 ]; do
    tries=$((tries + 1))
    [ "$tries" -lt 40 ] || fail "Something still runs in $(other_sandboxes) sandboxes directly on this Mac. The worker is gone, but everything else
stays, because it is needed to end that. Wait a minute, and run this again."
    sleep 1
  done
  stop_accounts || fail "The program for sandboxes directly on this Mac doesn't stop, as it says above."
  for file in "$accounts_unit" "$accounts_program" "$accounts_log"; do
    [ ! -e "$file" ] || as_root rm "$file"
  done
}

say_what_accounts_stay() {
  if [ -f "$accounts_settings" ]; then
    echo "- The settings for sandboxes directly on this Mac: $accounts_settings
    sudo rm $accounts_settings"
  fi
  made=$(dscl . -list /Users 2>/dev/null | grep -cE '^swarm-[0-9]{5}$' || :)
  [ "$made" != 0 ] || return 0
  echo "- Accounts of such sandboxes, because macOS lets no program delete them: $made. Their folders are in $accounts_folder,
  and the list of them is in /var/lib/swarm-accounts. More about that:
  https://github.com/briandilley/oc-swarm/blob/main/docs/guide/mac.md"
}

say_at_the_end() {
  echo "macOS may say that a background item was added. Leave that on, or the worker won't start any more.
This host is only online while the Mac is awake and Docker runs. Docker Desktop only runs while you are signed in.
More about that: https://github.com/briandilley/oc-swarm/blob/main/docs/guide/mac.md"
}
