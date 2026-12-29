#!/bin/sh
# Installs oc-swarm on Linux or macOS, the program that sets up OpenCode Swarm and keeps it up to date:
#   curl -fsSL https://ocswarm.com/install.sh | sh
# The newest stable version, or the newest beta as long as there is no stable one. Betas, or one version:
#   curl -fsSL https://ocswarm.com/install.sh | sh -s -- beta
#   curl -fsSL https://ocswarm.com/install.sh | sh -s -- 0.1.0-beta.6
# Into ~/.local/bin, without root's rights, or into another folder:
#   curl -fsSL https://ocswarm.com/install.sh | sh -s -- --here
#   curl -fsSL https://ocswarm.com/install.sh | sh -s -- --to ~/bin
# It changes nothing but that one file. docs/releasing.md says what it trusts.
#
# The shell reads everything up to the last line before it runs any of it. So half of a download does nothing.
{
set -eu

fail() {
  echo "$1" >&2
  exit 1
}

usage() {
  cat <<'END'
Installs oc-swarm, or another version of it:
  curl -fsSL https://ocswarm.com/install.sh | sh -s -- [stable | beta | <version>] [--here | --to <folder>]

  stable, beta   The newest one of these. Without it, the newest stable version, or a beta if there is none yet
  <version>      Exactly that one, such as 0.1.0-beta.6
  --here         Only for you, in ~/.local/bin. That needs no password
  --to <folder>  In another folder
END
}

read_arguments() {
  wanted='' folder=''
  while [ $# != 0 ]; do
    case $1 in
      --here)
        [ -n "${HOME-}" ] || fail "--here needs your home folder, and HOME isn't set. Nothing was changed. Use --to <folder> instead."
        folder=$HOME/.local/bin ;;
      --to=?*) folder=${1#*=} ;;
      --to)
        [ -n "${2-}" ] || fail "Say which folder after --to. Nothing was changed."
        folder=$2
        shift ;;
      -h | --help) usage && exit ;;
      stable | beta) wanted=$1 ;;
      *)
        is_version "${1#v}" || fail "\"$1\" is no version and no option that this knows. Nothing was changed.
