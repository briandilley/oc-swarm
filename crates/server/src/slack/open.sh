# Opens a repository for the agent of a thread in Slack. Runs in its sandbox, and starts in the
# workspace. $1 is the address, $2 the folder, $3 the thread's branch, $4 the main one, and $5 and $6
# are who its commits are from. Prints what the agent should read first.

command -v git >/dev/null || exit 90
if [ ! -d "$2/.git" ]; then
  [ ! -e "$2" ] || exit 91
  # So that an interrupted try leaves nothing that looks finished.
  part=$(mktemp -d "$PWD/.swarm-open-XXXXXX") || exit
  trap 'rm -rf -- "$part"' EXIT
  # No file may be larger than 2 GB, in blocks of 512 bytes.
  ulimit -f 4194304 2>/dev/null
  # Nothing here may run programs or ask for passwords. There is nothing to answer with, because the
  # server has the only login.
  safely() {
    git -c credential.helper= -c http.proxy= -c core.hooksPath=/dev/null -c core.fsmonitor=false \
      -c submodule.recurse=false -c filter.lfs.smudge= -c filter.lfs.process= \
      -c filter.lfs.required=false -c advice.detachedHead=false \
      -c http.lowSpeedLimit=1000 -c http.lowSpeedTime=60 "$@"
  }
  heads=$(safely ls-remote --heads "$1" "refs/heads/$3") || exit
  # The thread may have worked on it before, in a sandbox that is gone.
  if [ -n "$heads" ]; then from=$3; else from=; fi
  safely clone --quiet --template= --no-recurse-submodules --depth 50 ${from:+"--branch=$from"} \
    -- "$1" "$part/new" || exit
  (
    cd "$part/new" || exit
    git config remote.origin.fetch '+refs/heads/*:refs/remotes/origin/*' &&
      git config "http.${1%/git/*}/.proxy" '' &&
      git config push.default current &&
      git config user.name "$5" &&
      git config user.email "$6" || exit
    if [ -n "$from" ]; then
      safely fetch --quiet --depth 50 origin "$4"
    else
      safely checkout --quiet --no-track -b "$3"
    fi
  ) || exit
  # Two may do this at once. The second one then ends up in the folder of the first.
  own=$(basename "$part")
  mv -- "$part/new" "$part/$own" && mv -- "$part/$own" "$2" || exit
  rm -rf -- "${2:?}/$own"
else
  # It may have another name at GitHub by now.
  git -C "$2" remote set-url origin "$1" || exit
fi

cd -- "$2" || exit
for file in AGENTS.md CLAUDE.md; do
  if [ -f "$file" ]; then
    echo "Its $file says:"
    echo
    head -c 32768 "$file"
    echo
    break
  fi
done
skills=$(ls -d .agents/skills/*/SKILL.md .claude/skills/*/SKILL.md .opencode/skills/*/SKILL.md \
  2>/dev/null | head -n 50)
if [ -n "$skills" ]; then
  echo
  echo "It has skills for some tasks. Read the one that fits yours before you begin:"
  echo "$skills"
fi
