# What the scripts here have in common. They read this file, and it does nothing by itself.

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

# With other names, a second installation on this computer can't touch the first one.
project=$(setting SWARM_PROJECT)
project=${project:-oc-swarm}
image=$(setting SWARM_IMAGE)
image=${image:-oc-swarm-server:local}
files="-f compose.yaml"

compose() {
  # shellcheck disable=SC2086 # Several words on purpose.
  docker compose -p "$project" $files "$@"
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

in_database() {
  compose exec -T database "$@"
}

# Runs SQL outside of the server's database, so that this may rename or copy it.
sql() {
  in_database env PGOPTIONS=--client-min-messages=warning \
    psql -qAtX -v ON_ERROR_STOP=1 -U swarm -d postgres -c "$1"
}

# Gives the server one database, and the one that it had until now another name. All or nothing.
swap() {
  sql "BEGIN; ALTER DATABASE swarm RENAME TO $2; ALTER DATABASE $1 RENAME TO swarm; COMMIT"
}

start_database() {
  compose up -d database >/dev/null 2>&1 || fail "The database doesn't start. See: docker compose -p $project logs"
  tries=0
  until in_database pg_isready -q -h 127.0.0.1 -U swarm; do
    tries=$((tries + 1))
    [ "$tries" -lt 60 ] || fail "The database isn't ready. See: docker compose -p $project logs"
    sleep 1
  done
}

# In a file of several lines like name=value.
value_of() {
  sed -n "s/^$1=//p" "$2" | head -n 1
}

checksums() {
  if command -v sha256sum >/dev/null; then sha256sum "$@"; else shasum -a 256 "$@"; fi
}
