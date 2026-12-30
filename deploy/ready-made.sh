# Where the parts of a version come from: downloaded as CI built them, or built here. The scripts read this
# through common.sh, and it does nothing by itself.
#
# The tag of a version has a line for each download, with its checksum. People trust that tag for the source
# already, and ./update notices if someone changes it. So it doesn't matter who could change a file on its way,
# or where it is. ADR 0066 says more. The program oc-swarm has the same lines built in, for its own version.

# Other places, such as a mirror. What comes from there is checked in the same way.
images_from=$(setting SWARM_IMAGES_FROM)
images_from=${images_from:-ghcr.io/briandilley/oc-swarm}
files_from=$(setting SWARM_FILES_FROM)
files_from=${files_from:-https://github.com/briandilley/oc-swarm/releases/download}

or_build=$(either "
To build from source instead, add --build." "")

# Decides it for these parts. After that, $why is the reason for building, and empty for downloading.
choose_source() {
  why='' downloads='' carried=''
  arch=${for_arch-}
  [ -n "$arch" ] || arch=$(docker version --format '{{.Server.Arch}}' 2>/dev/null) || arch=
  case ${from_source-}$SWARM_VERSION in
    yes*) why="you asked for that" ;;
    unknown)
      why="Git can't say which version this copy has"
      # Such as with sudo in someone's own copy.
      case $(git rev-parse HEAD 2>&1) in
        *ownership* | *"owned by"*) why="Git doesn't read a copy that belongs to another user. To download instead, run this as that one" ;;
      esac ;;
    *changed) why="files of this copy were changed" ;;
    *+*) why="this copy has changes that are in no published version" ;;
  esac
  [ -z "$by_program" ] || downloads_of "$SWARM_VERSION" | grep -q '^download ' || why="somebody built this program themselves"
  [ -z "$why" ] || return 0
  # Whatever else the message says, only whole lines of this form count.
  downloads=$(downloads_of "$SWARM_VERSION" |
    sed -nE "s/^download ([a-z]+) $arch sha256:([0-9a-f]{64}) ([0-9]{1,12})\$/\1 \2 \3/p") || downloads=
  for each; do
    case $(echo "$downloads" | grep -c "^$each ") in
      0) why="version $SWARM_VERSION has no download for this computer${arch:+ ($arch)}" ;;
      1) ;;
      *) fail "Stop: the tag of version $SWARM_VERSION names two downloads for one part, and no real version does. Nothing was
changed. Tell the maintainers." ;;
    esac
  done
  [ ! -f "downloads/$SWARM_VERSION-$arch/checksums" ] || carried=downloads/$SWARM_VERSION-$arch
}

# Whoever can't look at them has to count them as there.
no_keys_yet() {
  ! cant_use_keys && [ ! -e secrets/encryption-key ]
}

# The program has no source that it could build. $1 is what is missing.
needs_source() {
  [ -z "$by_program" ] || fail "There is no download of $1, because $why.
To build it yourself, get the source: https://github.com/briandilley/oc-swarm"
}

# Whether this computer has nothing of a server yet. If Docker can't say so, it counts as having one.
no_server_yet() {
  no_keys_yet || return 1
  there=$(docker ps -aq --filter "label=com.docker.compose.project=$project" 2>/dev/null) && [ -z "$there" ] || return 1
  there=$(docker volume ls -q --filter "label=com.docker.compose.project=$project" 2>/dev/null) && [ -z "$there" ] || return 1
  there=$(docker image ls -q "$image" 2>/dev/null) && [ -z "$there" ]
}

