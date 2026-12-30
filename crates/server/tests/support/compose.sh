#!/bin/sh
# Stands in for Docker with Compose, because that isn't on every computer that runs the tests.
# The database is a real container. Images are files with the path of a program, and the server
# is that program. $STAND_IN has a folder for all this.
set -eu
. "$STAND_IN/settings"
images=$STAND_IN/images

stop() {
  [ -f "$STAND_IN/process" ] || return 0
  process=$(cat "$STAND_IN/process")
  rm "$STAND_IN/process" "$STAND_IN/runs"
  kill "$process" 2>/dev/null || return 0
  while kill -0 "$process" 2>/dev/null; do sleep 0.05; done
}

# Becomes what an image has, with the settings from compose.yaml.
program() {
  image=${SWARM_IMAGE:-oc-swarm-server:local}
  # Containers have their own ports, and here other tests run at the same time.
  if [ -n "$previews" ]; then
    SWARM_PREVIEW_PORTS=$(echo "$SWARM_PREVIEW_PORTS" | sed 's/[0-9][0-9]*/0/g')
  else
    [ -n "$name" ] || unset SWARM_PREVIEW_PORTS
  fi
  [ -n "$name" ] || unset SWARM_PREVIEW_NAME
  # Only the file for phones gives the server their socket, whatever the settings say.
  if [ -n "$phones" ]; then export SWARM_PHONES="$STAND_IN/phones.sock"; else unset SWARM_PHONES; fi
  if [ -n "$phones_port" ]; then export SWARM_PHONES_PORT=0; else unset SWARM_PHONES_PORT; fi
  exec env SWARM_LISTEN="127.0.0.1:${SWARM_PORT:-8080}" SWARM_URL="${SWARM_URL:-http://localhost:8080}" \
    DATABASE_URL="$(echo "$url" | sed "s|@[^/]*/|@$database/|")" \
    DATABASE_PASSWORD_FILE=secrets/database-password \
    SWARM_ENCRYPTION_KEY_FILE="$key" SWARM_CERTIFICATE_KEY_FILE=secrets/certificate-key \
    SWARM_WAITING_FILES="$STAND_IN/waiting-files" \
    "$(cat "$images/$image")" "$@"
}
url=postgres://swarm@socket/swarm
previews=
name=
phones=
phones_port=

# Like Docker, if this computer's ports aren't all free. $STAND_IN/taken has one of another program.
taken() {
  [ -f "$STAND_IN/taken" ] || return 1
  port=$(cat "$STAND_IN/taken")
  case ",$1," in *",$port,"*) ;; *) return 1 ;; esac
  echo "Error response from daemon: Bind for 127.0.0.1:$port failed: port is already allocated" >&2
}
key=secrets/encryption-key

