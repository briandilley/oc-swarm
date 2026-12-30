# What the scripts here have in common. They read this file, and it does nothing by itself.

# There are two ways to have these scripts. In a copy of the source, the keys and settings of the server are beside them.
# The program oc-swarm carries them, and writes them into a folder of their own for each version, together with
# release.txt. The keys and settings outlive versions, so they are in another folder, which it names in SWARM_FOLDER.
#
# From here on, everything works in the folder with the keys, and $scripts is where the scripts are. If someone reads this
# file a second time, that stays as it is.
if [ -f ./release.txt ]; then
  by_program=yes scripts=$PWD
  cd "${SWARM_FOLDER:?Use the program oc-swarm, which starts this.}"
  shown=$SWARM_FOLDER
elif [ -f ./common.sh ]; then
  by_program='' scripts=. shown=deploy
fi

# For messages: the first is for someone with a copy of the source, and the second for someone with the program, who has
# never seen these scripts.
either() {
  if [ -n "$by_program" ]; then echo "$2"; else echo "$1"; fi
}
do_start=$(either ./deploy/start "oc-swarm server")
do_upgrade=$(either ./deploy/upgrade "oc-swarm update")
do_backup=$(either ./deploy/backup "oc-swarm backup")
do_restore=$(either ./deploy/restore "oc-swarm restore")
do_host=$(either ./deploy/host "oc-swarm host")
do_sign_in_link=$(either ./deploy/sign-in-link "oc-swarm sign-in-link")
# How someone changes a setting such as SWARM_PORT=9000, in one line.
to_set() {
  either "put $1 in deploy/.env, and run $do_start" "oc-swarm settings $1 && $do_start"
}

fail() {
  echo "$1" >&2
  exit 1
}

# Compose reads .env by itself, and these scripts need some of it too.
setting() {
  eval "value=\${$1-}"
  if [ -z "$value" ] && [ -f .env ]; then
    value=$(sed -n "s/^$1=//p" .env | tail -n 1 | tr -d "\"'\r")
  fi
  echo "$value"
}

# The keys belong to whoever started the server first, such as root after sudo. Someone else can't even see then whether
# there are any.
cant_use_keys() {
  [ -d secrets ] && ! { [ -r secrets ] && [ -w secrets ] && [ -x secrets ]; }
}
# For each script that needs them, before it does anything.
needs_keys() {
  # oc-swarm adopt left this in their place.
  [ ! -f secrets ] || fail "$(cat secrets)"
  ! cant_use_keys || fail "The keys of this server belong to $(ls -ldL secrets | awk '{ print $3 }'), in $shown/secrets. Nothing was changed.
$(either "Run the same command with sudo." "Give them to yourself with this, and run it again:
  sudo chown -R $(id -un) '$shown/secrets'")"
}

# A server that starts here for the first time gets new keys. If Docker has one with the same name, those wouldn't open its
# database. Only the program asks, because it always starts in the same folder, and may find a server from a copy of the source.
check_for_another_server() {
  [ -n "$by_program" ] && no_keys_yet || return 0
  where=$(docker ps -a --filter "label=com.docker.compose.project=$project" \
    --format '{{.Label "com.docker.compose.project.working_dir"}}' | head -n 1)
  there=$(docker volume ls -q --filter "label=com.docker.compose.project=$project" --filter label=com.docker.compose.volume=database)
  case $where$there in
    "") ;;
    "$SWARM_FOLDER$there") fail "The encryption key of this server is missing. Nothing was changed. Put it back from where you kept it:
  $shown/secrets/encryption-key
If nobody has it any more: oc-swarm server --replace-encryption-key" ;;
    */deploy | */deploy"$there") fail "This computer has a server already, from the copy of the source in ${where%/deploy}. Nothing was changed.
To have this program look after it, with all its data:
  oc-swarm adopt '${where%/deploy}'" ;;
    "$there") fail "Docker has the data of a server here, but its encryption key isn't in $shown. Nothing was changed.
If someone else started it, or you did it with sudo, do the same again. If it was yours, put the key back from
where you kept it:
  $shown/secrets/encryption-key
If nobody has it any more: oc-swarm server --replace-encryption-key" ;;
    *) fail "This computer has a server already, but its keys aren't in $shown${where:+, but in $where}. Nothing was changed.
If someone else started it, or you did it with sudo, do the same again. For a second server beside
that one, first choose other names and ports, such as these:
  oc-swarm settings SWARM_PROJECT=second
  oc-swarm settings SWARM_IMAGE=second-server:local
  oc-swarm settings SWARM_PORT=9080
  oc-swarm settings SWARM_PREVIEW_PORT=29080" ;;
  esac
}