# main and develop get their commits some time before those are a version. Whoever clones in between would build
# everything. So a copy that is exactly as it came goes back to the newest version that is out, and this starts the
# script of that one instead. $1 is the script, $2 the parts that it needs, and the rest are its arguments.
# If anything isn't sure, the copy stays as it is.
take_finished_version() {
  script=$1 parts=$2
  shift 2
  # Only once, whatever the other script does. A program is always a version by itself.
  [ -z "${from_source-}${SWARM_TOOK_VERSION-}$by_program" ] || return 0
  case $SWARM_VERSION in unknown | *changed) return 0 ;; *+*) ;; *) return 0 ;; esac
  # With sudo, Git works in someone's own copy too, but then they couldn't change these files any more.
  # shellcheck disable=SC3067 # All shells that run this know -O.
  [ -O .. ] && [ -O ../.git ] || return 0
  follows=$(../version --follows) || return 0
  branch=main
  [ "$follows" != beta ] || branch=develop
  # Not one with commits of its own, and not an older one that someone chose.
  here=$(git rev-parse --verify -q HEAD) &&
    [ "$here" = "$(git rev-parse --verify -q "refs/remotes/origin/$branch")" ] || return 0
  # What ./download puts together is for another computer, so only a server of this copy matters then.
  if [ "$script" = download ]; then no_keys_yet; else no_server_yet; fi || return 0
  finished=$(../version --newest "$follows" 2>/dev/null) || return 0
  # It would be built too if it has no downloads for this computer.
  # shellcheck disable=SC2086 # One word for each part.
  (SWARM_VERSION=$finished && choose_source $parts && [ -z "$why" ]) >/dev/null 2>&1 || return 0
  # Unlike --hard, this stops if it would replace a file of someone.
  git reset -q --keep "refs/tags/v$finished" 2>/dev/null || return 0
  echo "Taking version $finished, because what came after it isn't a finished version yet."
  [ "$script" = download ] ||
    echo "To build that instead, end this, run git pull, and then the same command with --build."
  # Git has replaced this file by now, so nothing here may run any more.
  exec env SWARM_TOOK_VERSION=yes "./$script" "$@"
}

sum_of() {
  echo "$downloads" | awk -v part="$1" '$1 == part { print $2 }'
}
size_of() {
  echo "$downloads" | awk -v part="$1" '$1 == part { print $3 }'
}

# Says which of the two happens. $1 is a name for all of the parts after it.
say_source() {
  name=$1 total=0
  shift
  if [ -n "$why" ]; then
    needs_source "$name"
    echo "Building $name from source, because $why."
  elif [ -n "$carried" ]; then
    echo "Taking $name from $shown/$carried, version $SWARM_VERSION."
  else
    for each; do total=$((total + $(size_of "$each"))); done
    echo "Downloading $name, version $SWARM_VERSION. That is up to $(((total + 999999) / 1000000)) MB."
  fi
}

changed_download() {
  fail "Stop: $1 isn't what was built for version $SWARM_VERSION, so it wasn't used. It was damaged on its way, or
someone changed it. Try again. If this comes back, tell the maintainers.$(either " What the source here says can still be
built, with --build." "")"
}
no_download() {
  fail "$1 can't be downloaded. Run this again, and it goes on with what is here already.$or_build"
}

name_of() {
  case $1 in
    server) echo "The server" ;;
    builder) echo "The part that tries other versions of OpenCode" ;;
    phones) echo "The part for phones" ;;
    tools) echo "The image swarm-tools" ;;
    worker | macworker) echo "The worker" ;;
  esac
}

# What Docker calls the image of a part before it gets its usual name.
downloaded() {
  if [ -n "$carried" ]; then
    echo "oc-swarm-download-$1:$SWARM_VERSION"
  else
    echo "$images_from/$1@sha256:$(sum_of "$1")"
  fi
}

# Everyone may have our images. But Docker sends the login that someone has saved for the same registry, and if that one is
# refused, such as an old token, there is no image either. So this asks again without it, and nobody's settings change.
# $1 is the image, and $2 an option for docker pull. If it fails, $problem says why.
get_image() {
  { problem=$(docker pull ${2:+"$2"} "$1" 2>&1 >&3); } 3>&1 && return
  case $problem in *denied* | *nauthorized*) ;; *) return 1 ;; esac
  # Settings without logins don't say either which Docker to use.
  uses=${DOCKER_HOST:-$(docker context inspect --format '{{.Endpoints.docker.Host}}' 2>/dev/null || :)}
  no_logins=$(mktemp -d) && got=yes || return 1
  { DOCKER_CONFIG=$no_logins DOCKER_HOST=$uses docker pull ${2:+"$2"} "$1" 2>/dev/null >&3; } 3>&1 || got=
  rm -rf "$no_logins"
  [ -n "$got" ] || return 1
  [ -n "${said_login-}" ] || echo "${1%%/*} refused the login that Docker has saved for it, so this went without one.