case $1 in
  image)
    case $2 in
      inspect) exec test -f "$images/$3" ;;
      ls) [ ! -f "$images/$4" ] || echo "$4"; exit ;;
      rm) rm -f "$STAND_IN/labels/$3"; exec rm "$images/$3" ;;
    esac ;;
  version) echo amd64; exit ;;
  # $STAND_IN/registry has a file for each image: the program, its version and its commit. ./check-ready-made does
  # this with the real Docker.
  pull)
    for one; do :; done
    from=$STAND_IN/registry/${one#*/}
    [ -f "$from" ] || { echo "Error response from daemon: manifest unknown" >&2; exit 1; }
    if [ "$(cat "$STAND_IN/tampered" 2>/dev/null)" = "$(basename "${one%@*}")" ]; then
      echo "filesystem layer verification failed for digest ${one#*@}" >&2
      exit 1
    fi
    mkdir -p "$(dirname "$images/$one")" "$(dirname "$STAND_IN/labels/$one")"
    head -n 1 "$from" > "$images/$one"
    exec sed 1d "$from" > "$STAND_IN/labels/$one" ;;
  # Which source it was built from. Only the server that runs has no colon in its name.
  inspect)
    # Docker starts one that ended again, and each time it ends again. Nothing here does that, so it only counts.
    case $* in *RestartCount*)
      ends=$(cat "$STAND_IN/ends" 2>/dev/null || echo 0)
      [ -f "$STAND_IN/process" ] && kill -0 "$(cat "$STAND_IN/process")" 2>/dev/null || ends=$((ends + 2))
      echo "$ends" > "$STAND_IN/ends"
      echo "$ends"; exit ;;
    esac
    case $* in *image.version*) line=1 ;; *image.revision*) line=2 ;; *) line= ;; esac
    case $* in *.Config.Env*) sed -n 1p "$STAND_IN/labels/server"; echo "SWARM_URL=$(cat "$STAND_IN/url")"; exit ;; esac
    if [ -n "$line" ]; then sed -n "${line}p" "$STAND_IN/labels/$4" 2>/dev/null || :; exit; fi
    # Asked about the server, for what it has of the outside.
    [ -f "$STAND_IN/without-socket" ] || echo /run/database; exit ;;
  tag)
    rm -f "$STAND_IN/labels/$3"
    [ ! -f "$STAND_IN/labels/$2" ] || cp "$STAND_IN/labels/$2" "$STAND_IN/labels/$3"
    exec cp "$images/$2" "$images/$3" ;;
  # Only for the test of these. It writes how old they seem.
  ps)
    # What the program asks for, about the server and about another one that Docker has.
    case $* in
      *service=database*'{{.ID}}'*) echo "$container"; exit ;;
      *'compose.project"}} {{.ID}}'*) [ ! -f "$STAND_IN/started-as" ] || cat "$STAND_IN/started-as"; exit ;;
      *'{{.State}}'*)
        [ -f "$STAND_IN/process" ] || exit 0
        if kill -0 "$(cat "$STAND_IN/process")" 2>/dev/null; then echo server running; else echo server exited; fi
        exit ;;
      *working_dir*) [ ! -f "$STAND_IN/another" ] || cat "$STAND_IN/another"; exit ;;
    esac
    [ -f "$STAND_IN/leftovers" ] || exit 0
    "$docker" "$@" | sed "s/ .*/ $(cat "$STAND_IN/leftovers")/"
    exit ;;
  rm | exec) exec "$docker" "$@" ;;
  # What `start` does to find out which ports are free.
  run)
    for one; do case $one in 127.0.0.1:*) all=${all-},${one##*:} ;; esac; done
    if taken "$all"; then exit 125; fi
    exit ;;
  volume)
    case $2 in
      ls)
        case $* in *volume=database*) [ ! -f "$STAND_IN/kept" ] || echo oc-swarm_database; exit ;; esac
        [ ! -f "$STAND_IN/phones" ] || echo oc-swarm_phones-people; exit ;;
      rm) echo "$3" >> "$STAND_IN/deleted"; rm -f "$STAND_IN/phones"; exit ;;
    esac ;;
  port)
    case $* in *8080/tcp) [ ! -f "$STAND_IN/port" ] || echo "0.0.0.0:$(cat "$STAND_IN/port")"; exit ;; esac
    exec sed 's/^/x -> 127.0.0.1:/' "$STAND_IN/ports" ;;
esac
shift
while :; do
  # The keys and settings are there, and not beside the scripts.
  if [ "$1" = --project-directory ]; then cd "$2"; shift 2; fi
  [ "$1 ${2-}" != "-f previews.yaml" ] || previews=yes
  [ "$1 ${2-}" != "-f preview-name.yaml" ] || name=yes
  [ "$1 ${2-}" != "-f phones.yaml" ] || phones=yes
  [ "$1 ${2-}" != "-f phones-port.yaml" ] || phones_port=yes
  case $1 in -p | -f) shift 2 ;; *) break ;; esac