# Has Git change this copy as the one whom it belongs to, also with sudo. ../update does the same for itself.
git_as_owner() {
  owner=$(ls -ld ../.git | awk '{ print $3 }')
  if [ "$(id -u)" != 0 ] || [ "$owner" = root ]; then
    git "$@"
  elif command -v runuser >/dev/null; then
    runuser -u "$owner" -- git "$@"
  else
    sudo -H -u "$owner" -- git "$@"
  fi
}

# The settings in a file, except for the time zone that ./start adds by itself.
without_zone() {
  [ ! -f "$1" ] || grep -v '^SWARM_TIME_ZONE=' "$1" || [ $? = 1 ]
}

# Waits until these files are on the disk, because the power may go. One that is new or has another
# name now also needs its folder. Without names, sync writes out everything of this computer, and all
# containers here may stand still meanwhile. So that is only for disks that can't do it for a folder.
write_out() {
  sync "$@" 2>/dev/null || sync
}

# Changes only that line of .env, and all at once, because the power may go.
set_zone() {
  [ ! -f .env ] || [ "$(sed -n 's/^SWARM_TIME_ZONE=//p' .env | tail -n 1)" != "$1" ] || return 0
  rm -f secrets/settings
  # So that it stays as private as it was.
  [ ! -f .env ] || cp -p .env secrets/settings || return 1
  { without_zone .env && echo "SWARM_TIME_ZONE=$1"; } > secrets/settings &&
    write_out secrets/settings && mv secrets/settings .env
}

# With other names, a second installation on this computer can't touch the first one.
project=$(setting SWARM_PROJECT)
project=${project:-oc-swarm}
image=$(setting SWARM_IMAGE)
image=${image:-oc-swarm-server:local}
new=${image%:*}:new
before=${image%:*}:before-upgrade
files="-f compose.yaml"
# The containers beside the server belong to its version, so their images are built and changed
# together. This one builds agent programs with other versions of OpenCode.
builder_of() {
  echo "${1%:*}-builder:${1##*:}"
}
SWARM_BUILDER_IMAGE=$(builder_of "$image")
export SWARM_BUILDER_IMAGE
# The one for OpenCode Mobile is on unless someone turned it off.
phones_of() {
  echo "${1%:*}-phones:${1##*:}"
}
SWARM_PHONES_IMAGE=$(phones_of "$image")
export SWARM_PHONES_IMAGE
# Whoever chose `on` hears of a mistake as an error. If nobody chose, $phones_optional says so, and then no problem with
# phones may ever keep the server from starting or an upgrade from going through. $no_phones is why phones can't connect
# for now, with what to do. What they had stays meanwhile, and only goes if someone chooses `off`.
phones=$(setting SWARM_PHONES) phones_optional='' no_phones=''
case $phones in
  "") phones=on phones_optional=yes ;;
  off) phones= ;;
esac
without_phones() {
  phones='' no_phones="Phones can't connect, because $1"
  files=${files% -f phones-port.yaml}
}
# What the settings alone rule out doesn't need the download either.
if [ -n "$phones_optional" ]; then
  if_wanted="If that should stay so, this turns them off: $(to_set SWARM_PHONES=off)"
  case $(setting SWARM_URL) in
    https://*) ;;
    "") [ "$(setting SWARM_OPEN_TO)" != computer ] || without_phones "only this computer can open the server. $if_wanted" ;;
    *) without_phones "they need HTTPS, and SWARM_URL has no https:// address. $if_wanted" ;;
  esac
fi
# As in compose.yaml.
database_image=postgres:17-alpine

# Which version this source is, for what is downloaded or built.
# The commit is that of the version, also if this copy has newer guides.
read_version() {
  if [ -n "$by_program" ]; then
    SWARM_VERSION=$(sed -n 's/^version //p' "$scripts/release.txt")
    SWARM_COMMIT=$(sed -n 's/^commit //p' "$scripts/release.txt")
  else
    SWARM_VERSION=$(../version 2>/dev/null) || SWARM_VERSION=unknown
    SWARM_COMMIT=$(../version --commit 2>/dev/null) || SWARM_COMMIT=
  fi
  export SWARM_VERSION SWARM_COMMIT
}
# The text with a line for each download of a version. ready-made.sh says why it can be trusted. The program only has its
# own by itself, and gets that of an older one from GitHub if the image swarm-tools here says that it is from there.
downloads_of() {
  if [ -z "$by_program" ]; then
    git cat-file tag "v$1" 2>/dev/null
  elif [ "$1" = "$SWARM_VERSION" ]; then
    cat "$scripts/release.txt"
  else
    cat "$SWARM_FOLDER/tags/$1" 2>/dev/null
  fi
}
read_version