If you don't need that login any more: docker logout ${1%%/*}"
  said_login=yes
}

# Docker itself compares each part of an image with its checksum. $2 is an option for it.
pull() {
  ! get_image "$(downloaded "$1")" "${2-}" || return 0
  echo "$problem" >&2
  case $problem in
    *"verification failed"* | *"unexpected commit"* | *"size validation"*) changed_download "$(name_of "$1")" ;;
  esac
  no_download "$(name_of "$1")"
}

# Everything that was carried here, once.
load_carried() {
  (cd "$carried" && checksums -c checksums >/dev/null 2>&1) ||
    fail "The files in $shown/$carried are damaged. Copy that folder again from where you downloaded it."
  docker load -q -i "$carried/images.tar" >/dev/null || fail "Docker can't take the images in $shown/$carried."
}

# Images by the names of their parts. They only get their usual names once all of them are here.
download_images() {
  [ -z "$carried" ] || load_carried
  for each; do
    [ -n "$carried" ] || pull "$each"
    from=$(label_of revision "$(downloaded "$each")")
    [ "$from" = "$SWARM_COMMIT" ] || fail "Stop: $(name_of "$each") was built from another commit than $(either "this copy has" "version $SWARM_VERSION"), so it wasn't used.
Tell the maintainers.$(either " To build from source instead, add --build." "")"
  done
  for each; do
    docker tag "$(downloaded "$each")" "$(image_of "$each")" || fail "Docker can't name the image of version $SWARM_VERSION."
  done
  if [ -n "$carried" ]; then set -- server builder phones tools; fi
  # Otherwise, Docker would keep each version under this name.
  for each; do docker image rm "$(downloaded "$each")" >/dev/null 2>&1 || :; done
}

# The image swarm-tools can be someone's own, and then nothing here may replace it. What it says about itself isn't enough,
# because one that somebody made from ours says the same. So this compares it with what its version really has, and Docker
# only gets a few KB for that if it is ours. After this, $whose is `ours`, `theirs`, or `unknown`.
look_whose_tools() {
  whose=theirs was=$(label_of version swarm-tools)
  case $was in "" | *[!0-9a-z.-]*) return 0 ;; esac
  sum=$(downloads_of "$was" | sed -nE "s/^download tools $arch sha256:([0-9a-f]{64}) [0-9]{1,12}\$/\1/p")
  # A build of someone's own, or no answer from GitHub.
  [ ${#sum} = 64 ] || { whose=unknown; return 0; }
  there=$images_from/tools@sha256:$sum
  (get_image "$there" -q) >/dev/null 2>&1 || { whose=unknown; return 0; }
  [ "$(image_id "$there")" != "$(image_id swarm-tools)" ] || whose=ours
  docker image rm "$there" >/dev/null 2>&1 || :
}

image_id() {
  docker image inspect -f '{{.Id}}' "$1" 2>/dev/null || echo "no $1"
}

# With the names that with_new gives them.
image_of() {
  case $1 in
    server) echo "${SWARM_IMAGE:-$image}" ;;
    builder) echo "$SWARM_BUILDER_IMAGE" ;;
    phones) echo "$SWARM_PHONES_IMAGE" ;;
    tools) echo swarm-tools ;;
  esac
}

# Gets file $1 of the release into $2. $3 is what people call it, and $4 is an option for curl.
fetch() {
  from=$files_from/v$SWARM_VERSION/$1 code=0
  if command -v curl >/dev/null; then
    curl -fL ${4:+"$4"} --retry 3 -o "$2" "$from" || code=$?
    [ "$code" != 22 ] || code=missing
  else
    wget -O "$2" "$from" || code=$?
    [ "$code" != 8 ] || code=missing
  fi
  case $code in
    0) ;;
    # A version gets its tag shortly before its files are public.
    missing) fail "The files of version $SWARM_VERSION aren't there. It may not be out completely yet, so try again in some minutes.$or_build" ;;
    *) no_download "$3" ;;
  esac
}

