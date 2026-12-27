# Counts what only exists in each of these folders. Prints the number of the folder, changed
# files, commits that no remote has and stashes, once for each Git repository in there and once
# for the files outside of them. Leaves out the files of prompts, which people have themselves.
# Ends each folder with "done".

command -v git >/dev/null || exit 90
count='
  cd "$2" || exit
  changed=$(git -c core.fsmonitor=false status --porcelain) || { echo "$1 unknown"; exit; }
  commits=$(git rev-list --count HEAD --branches --not --remotes 2>/dev/null)
  echo "$1 $(printf "%s" "${changed:+$changed
}" | wc -l) ${commits:-0} $(git stash list | wc -l)"
'
number=0
for folder; do
  if cd "$folder" 2>/dev/null; then
    find . -type d -exec test -e {}/.git \; -prune -exec sh -c "$count" count $number {} \;
    others=$(find . -type d \( -path './.swarm-files*' -o -exec test -e {}/.git \; \) -prune \
      -o ! -type d -print | wc -l)
    echo "$number $others 0 0"
  fi
  echo "$number done"
  number=$((number + 1))
done