# What an image says about itself: `version` or `revision`, which is the commit. Nothing if it is from
# before there were versions. Also works for a container.
label_of() {
  docker inspect -f "{{index .Config.Labels \"org.opencontainers.image.$1\"}}" "$2" 2>/dev/null || true
}

# Which server has the data from now on. The program looks here if the image is gone, such as after ./remove.
note_version() {
  [ -n "$by_program" ] || return 0
  label_of version "$image" > .server-version.new && mv .server-version.new server-version
}

# Not every command needs all files. Without this, Compose advises to remove the container for phones.
export COMPOSE_IGNORE_ORPHANS=true

compose() {
  # shellcheck disable=SC2086 # Several words on purpose.
  if [ -n "$by_program" ]; then
    # The names in $files are without folders, because one with a space would be two words.
    (cd "$scripts" && docker compose -p "$project" --project-directory "$SWARM_FOLDER" $files "$@")
  else
    docker compose -p "$project" $files "$@"
  fi
}

# Runs something with the version of this source, which is here but isn't in use yet.
with_new() {
  (export SWARM_IMAGE="$new" SWARM_BUILDER_IMAGE="$(builder_of "$new")" \
    SWARM_PHONES_IMAGE="$(phones_of "$new")" && "$@")
}

# Gives one version of the server another name, and the containers beside it too if they are there.
tag() {
  docker tag "$1" "$2" || return 1
  tag_beside "$(builder_of "$1")" "$(builder_of "$2")" || return 1
  if has_image "$(phones_of "$1")"; then
    docker tag "$(phones_of "$1")" "$(phones_of "$2")" || [ -n "$phones_optional" ]
  else
    # It can be missing, and the one of another version wouldn't fit.
    docker image rm "$(phones_of "$2")" >/dev/null 2>&1 || true
  fi
}
tag_beside() {
  if has_image "$1"; then docker tag "$1" "$2"; fi
}

# Both have another name by now, or nobody needs them.
remove_new() {
  docker image rm "$new" >/dev/null 2>&1 || true
  docker image rm "$(builder_of "$new")" >/dev/null 2>&1 || true
  docker image rm "$(phones_of "$new")" >/dev/null 2>&1 || true
}

# Those that aren't there yet.
make_secrets() {
  for secret in database-password encryption-key certificate-key; do
    if [ ! -s "secrets/$secret" ]; then
      mkdir -p -m 700 secrets
      # The containers' own users read this file, and the folder keeps others out.
      od -An -N32 -tx1 /dev/urandom | tr -d ' \n' > "secrets/$secret"
      chmod 644 "secrets/$secret"
    fi
  done
}

# Has the server's program do one thing, next to the running server or without it.
ask_server() {
  compose run --rm -T --no-deps "$@"
}

# Where the server finds a database, as in compose.yaml.
address_of() {
  echo "postgres://swarm@%2Frun%2Fdatabase/$1"
}

in_database() {
  compose exec -T database "$@"
}

# Runs SQL outside of the server's database, so that this may rename or copy it. Another
# database can come second.
sql() {
  in_database env PGOPTIONS=--client-min-messages=warning \
    psql -qAtX -v ON_ERROR_STOP=1 -U swarm -d "${2:-postgres}" -c "$1"
}

# Gives the server one database, and the one that it had until now another name. All or nothing.
swap() {
  sql "BEGIN; ALTER DATABASE swarm RENAME TO $2; ALTER DATABASE $1 RENAME TO swarm; COMMIT"
}

start_database() {
  # Before the database gets a new container, because ./start has to work after that. While something
  # else has to be finished first, ./start would come back here.
  if [ ! -d secrets/restoring ] && [ ! -f secrets/going-back ] && lacks_socket; then
    "$scripts/start" --check || fail "Nothing was changed, and the server still runs."
  fi
  compose up -d database >/dev/null 2>&1 || fail "The database doesn't start. See: docker compose -p $project logs"
  tries=0
  # While it sets up a new database, its image runs PostgreSQL for a moment from a script.
  until in_database sh -c '[ "$(cat /proc/1/comm)" = postgres ] && pg_isready -q -U swarm'; do
    tries=$((tries + 1))
    [ "$tries" -lt 60 ] || fail "The database isn't ready. See: docker compose -p $project logs"
    sleep 1
  done
  remove_leftovers
  settle || fail "Nothing is lost, but the server can't run yet. Once Docker works, $do_start tries this again."
  give_server_the_socket
}

# The database had a network once. Whether a server still runs from then.
lacks_socket() {
  server=$(compose ps -q server) || fail "Docker doesn't say whether the server runs. Try again."
  [ -n "$server" ] || return 1
  ! docker inspect -f '{{.Mounts}}' "$server" | grep -q /run/database
}

