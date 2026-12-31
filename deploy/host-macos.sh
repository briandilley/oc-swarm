# What ./deploy/host does in its own way on a Mac. It reads this file there, and host-linux.sh on Linux. Both have the
# same functions, and this one does nothing by itself.

unit=/Library/LaunchDaemons/swarm-worker.plist
# Its name in the folder of a version. The download has a swarm-worker.plist too, which nobody has filled in.
service_file=service.plist
part=macworker
# What launchd starts. macOS remembers by this place, and by the name in the signature, that somebody let the worker into the local
# network. So both stay the same in all versions, and only root can change anything on the way there. See ADR 0078.
program=/Library/PrivilegedHelperTools/swarm-worker
# Runs only until somebody has allowed that. macOS empties this folder at each start and looks for no services there, so nothing is
# left after a restart. launchd takes no service from /usr/local/lib.
check=swarm-worker-check
check_unit=/var/run/$check.plist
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

# Whether launchd starts the program in the fixed place. Versions before that ran in a folder of their own.
is_in_place() {
  is_ours && grep -qF "<string>$program</string>" "$unit"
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

# Whoever could change something there could have macOS let their own program into the network, or run it as the worker.
check_place() {
  helpers=${program%/*}
  for folder in "${helpers%/*}" "$helpers"; do
    [ -z "$(find "$folder" -maxdepth 0 \( ! -user root -o -perm -020 -o -perm -002 \) 2>/dev/null)" ] ||
      fail "Others than root can change $folder, and the worker's program goes there. Nothing was changed. This is how macOS has it:
  sudo chown root:wheel $folder
  sudo chmod go-w $folder
Then run this again."
  done
}

# Never two workers for one folder, and never something else in place of what somebody made.
check_others() {
  check_place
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
    -e "s|<string>$place/swarm-worker</string>|<string>$program</string>|" -e "s|^\(.*\)<key>DOCKER_HOST</key>|\1<key>SWARM_INSTALLED_IN</key>\\
\1<string>$place</string>\\
&|" \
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
  # The one from before may still run, although its file isn't there any more.
  [ "$process" != 0 ] && cmp -s "$place/$now/swarm-worker" "$program" &&
    lsof -a -p "$process" -d txt -Fn 2>/dev/null | grep -qx "n$program"
}

# Puts the new program into the fixed place, as a new file with that name. macOS ends programs whose file was written again in
# place, and a worker that still runs there would lose the network. So it has to be stopped before. On some Macs, others can
# change the folder of the versions. So this takes what was downloaded, and keeps the program from before in this place too.
put_program() {
  came=$out/new/swarm-worker
  ! cmp -s "$came" "$program" || return 0
  { [ -d "${program%/*}" ] || as_root install -d -m 1755 -o root -g wheel "${program%/*}"; } &&
    as_root install -m 755 -o root -g wheel "$came" "$program.new" && write_out "$program.new" || return 1
  if ! cmp -s "$came" "$program.new" || ! is_named "$program.new"; then
    echo "The worker's program didn't arrive whole in ${program%/*}." >&2
    as_root rm -f "$program.new"
    return 1
  fi
  if is_in_place; then as_root ln "$program" "$program.before" || return 1; fi
  as_root mv -f "$program.new" "$program" && write_out "${program%/*}" && placed=yes
}

# What is left if nothing came of the new version, or if the one from before isn't needed any more.
remove_unused_program() {
  # Something ended the first installation between two steps, so its other files are gone.
  if [ -n "$switched" ] && [ -z "$now" ] && [ "$(installed)" != "$new" ] && is_ours; then as_root rm "$unit" || :; fi
  [ ! -e "$program.before" ] || as_root rm "$program.before" || :
  [ -z "${placed-}" ] || is_in_place || [ ! -e "$program" ] || as_root rm "$program" || :
}

# Whether its signature is whole, and has the name that macOS knows.
is_named() {
  codesign --verify --strict "$1" 2>/dev/null && [ "$(codesign -dv "$1" 2>&1 | sed -n 's/^Identifier=//p')" = swarm-worker ]
}

# The addresses that Apple means by a local network: those that this Mac reaches without a router. Also yes if macOS doesn't know a way.
in_local_network() {
  name=${1#*://} name=${name%%/*} family=-inet
  case $name in
    \[*) name=${name#\[} name=${name%%\]*} family=-inet6 ;;
    *) name=${name%:*} ;;
  esac
  way=$(route -n get "$family" "$name" 2>/dev/null) || return 0
  # Not this Mac itself, and not what a VPN has.
  ! echo "$way" | grep -qE '^ *(gateway:|interface: (lo|utun))'
}

# Runs as root until the check is over, and always takes it away again, and with it what came for nothing. That can't wait for this
# script: once a terminal is closed, or after some minutes, sudo would ask for the password again.
# $1 the service's file, $2 where launchd gets it, $3 what the check says, $4 this script, $5 for how many seconds, $6 what to tell
# somebody, $7 the folder of the new version, $8 its program, unless a worker runs there. Ends with 0 if the server can be reached, 3 if nobody allowed it, 4 if a click wouldn't help, and 5 if somebody ended it.
keep_check='
over= told= result=5 waited=0 began=$(date +%s)
trap "over=yes; trap \"\" HUP INT TERM" HUP INT TERM
take_away() {
  tries=0
  while launchctl print system/'$check' >/dev/null 2>&1 && [ $tries -lt 20 ]; do
    launchctl bootout system/'$check' 2>/dev/null
    tries=$((tries + 1))
    sleep 0.5
  done
  rm -f "$2"
}
take_away "$@"
if ! cat "$1" > "$2" || ! launchctl bootstrap system "$2"; then
  echo "macOS doesn'"'"'t start what asks it about the local network, as it says above. This goes on without that."
  over=yes result=4
fi
while [ -z "$over" ] && kill -0 "$4" 2>/dev/null; do
  last=$(tail -n 1 "$3")
  case $last in
    reached) result=0 && break ;;
    "kept out")
      # A program that macOS lets in may hear that too in its first seconds.
      if [ -z "$told" ] && [ $waited -ge 6 ]; then told=yes; printf "%s\n" "$6"; fi
      [ $waited -lt "$5" ] || { result=3; break; } ;;
    "no answer"*) result=4 && break ;;
    *) [ $waited -lt 60 ] || { result=4; break; } ;;
  esac
  sleep 1
  waited=$(($(date +%s) - began))
done
trap "" HUP INT TERM
case $result in 3 | 5) rm -rf "$7" "$8" ;; esac
take_away "$@"
exit $result'

in_settings="System Settings, \"Privacy & Security\", and further down \"Local Network\""
# How long somebody has to go to the Mac.
minutes=10

# macOS asks once whether the worker may use the local network, at the screen and not here. Without an answer, the new worker would
# have none. So the new program first tries that as the service that it will be, while the worker from before goes on.
ask_first() {
  is_named "$place/$new/swarm-worker" ||
    fail "The new worker's signature is damaged, or has another name than swarm-worker. Nothing was changed."
  target=${server:-$connected}
  in_local_network "$target" || return 0
  # What somebody answered for the program there also counts for the next one. Only with another server, nobody may have been asked yet.
  if is_in_place && [ -z "$again" ]; then return 0; fi
  # If the server is away, nobody can tell what macOS says.
  if [ -z "$was_online" ] || [ -n "$again" ]; then
    curl -ks --noproxy '*' -m 5 -o /dev/null "$target/api/status" || return 0
  fi
  # Another one can't take its place while a worker runs there.
  is_in_place || put_program || fail "The new worker can't be installed, as it says above. Nothing else was changed."
  : > "$out/tried"
  escaped=$(echo "$target" | sed 's/&/\&amp;/g; s/</\&lt;/g; s/>/\&gt;/g')
  cat > "$out/check.plist" <<END
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>$check</string>
	<key>ProgramArguments</key>
	<array>
		<string>$program</string>
		<string>try-server</string>
		<string>$escaped</string>
		<string>--seconds</string>
		<string>$((minutes * 60 + 60))</string>
	</array>
	<key>UserName</key>
	<string>$user</string>
	<key>RunAtLoad</key>
	<true/>
	<key>ProcessType</key>
	<string>Interactive</string>
	<key>StandardOutPath</key>
	<string>$out/tried</string>
</dict>
</plist>
END
  plutil -lint -s "$out/check.plist" || fail "The service that asks macOS can't be written. Nothing was changed."
  if [ -n "$now" ]; then meanwhile="the worker from before goes on"; else meanwhile="nothing runs here yet"; fi
  result=0
  # A shell only answers a trap once its program has ended. If this one is the first in its terminal, as with `ssh -t`, macOS tells
  # nobody else that the terminal has closed.
  trap - HUP TERM
  as_root sh -c "$keep_check" sh "$out/check.plist" "$check_unit" "$out/tried" $$ $((minutes * 60)) "
macOS asks at the screen of this Mac whether \"swarm-worker\" may find devices on local networks. Click \"Allow\" there.
The host can't reach its server without that. macOS asks this once, and updates after this one don't need it again.

If there is no such question, somebody may have clicked \"Don't Allow\" before. Then open $in_settings,
and turn on each \"swarm-worker\" there. Older versions may have left some.

This waits for $minutes minutes, and $meanwhile. After that, it may ask for your password again. To do all of this
later, end it with Ctrl+C." "$place/$new" "$(is_in_place || echo "$program")" || result=$?
  trap 'exit 1' HUP TERM
  case $result in
    0)
      # macOS only keeps programs out whose user is signed in at the screen. Until then, it asks nothing.
      launchctl print "gui/$(id -u)" > /dev/null 2>&1 || asks_later=yes ;;
    3) fail "
Nobody allowed it within $minutes minutes, so nothing was changed, and $meanwhile. You can still click \"Allow\", or
turn on each \"swarm-worker\" in $in_settings. Then run the same command again." ;;
    4) ;;
    *) exit 1 ;;
  esac
  # After such a wait, sudo may ask again. That has to be over before anything stops.
  as_root true || fail "Nothing was changed, and $meanwhile. Run the same command again."
}

# After what the worker said last. macOS has this number for it, and also if there is really no way to the server. A name that ends
# in .local isn't even found then.
say_if_kept_out() {
  words="(os error 65)"
  case ${server:-$connected} in *.local | *.local[:/]*) last_words | grep -qF "$words" || words="lookup address" ;; esac
  last_words | grep -qF "$words" && in_local_network "${server:-$connected}" || return 0
  echo "
macOS may keep the worker out of your network. Look at the screen of this Mac. If macOS asks about \"swarm-worker\", click \"Allow\".
Otherwise, open $in_settings, and turn on each
\"swarm-worker\" there. If this host isn't online after that, run the same command again."
}

remove_program() {
  ! launchctl print "system/$check" >/dev/null 2>&1 || as_root launchctl bootout "system/$check" || :
  as_root rm -f "$program" "$program.new" "$program.before"
}

# Has launchd start this version from now on. Each step replaces one file at once, and the old and the new ones fit
# together, because the power may go in between: the program finds the folder of its own version. launchd only takes files that
# belong to root, and nobody else may change. A version from before the fixed place runs in its folder, as its own file says.
switch_to() {
  if [ "$1" = "$new" ]; then
    service=$out/new/$service_file
    # What going back takes, and nothing that an earlier update left.
    { [ ! -f "$unit" ] || cp "$unit" "$out/service-before"; } && { [ ! -e "$program.before" ] || as_root rm "$program.before"; } &&
      stop_worker && put_program || return 1
  else
    service=$out/service-before
    stop_worker && { [ ! -e "$program.before" ] || as_root mv -f "$program.before" "$program"; } || return 1
  fi
  as_root install -m 644 -o root -g wheel "$service" "$unit.new" && write_out "$unit.new" &&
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
  if [ -n "${asks_later-}" ]; then
    echo "
You aren't signed in at the screen of this Mac. Until then, macOS lets this host into your network without a question. Once you sign in there,
it keeps the host out, and the host is offline. So sign in now. If macOS asks about \"swarm-worker\", click \"Allow\".
Otherwise, open $in_settings, and turn on each
\"swarm-worker\" there. That is only needed once.
"
  fi
  echo "macOS may say that a background item was added. Leave that on, or the worker won't start any more.
This host is only online while the Mac is awake and Docker runs. Docker Desktop only runs while you are signed in.
More about that: https://github.com/briandilley/oc-swarm/blob/main/docs/guide/mac.md"
}
