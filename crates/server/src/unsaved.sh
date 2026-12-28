# Counts what only exists in each of these folders of the workspace, where it starts. Prints the
# number of the folder, changed files, commits that no remote has and stashes, once for each Git
# repository in there and once for the files outside of them. Leaves out the files of prompts,
# which people have themselves. Ends each folder with "done".

command -v git >/dev/null || exit 90
count='
  cd "$2" || exit
  changed=$(git -c core.fsmonitor=false status --porcelain) || { echo "$1 unknown"; exit; }
  commits=$(git rev-list --count HEAD --branches --not --remotes 2>/dev/null)
  echo "$1 $(printf "%s" "${changed:+$changed
}" | wc -l) ${commits:-0} $(git stash list | wc -l)"
'
number=0
top=$PWD
for folder; do
  if cd "$top/$folder" 2>/dev/null; then
    find . -type d -exec test -e {}/.git \; -prune -exec sh -c "$count" count $number {} \;
    others=$(find . -type d \( -exec test -e {}/.git \; -o -path './.swarm-files/msg_*' \
      -o -path './.swarm-files-[0-9]*/msg_*' \) -prune -o ! -type d \
      ! -path './.swarm-files/.gitignore' ! -path './.swarm-files-[0-9]*/.gitignore' -print | wc -l)
    # Our .gitignore would hide what an agent puts next to them.
    for all in ./.swarm-files ./.swarm-files-[0-9]*; do
      if [ -e .git ] && [ "$(cat "$all/.gitignore" 2>/dev/null)" = "*" ]; then
        own=$(find "$all" -type d -path "$all/msg_*" -prune -o ! -type d \
          ! -path "$all/.gitignore" -print | wc -l)
        others=$((others + own))
      fi
    done
    echo "$number $others 0 0"
  fi
  echo "$number done"
  number=$((number + 1))
done