done
command=$1
shift
case $command in
  build)
    # Only what it is asked for.
    case " $* " in *" server "*)
      cp "$STAND_IN/next" "$images/${SWARM_IMAGE:-oc-swarm-server:local}"
      mkdir -p "$STAND_IN/labels"
      printf '%s\n' "${SWARM_VERSION-}" "${SWARM_COMMIT-}" > "$STAND_IN/labels/${SWARM_IMAGE:-oc-swarm-server:local}" ;;
    esac
    # The containers beside the server only say which version they are from.
    case " $* " in *" builder "*) cp "$STAND_IN/next" "$images/$SWARM_BUILDER_IMAGE" ;; esac
    case " $* " in *" phones "*)
      [ ! -f "$STAND_IN/no-phones-part" ] || { echo "failed to solve: no internet" >&2; exit 1; }
      cp "$STAND_IN/next" "$images/$SWARM_PHONES_IMAGE" ;;
    esac ;;
  exec)
    if [ "$2" = server ]; then
      shift 3
      # The one that runs already has its settings.
      SWARM_URL=$(cat "$STAND_IN/url")
      program "$@"
    fi
    shift 2
    if [ "$1" = df ] && [ -f "$STAND_IN/df" ]; then exec cat "$STAND_IN/df"; fi
    exec "$docker" exec -i "$container" "$@" ;;
  run)
    while [ "$1" != server ]; do
      case $1 in
        -e) case $2 in DATABASE_URL=*) url=${2#*=} ;; esac; shift 2 ;;
        # Another file in place of the key.
        -v) key=${2%%:*}; shift 2 ;;
        *) shift ;;
      esac
    done
    shift
    program "$@" ;;
  ps)
    # Also one that is only stopped.
    [ "$1" != -aq ] || [ ! -f "$STAND_IN/zone" ] || { echo server; exit; }
    [ ! -f "$STAND_IN/process" ] || echo server ;;
  up)
    [ "${2-}" != database ] || exit 0
    if [ "${2-}" = builder ]; then
      [ ! -f "$STAND_IN/no-builder" ] || { echo "Error response from daemon: no space left" >&2; exit 1; }
      [ -f "$images/$SWARM_BUILDER_IMAGE" ] || cp "$STAND_IN/next" "$images/$SWARM_BUILDER_IMAGE"
      exec cp "$images/$SWARM_BUILDER_IMAGE" "$STAND_IN/builder"
    fi
    # From the image of the server.
    if [ "${2-}" = github ]; then
      [ ! -f "$STAND_IN/no-github" ] || { echo "Error response from daemon: no space left" >&2; exit 1; }
      exec cp "$images/${SWARM_IMAGE:-oc-swarm-server:local}" "$STAND_IN/github"
    fi
    if [ "${2-}" = phones ]; then
      [ ! -f "$STAND_IN/no-phones" ] || { echo "Error response from daemon: no such sysctl" >&2; exit 1; }
      [ -f "$images/$SWARM_PHONES_IMAGE" ] || cp "$STAND_IN/next" "$images/$SWARM_PHONES_IMAGE"
      exec cp "$images/$SWARM_PHONES_IMAGE" "$STAND_IN/phones"
    fi
    now=$(cat "$images/${SWARM_IMAGE:-oc-swarm-server:local}")
    case $* in *--force-recreate*) stop ;; esac
    # It may have ended without anyone asking for that. Compose also starts it again if its
    # settings changed.
    if [ ! -f "$STAND_IN/without-socket" ] && [ "$(cat "$STAND_IN/runs" 2>/dev/null)" = "$now" ] &&
      [ "$(cat "$STAND_IN/zone" 2>/dev/null)" = "${SWARM_TIME_ZONE-}$phones$phones_port" ] &&
      kill -0 "$(cat "$STAND_IN/process")" 2>/dev/null; then exit 0; fi
    stop
    rm -f "$STAND_IN/without-socket"
    # Docker reads the keys from there again at each start of the container, and never from another place.
    pwd > "$STAND_IN/keys-from"
    : > "$STAND_IN/ports"
    if [ -n "$previews" ]; then
      if taken "$SWARM_PREVIEW_PORTS"; then exit 1; fi
      echo "$SWARM_PREVIEW_PORTS" | tr , '\n' > "$STAND_IN/ports"
    fi
    # A container doesn't end with the terminal of whoever started it.
    (trap '' HUP && program) >> "$STAND_IN/log" 2>&1 3>&- &
    echo $! > "$STAND_IN/process"
    [ ! -d "$STAND_IN/labels" ] || cp "$STAND_IN/labels/${SWARM_IMAGE:-oc-swarm-server:local}" "$STAND_IN/labels/server" 2>/dev/null || :
    echo "${SWARM_TIME_ZONE-}$phones$phones_port" > "$STAND_IN/zone"
    echo "${SWARM_URL:-http://localhost:${SWARM_PORT:-8080}}" > "$STAND_IN/url"
    echo "$now" > "$STAND_IN/runs" ;;
  stop) stop ;;
  down) stop; rm -f "$STAND_IN/zone" ;;
  restart) stop; "$0" compose ${previews:+-f previews.yaml} ${name:+-f preview-name.yaml} ${phones:+-f phones.yaml} \
    ${phones_port:+-f phones-port.yaml} up -d ;;
  logs) cat "$STAND_IN/log" ;;
esac