Use stable, beta, or a version such as 0.1.0-beta.6. For all options, add --help."
        wanted=${1#v} ;;
    esac
    shift
  done
  case $folder in "" | /*) ;; *) folder=$PWD/$folder ;; esac
  [ "$folder" = / ] || folder=${folder%/}
}

number='(0|[1-9][0-9]{0,5})'
stable="$number\\.$number\\.$number"
beta="$stable-beta\\.[1-9][0-9]{0,5}"
is_version() {
  [ "$(printf '%s\n' "$1" | grep -Ex "$stable|$beta")" = "$1" ]
}

# Which file fits.
look_at_computer() {
  case $(uname -s) in
    Linux) system=linux part=program called=Linux ;;
    Darwin) system=macos part=macprogram called=macOS ;;
    MINGW* | MSYS* | CYGWIN* | Windows*) fail "Windows isn't supported yet. Nothing was changed. You need a computer with Linux or macOS." ;;
    *) fail "There is no oc-swarm for $(uname -s), only for Linux and macOS. Nothing was changed." ;;
  esac
  kind=$(uname -m)
  # A terminal for Intel programs on a Mac with Apple silicon says x86_64.
  if [ "$system" = macos ] && [ "$(sysctl -n sysctl.proc_translated 2>/dev/null)" = 1 ]; then kind=arm64; fi
  case $kind in
    x86_64 | amd64) arch=amd64 processor="Intel or AMD" ;;
    aarch64 | arm64) arch=arm64 processor=ARM ;;
    *) fail "There is no oc-swarm for this processor ($kind). It has to be a 64-bit one from Intel, AMD or ARM. Nothing was changed." ;;
  esac
  [ "$system$arch" != macosarm64 ] || processor="Apple silicon"

  if command -v curl >/dev/null; then with=curl
  elif command -v wget >/dev/null; then with=wget
  else fail "This needs curl or wget to download oc-swarm, and neither is here. Nothing was changed. Install one, and run this again."
  fi
  if command -v sha256sum >/dev/null; then sums=sha256sum
  elif command -v shasum >/dev/null; then sums="shasum -a 256"
  else fail "This needs sha256sum or shasum to check the download, and neither is here. Nothing was changed. Install one, and run this again."
  fi
  for tool in tar gzip mktemp; do
    command -v "$tool" >/dev/null || fail "This needs $tool, which isn't here. Nothing was changed. Install it, and run this again."
  done
}

# Whether Homebrew looks after this file.
is_from_homebrew() {
  [ -L "$1" ] || return 1
  case $(readlink "$1") in *Cellar/oc-swarm/* | *opt/oc-swarm/*) ;; *) return 1 ;; esac
}

# Where it goes, and what is there already.
choose_folder() {
  there=$(command -v oc-swarm) || there=
  case $there in /*) ;; *) there= ;; esac
  for one in "$there" /opt/homebrew/bin/oc-swarm /usr/local/bin/oc-swarm /home/linuxbrew/.linuxbrew/bin/oc-swarm; do
    if [ -n "$one" ] && is_from_homebrew "$one"; then
      # Whoever asks for exactly one version must not go on with another.
      now=$("$one" --version 2>/dev/null </dev/null) || now=
      now=${now#oc-swarm }
      case $wanted in
        "" | stable | beta | "$now") ;;
        *) fail "oc-swarm is here already, from Homebrew${now:+, as version $now}: $one
Homebrew only has the newest version, so this can't give you $wanted. Nothing was changed.
If you want to make this computer a host, go on with the command from the host's page. It gets the right version by itself.
To use exactly $wanted instead, first remove that one with: brew uninstall oc-swarm" ;;
      esac
      echo "oc-swarm is here already, from Homebrew: $one
Nothing was changed. Homebrew updates it:
  brew update && brew upgrade oc-swarm
To use this instead, first remove that one with: brew uninstall oc-swarm"
      exit
    fi
  done
  # Whoever has one gets the new one in its place, and not a second one.
  [ -n "$folder" ] || [ -z "$there" ] || folder=${there%/*}
  folder=${folder:-/usr/local/bin}
  file=$folder/oc-swarm
  [ ! -d "$file" ] || fail "$file is a folder, so the program can't go there. Nothing was changed.
Choose another place with --to <folder>."
  now=
  if [ -x "$file" ]; then now=$("$file" --version 2>/dev/null </dev/null) || now=; fi
  now=${now#oc-swarm }
  is_version "$now" || now=
  if [ -n "$now" ] && [ -z "$wanted" ]; then
    echo "oc-swarm $now is here already: $file
Nothing was changed. This updates it, and the server and the host on this computer if there are any:
  oc-swarm update"
    exit
  fi
}

# Gets an address into a file. Ends with 4 if there is nothing at that address, and with 1 if no right answer came.
get() {
  if [ "$with" = curl ]; then
    # With HTTPS, it may not lead anywhere without it.
    case $1 in https:*) set -- "$@" --proto =https ;; esac
    from=$1 to=$2
    shift 2
    answer=$(curl -sSL "$@" --connect-timeout 20 --speed-limit 1 --speed-time 30 --retry 2 \
      -o "$to" -w '%{http_code}' "$from" 2>"$work/problem") || return 1
    case $answer in
      200) ;;
      404) return 4 ;;
      *) echo "$from answered with $answer." > "$work/problem" && return 1 ;;
    esac
  else
    code=0
    LC_ALL=C wget -T 30 -O "$2" "$1" 2>"$work/problem" </dev/null || code=1
    # Some small ones don't look who answers, and only say so.
    if grep -qi 'certificate validation not implemented' "$work/problem"; then
      fail "The wget here can't check whether GitHub really answers. Nothing was changed. Install curl, and run this again."
    fi
    [ "$code" = 0 ] || ! grep -Eq '(ERROR|HTTP/[0-9.]+) 404' "$work/problem" || return 4
    return "$code"
  fi
}

no_answer() {
  tail -n 3 "$work/problem" >&2
  fail "$1 Nothing was changed. Check this computer's internet connection, and run this again."
}

# Whether a version is out. A tag comes shortly before its files are public, and this file is among them.
is_out() {
  code=0
  get "$repository/releases/download/v$1/oc-swarm-downloads.txt" "$work/lines" || code=$?
  case $code in 1) no_answer "GitHub doesn't say what belongs to version $1." ;; esac
  return "$code"
}

first_out() {
  for version; do
    if is_out "$version"; then return 0; fi
  done
  return 1
}

# Sets $version, and gets its lines. Neither address needs a login, and neither has a limit as api.github.com has. Only
# whoever may write to the repository can make a tag. Names that others choose, such as those of pull requests, are
# somewhere else in the first, and can't look like a whole line of the second.
choose_version() {
  case $wanted in
    "" | stable)
      get "$repository.git/info/refs?service=git-upload-pack" "$work/tags" ||
        no_answer "GitHub doesn't say which versions there are."
      # The highest number is the newest.
      # shellcheck disable=SC2046 # One word for each version.
      ! first_out $(tr -d '\000' < "$work/tags" | sed -nE "s#^[0-9a-f]+ refs/tags/v($stable)\$#\\1#p" |
        sort -t. -k1,1nr -k2,2nr -k3,3nr | head -n 5) || return 0
      [ -z "$wanted" ] || fail "No stable version is out yet. Nothing was changed. For the newest beta, use beta instead of stable."
      ;;
    beta) ;;
    *)
      version=$wanted
      is_out "$version" ||
        fail "There is no version $version, or it isn't out yet. Nothing was changed. All versions are at
$repository/releases"
      return 0 ;;
  esac
  get "$repository/releases.atom" "$work/feed" || no_answer "GitHub doesn't say which versions there are."
  # In GitHub's order, because the number of a newer beta can be lower, if someone corrected it.
  # shellcheck disable=SC2046 # One word for each version.
  first_out $(sed -nE "s#^ *<link rel=\"alternate\" type=\"text/html\" href=\"[^\"]*/releases/tag/v($beta)\"/>\$#\\1#p" "$work/feed") ||
    fail "No beta is out right now. Nothing was changed. All versions are at
