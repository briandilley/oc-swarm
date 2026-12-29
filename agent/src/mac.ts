// OpenCode reads files, folders and what they are with scripts for Linux's programs. Those of macOS have the same
// names, but take other words. A sandbox directly on a Mac has only those.

/** How each of those scripts begins, whatever it does after that. */
const ASKS = "metadata=$(stat "

/** Functions with the names of the programs, which take exactly the words in OpenCode's scripts. */
const PROGRAMS = String.raw`
if [ -x /usr/bin/sw_vers ]; then
  stat() {
    follow=; [ "$1" != -L ] || { follow=-L; shift; }
    found=$(/usr/bin/stat $follow -f '%HT%t%z%t%m' -- "$4" 2>&1) || { printf '%s' "$found" >&2; return 1; }
    # It shows a link that leads nowhere as itself.
    case "$follow$found" in -LSym*) echo 'No such file or directory' >&2; return 1 ;; esac
    printf '%s' "$found" | /usr/bin/tr A-Z a-z
  }
  dd() {
    [ "$4" = count=0 ] || /usr/bin/tail -c "+$((${"$"}{3#skip=} + 1))" "${"$"}{1#if=}" | /usr/bin/head -c "${"$"}{4#count=}"
  }
  find() {
    /usr/bin/find -H "$2" -mindepth 1 -maxdepth 1 -exec /bin/sh -c 'for one; do
      if [ -L "$one" ]; then kind=l; elif [ -d "$one" ]; then kind=d; elif [ -f "$one" ]; then kind=f; else kind=o; fi
      printf "%s\0%s\0" "$kind" "${"$"}{one##*/}"
    done' sh {} +
  }
fi
`

/** The same command, which also works on a Mac if it is one of those scripts. */
export function alsoOnMac(line: string[]) {
  const [shell, option, script, ...rest] = line
  if (shell !== "sh" || option !== "-c" || !script?.trimStart().startsWith(ASKS)) return line
  return [shell, option, PROGRAMS + script, ...rest]
}