# Gets these parts of the server, however that is. If nobody chose phones, the others do without theirs.
get_server() {
  extra=
  if [ -n "$phones_optional" ]; then
    for each; do
      shift
      if [ "$each" = phones ]; then extra=phones; else set -- "$@" "$each"; fi
    done
  fi
  choose_source "$@"
  if [ -n "$extra" ] && [ -z "$why" ] && [ "$(echo "$downloads" | grep -c '^phones ')" != 1 ]; then
    echo "Version $SWARM_VERSION has no part for phones for this computer." >&2
    go_without_phones
    extra=
  elif [ -n "$extra" ] && [ -n "$carried" ]; then
    # What was carried here has all of them in one file.
    set -- "$@" phones
    extra=
  fi
  [ "$#$extra" != 0 ] || return 1
  name="the server" Name="The server"
  case "$*" in "" | phones) name="the part for phones" Name="The part for phones" ;; esac
  say_source "$name" "$@" $extra
  if [ -n "$why" ]; then
    # Without its file if it comes by itself, because a mistake in there would stop the others.
    with=
    case " $* " in *" phones "*) with="-f phones.yaml" ;; esac
    # shellcheck disable=SC2086 # Two words on purpose.
    [ $# = 0 ] || compose $with build "$@" || fail "The server can't be built."
    [ -z "$extra" ] || compose -f phones.yaml build phones || go_without_phones
  else
    [ -n "$carried" ] || fetch oc-swarm-downloads.txt /dev/null "$Name" -sS
    [ $# = 0 ] || download_images "$@"
    [ -z "$extra" ] || (download_images phones) || go_without_phones
  fi
}
go_without_phones() {
  # One from an upgrade that failed would be of another version.
  docker image rm "$SWARM_PHONES_IMAGE" >/dev/null 2>&1 || :
  echo "Going on without the part for phones. Everything else works without it." >&2
}
get_whole_server() {
  # One from an upgrade that failed would get the server's name together with these.
  [ -n "$phones" ] || docker image rm "$SWARM_PHONES_IMAGE" >/dev/null 2>&1 || :
  get_server server builder ${phones:+phones}
}

has_image() {
  docker image inspect "$1" >/dev/null 2>&1
}

# Whether the part for phones is here, and from the same version as the server, which refuses any other. One can keep the
# server's name after an upgrade that failed. Whoever chose phones only gets another one if it would fit.
phones_fit() {
  has_image "$SWARM_PHONES_IMAGE" || return 1
  theirs=$(label_of revision "$SWARM_PHONES_IMAGE")
  servers=$(label_of revision "$(image_of server)")
  [ -z "$theirs" ] || [ -z "$servers" ] || [ "$theirs" = "$servers" ] ||
    { [ -z "$phones_optional" ] && [ "$servers" != "$SWARM_COMMIT" ]; }
}

# Those that aren't there yet.
missing_parts() {
  for each in server builder; do
    has_image "$(image_of "$each")" || echo "$each"
  done
  [ -z "$phones" ] || phones_fit || echo phones
}

# Gets a file of the release into $2, and only leaves it there if it is the right one.
download_file() {
  case $1 in
    macworker) file=oc-swarm-worker-macos-$arch.tar.gz ;;
    *) file=oc-swarm-$1-linux-$arch.tar.gz ;;
  esac
  if [ -n "$carried" ]; then
    cp "$carried/$file" "$2" || fail "$(name_of "$1") isn't in $shown/$carried."
  else
    fetch "$file" "$2" "$(name_of "$1")"
  fi
  [ "$(checksums "$2" | cut -d ' ' -f 1)" != "$(sum_of "$1")" ] || return 0
  size=$(wc -c < "$2")
  rm "$2"
  if [ -z "$carried" ] && [ "$size" -lt "$(size_of "$1")" ]; then no_download "$(name_of "$1") ended in the middle, so it"; fi
  changed_download "$(name_of "$1")"
}