$repository/releases"
  [ -n "$wanted" ] || echo "No stable version is out yet, so this takes the newest beta."
}

# Gets the program into $work, and only leaves it there if it is the one that was built for this version.
download() {
  if ! grep -Eq '^download (mac)?program ' "$work/lines"; then
    case $wanted in
      "" | stable | beta) fail "The program oc-swarm isn't out yet. Nothing was changed. The newest version, $version, came before it.
Try again once there is a newer one. Until then, this says how to install OpenCode Swarm without it: $repository#readme" ;;
      *) fail "Version $version came before the program oc-swarm, so it has none. Nothing was changed. Choose a newer one." ;;
    esac
  fi
  line=$(LC_ALL=C grep -Ex "download $part $arch sha256:[0-9a-f]{64} [1-9][0-9]{0,11}" "$work/lines") ||
    fail "Version $version has no oc-swarm for $called on $processor. Nothing was changed."
  [ "$(printf '%s\n' "$line" | wc -l)" -eq 1 ] ||
    fail "Stop: version $version names two different files for this computer. Nothing was changed. Please tell the maintainers:
$repository/issues"
  sum=${line#*sha256:} size=${line##* }
  sum=${sum% *}
  echo "Downloading oc-swarm $version for $called on $processor, $(((size + 999999) / 1000000)) MB."
  get "$repository/releases/download/v$version/oc-swarm-$system-$arch.tar.gz" "$work/all.tar.gz" ||
    no_answer "oc-swarm can't be downloaded."
  came=$(wc -c < "$work/all.tar.gz")
  [ "$came" -ge "$size" ] || fail "The download ended in the middle. Nothing was changed. Run this again."
  [ "$($sums < "$work/all.tar.gz" | cut -d ' ' -f 1)" = "$sum" ] ||
    fail "Stop: the download isn't what was built for version $version, so it wasn't used. Nothing was changed. It was damaged on
its way, or someone changed it. Try again. If this comes back, please tell the maintainers: $repository/issues"
  mkdir "$work/new"
  tar -xzf "$work/all.tar.gz" -C "$work/new" oc-swarm 2>"$work/problem" && [ -f "$work/new/oc-swarm" ] || {
    cat "$work/problem" >&2
    fail "The download can't be unpacked. Nothing was changed. Is there enough room in ${work%/*}?"
  }
  chmod 755 "$work/new/oc-swarm"
  # Such as on a macOS that is too old.
  says=$("$work/new/oc-swarm" --version 2>"$work/problem" </dev/null) || says=
  [ "$says" = "oc-swarm $version" ] || {
    cat "$work/problem" >&2
    fail "oc-swarm $version doesn't start on this computer. Nothing was changed. If it says \"Permission denied\", no program may run in
${work%/*}. Then set TMPDIR to another folder, such as with: export TMPDIR=\"\$HOME\""
  }
}

# Another name first, because only a file with its final name counts, and that then comes all at once.
# shellcheck disable=SC2016 # The other shell reads these.
PUT='
umask 022
mkdir -p "$2" || exit 1
new=$2/.oc-swarm-new.$$
trap "rm -f \"\$new\"" EXIT
trap "exit 1" HUP INT TERM
cp "$1" "$new" && chmod 755 "$new" && mv -f "$new" "$2/oc-swarm"
'

# Whether this person may write there. A folder that is missing gets made in the next one above it.
may_write() {
  above=$1
  while [ ! -e "$above" ]; do
    above=${above%/*}
    above=${above:-/}
  done
  [ -d "$above" ] && [ -w "$above" ] && [ -x "$above" ]
}

install_it() {
  without="To install it only for you, without a password:
  curl -fsSL https://ocswarm.com/install.sh | sh -s -- ${wanted:+$wanted }--here"
  if may_write "$folder"; then
    sh -c "$PUT" sh "$work/new/oc-swarm" "$folder" || fail "oc-swarm can't be written to $folder, as it says above. Nothing was changed."
    return
  fi
  if [ "$(id -u)" = 0 ] || ! command -v sudo >/dev/null; then
    fail "You may not write to $folder. Nothing was changed.
$without"
  fi
  echo
  echo "Writing to $folder needs root's rights, so sudo may ask for your password now."
  echo "$without"
  echo
  sudo sh -c "$PUT" sh "$work/new/oc-swarm" "$folder" || fail "oc-swarm wasn't installed. Nothing was changed.
$without"
}

# The file where this person's shell looks for it at the start.
say_path() {
  shown=$folder
  case $folder in "${HOME:-/none}"/*) shown="\$HOME${folder#"$HOME"}" ;; esac
  case ${SHELL##*/} in
    fish)
      echo "  fish_add_path \"$shown\""
      return ;;
    zsh) profile=.zprofile ;;
    bash) if [ "$system" = macos ]; then profile=.bash_profile; else profile=.bashrc; fi ;;
    *) profile=.profile ;;
  esac
  echo "  echo 'export PATH=\"$shown:\$PATH\"' >> ~/$profile"
}

