#!/bin/sh
# Sets up an image for sandboxes, with the tools of an average session. New machines start with this script, next to the
# image debian:13. It works with Debian and Ubuntu, on Intel and ARM, and needs root and the internet.
#
# Change whatever you like: add packages to the lists below, or take some out. It also works in a Dockerfile of your own:
#   COPY standard.sh /tmp/
#   RUN sh /tmp/standard.sh && rm /tmp/standard.sh
set -eu

if [ -r /etc/os-release ]; then . /etc/os-release; fi
case ${ID-} in
  debian | ubuntu) ;;
  *) echo "This script is for Debian and Ubuntu, but this image has ${PRETTY_NAME:-another system}. Use one of those, or change the script so that it fits this image." >&2
    exit 1 ;;
esac
[ "$(id -u)" = 0 ] || { echo "This script needs root." >&2; exit 1; }

# What doesn't come from Debian or Ubuntu, because they have it too old or not at all. Each file has to have exactly this
# SHA-256. To take a newer version, change its number and both sums. The makers publish them here, with the version in place
# of the dots:
#   Node  https://nodejs.org/dist/v.../SHASUMS256.txt
#   pnpm  https://github.com/pnpm/pnpm/releases/tag/v...
#   uv    https://github.com/astral-sh/uv/releases/tag/...
#   mise  https://github.com/jdx/mise/releases/tag/v...
#   gh    https://github.com/cli/cli/releases/tag/v...
node=26.15.1 pnpm=12.31.0 uv=0.14.0 mise=2026.12.21 gh=2.108.0
arch=$(dpkg --print-architecture)
case $arch in
  amd64)
    x64=x64 x86_64=x86_64
    node_sum=382e7f8a496c242fcfa2063d23d7904cb5b0629a6cb059e26548f047511e41ae
    pnpm_sum=d944b01e5fd762fef32b70e8ffcfbf52ff59d3c4d68f3c0b0122a4d24ca07c6a
    uv_sum=5ef099434875a9c9178db4c6d058b829f9b0619aaf9258ee38dec848acc216b9
    mise_sum=e8c01e000951df171ffa0b5fcdcaf730ac2975d72d1340931b9dddbf2c44319e
    gh_sum=09e70fd99387e52be0194131aafbac111d3404970ccc0a936f77654bba5f691e ;;
  arm64)
    x64=arm64 x86_64=aarch64
    node_sum=47740c479c839dec174bfffccda8207540211c4d33031759fa168472f2fa6420
    pnpm_sum=5bc2b54b4840527a9490445953c73c15613042f90a17a046aa80d01ea7677327
    uv_sum=8c02faed8eca1fba99194a9ee56c4795ff78d894bb28559cc2898257d7a88fef
    mise_sum=b235f46599d79305e058d844a2fc4e5c08a4c2123521c88f3b81f015fad3e343
    gh_sum=46bb1b078dc84ce817b6a14dc1eeb3e1d7c7e6c16f61a84b73ed8a2f4466df02 ;;
  *) echo "This script is for Intel and ARM with 64 bits, but this computer has $arch." >&2; exit 1 ;;
esac

# Nothing of this may stay in the image.
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export HOME="$work" DEBIAN_FRONTEND=noninteractive

say() { printf '\n== %s\n' "$*"; }

say "Packages"
apt-get update
# Without what the packages only recommend, which would be as much again.
install() { apt-get install -y --no-install-recommends "$@"; }
# To get code and files
install ca-certificates curl wget git git-lfs openssh-client gnupg rsync
# To find and read things
install ripgrep fd-find jq less file tree procps htop lsof bind9-dnsutils
# Times in other places. Ubuntu's image doesn't have them.
install tzdata
# To edit, pack and compare
install nano vim tmux patch zip unzip xz-utils
# To build programs. Node needs libatomic1.
install make gcc g++ libc6-dev cmake pkg-config libatomic1
install python3 python3-dev python3-pip python3-venv
# To talk to databases
install sqlite3 postgresql-client default-mysql-client redis-tools
# Pictures, audio and video. This is the largest part, with about 430 MB.
install imagemagick ffmpeg

# From here on, also what programs keep for themselves. Apt runs as another user, which can't open this folder.
export TMPDIR="$work"