# Such a server has just lost its database. The same version goes on with the socket.
give_server_the_socket() {
  lacks_socket || return 0
  "$scripts/start" >/dev/null || fail "The server doesn't start again, as it says above. Its data is unchanged."
}

# If Ctrl+C ends ask_server right after Docker made its container, that never starts and stays.
# Those of the last minute stay too, because another script may be about to start one.
remove_leftovers() {
  left=$(docker ps -a --filter "label=com.docker.compose.project=$project" --filter status=created \
    --filter label=com.docker.compose.oneoff=True --format '{{.ID}} {{.RunningFor}}') || return 0
  for one in $(echo "$left" | grep -v second | cut -d ' ' -f 1); do
    docker rm -v "$one" >/dev/null 2>&1 || true
  done
}

# Waits for a swap that is still under way. If Ctrl+C ends Docker's command, what that started in
# the container goes on.
has_database() {
  sql "BEGIN; LOCK TABLE pg_database IN SHARE MODE; SELECT count(*) FROM pg_database WHERE datname = '$1'; COMMIT"
}

# A power cut can end ./restore and ./upgrade between two steps that belong together. Both
# write down first what they are about to do, and whichever script runs next goes on from
# there. All steps can run twice, because the power may go again.
settle() {
  # Not in $note, which has what ./start still wants to say.
  for writer in secrets/restoring/process secrets/going-back; do
    [ -s "$writer" ] || continue
    process=$(cat "$writer")
    if [ "$process" != $$ ] && ps -p "$process" -o args= 2>/dev/null | grep -Eq 'restore|upgrade'; then
      echo "A restore or an upgrade is under way here. Wait until it is done." >&2
      return 1
    fi
  done
  [ ! -d secrets/restoring ] || settle_restore || return 1
  [ ! -f secrets/going-back ] || undo_upgrade
}

# Gives the server the keys and the version that belong to the database it has now.
settle_restore() {
  notes=secrets/restoring
  if [ -f "$notes/undo" ]; then
    there=$(has_database swarm_old) || return 1
    [ "$there" = 0 ] || swap swarm_old swarm_new || return 1
  fi
  # The restored database has this name until the server gets it.
  there=$(has_database swarm_new) || return 1
  if [ "$there" = 0 ]; then keys=new version=$new; else keys=old version=$before; fi
  # Into the same files, which containers may have open.
  for key in encryption-key certificate-key; do
    cat "$notes/$keys-$key" > "secrets/$key" || return 1
  done
  # Someone may have deleted it. Not being able to ask is something else.
  there=$(docker image ls -q "$version") || return 1
  [ -z "$there" ] || tag "$version" "$image" || return 1
  # Usage is added up for the days of this time zone, so it goes on with the same one.
  if [ "$keys" = new ] && [ -s "$notes/zone" ]; then
    set_zone "$(cat "$notes/zone")" || return 1
  fi
  # The database and Docker write out their own part. What is in .env is there already, but not its name.
  write_out secrets/encryption-key secrets/certificate-key secrets . || return 1
  rm -rf secrets/restored
  mv "$notes" secrets/restored || return 1
  # Before the other databases go, because those tell how to read the notes.
  write_out secrets || return 1
  # What is left tells ./restore that it has loaded this backup already.
  rm -f secrets/restored/*-key || true
  [ "$keys" = new ] || rm -rf secrets/restored
  sql "DROP DATABASE IF EXISTS swarm_old" && sql "DROP DATABASE IF EXISTS swarm_new" || true
}

# Gives the version from before its database again.
undo_upgrade() {
  echo $$ > secrets/going-back && write_out secrets/going-back secrets || return 1
  compose stop server >/dev/null 2>&1 || true
  tag "$before" "$image" || return 1
  there=$(has_database swarm_old) || return 1
  [ "$there" = 0 ] || swap swarm_old swarm_new || return 1
  rm secrets/going-back
  sql "DROP DATABASE IF EXISTS swarm_new" || true
}

# In a file of several lines like name=value.
value_of() {
  sed -n "s/^$1=//p" "$2" | head -n 1
}

checksums() {
  if command -v sha256sum >/dev/null; then sha256sum "$@"; else shasum -a 256 "$@"; fi
}

# Where backups go if nobody says a folder. A copy of the source has no good place for them.
backup_folder() {
  folder=$(setting SWARM_BACKUP_FOLDER)
  [ -n "$folder" ] || [ -z "$by_program" ] || folder=$SWARM_FOLDER/backups
  echo "$folder"
}

. "$scripts/ready-made.sh"