say_what_next() {
  echo
  if [ -n "$now" ] && [ "$now" != "$version" ]; then
    echo "Installed oc-swarm $version in place of $now: $file"
  else
    echo "Installed oc-swarm $version: $file"
  fi
  run=oc-swarm
  hash -r 2>/dev/null || :
  first=$(command -v oc-swarm) || first=
  if [ -z "$first" ]; then
    run=$file
    echo
    echo "Your shell doesn't look for programs in $folder yet. Type this once, and then open a new terminal:"
    say_path
  elif ! [ "$first" -ef "$file" ]; then
    run=$file
    echo
    echo "Careful: typing oc-swarm still starts another one, $first. Remove that, or put $folder first in your PATH."
  fi
  echo
  echo "What to type next:"
  if [ -n "$now" ]; then
    echo "  $run update    updates the server and the host on this computer"
  else
    echo "  $run server    starts a server on this computer"
    echo "  $run host      makes it a host. The host's page in the swarm shows the whole command"
  fi
  echo "  $run --help    shows everything else"
}

main() {
  # Another place with the same addresses as GitHub, for tests.
  repository=${SWARM_REPOSITORY:-https://github.com/briandilley/oc-swarm}
  read_arguments "$@"
  look_at_computer
  choose_folder
  work=$(mktemp -d) || fail "No temporary folder can be made. Nothing was changed. Is the disk full?"
  trap 'rm -rf "$work"' EXIT
  trap 'exit 1' HUP INT TERM
  choose_version
  if [ "$now" = "$version" ]; then
    echo "oc-swarm $version is here already: $file
Nothing was changed."
    exit
  fi
  download
  install_it
  say_what_next
}

main "$@"
exit
}