# Downloads $1, which must have the SHA-256 $2, and unpacks what else is named into /usr/local.
get() {
  curl -fsSL --retry 3 --connect-timeout 30 -o "$work/file" "$1"
  echo "$2  $work/file" | sha256sum --check --status || {
    echo "Stop: $1 isn't the file that this script expects, so it wasn't used." >&2
    exit 1
  }
  shift 2
  mkdir "$work/new"
  tar -xf "$work/file" -C "$work/new" --no-same-owner "$@"
  rm "$work/file"
}

say "Node $node, with npm"
get "https://nodejs.org/dist/v$node/node-v$node-linux-$x64.tar.xz" "$node_sum" --strip-components=1
# npm downloads the files in include/ itself if it builds something.
rm -r "$work/new/include"
mkdir -p /usr/local/bin /usr/local/lib /usr/local/share/doc/node
mv "$work/new/LICENSE" /usr/local/share/doc/node/
cp -a "$work/new/bin" "$work/new/lib" "$work/new/share" /usr/local/
rm -r "$work/new"

say "pnpm $pnpm"
get "https://github.com/pnpm/pnpm/releases/download/v$pnpm/pnpm-linux-$x64.tar.gz" "$pnpm_sum"
rm -rf /usr/local/lib/pnpm
mv "$work/new" /usr/local/lib/pnpm
chmod 755 /usr/local/lib/pnpm
ln -sf ../lib/pnpm/pnpm /usr/local/bin/pnpm

say "uv $uv"
get "https://github.com/astral-sh/uv/releases/download/$uv/uv-$x86_64-unknown-linux-gnu.tar.gz" "$uv_sum" --strip-components=1
mv "$work/new/uv" "$work/new/uvx" /usr/local/bin/
rm -r "$work/new"

say "mise $mise"
get "https://github.com/jdx/mise/releases/download/v$mise/mise-v$mise-linux-$x64.tar.xz" "$mise_sum" --strip-components=1
mv "$work/new/bin/mise" /usr/local/bin/
rm -r "$work/new"

say "GitHub's gh $gh"
get "https://github.com/cli/cli/releases/download/v$gh/gh_${gh}_linux_$arch.tar.gz" "$gh_sum" --strip-components=1
mv "$work/new/bin/gh" /usr/local/bin/
rm -r "$work/new"

say "Settings"
# Debian calls it fdfind, because of another program.
ln -sf /usr/bin/fdfind /usr/local/bin/fd
# Debian and Ubuntu refuse pip outside of a virtual environment, to protect a computer that is used for years.
# A sandbox can be reset, and pip puts everything into /usr/local, apart from the system's own packages.
pip3 config --global set global.break-system-packages true
# Shells that start like after a login forget which folders programs are in. These are the ones where uv, mise, cargo and
# pnpm install programs. The first is the swarm's own, with a gh that knows your login.
cat > /etc/profile.d/swarm.sh <<'END'
for folder in "$HOME/.local/share/pnpm/bin" "$HOME/.cargo/bin" "$HOME/.local/share/mise/shims" "$HOME/.local/bin" /.swarm/bin; do
  case ":$PATH:" in *":$folder:"*) ;; *) PATH=$folder:$PATH ;; esac
done
unset folder
export PATH
END
# Everything in a sandbox without root runs as the user with this number. This way, npm install -g and pip work there too.
chown -hR 1000:1000 /usr/local

say "Cleaning up"
apt-get clean
# Whoever installs more runs apt-get update first, because old lists name packages that are gone.
rm -rf /var/lib/apt/lists/* /var/log/apt/* /var/log/dpkg.log /var/log/alternatives.log /var/log/fontconfig.log

say "Checking"
missing=
for one in git git-lfs gh rg fd jq make gcc g++ cmake pkg-config node npm pnpm python3 pip uv mise ffmpeg convert \
  sqlite3 psql mysql redis-cli rsync zip unzip xz less nano vim tmux patch wget curl dig tree htop lsof ssh; do
  command -v "$one" >/dev/null || missing="$missing $one"
done
[ -z "$missing" ] || { echo "These programs are missing at the end:$missing" >&2; exit 1; }
# A missing library only shows when a program starts.
for one in "node --version" "npm --version" "pnpm --version" "uv --version" "mise --version" "gh --version" \
  "ffmpeg -version" "convert -version"; do
  $one >/dev/null || { echo "This doesn't work here: $one" >&2; exit 1; }
done
echo "Everything is there."
