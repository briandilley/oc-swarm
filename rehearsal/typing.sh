#!/bin/sh
# Runs a file in a terminal, in a machine of ./check-install, and types a text there:
#   typing <file> <text>
# Each line of the text waits until the program asks for something, which is a line that doesn't end. Programs that want a
# password throw away what came before that.
screen=$(mktemp) ended=$(mktemp -u)
{
  last=0
  printf %b "$2" | while IFS= read -r line; do
    tries=0
    while :; do
      size=$(wc -c < "$screen")
      sleep 0.5
      [ ! -e "$ended" ] && [ "$tries" -lt 1200 ] || exit 0
      tries=$((tries + 1))
      [ "$size" -gt "$last" ] && [ "$size" = "$(wc -c < "$screen")" ] && [ -n "$(tail -c 1 "$screen")" ] && break
    done
    last=$size
    printf '%s\n' "$line"
  done
  # Whoever sits there stays until it is done.
  while [ ! -e "$ended" ]; do sleep 0.2; done
} | {
  script -qefc "bash $1" "$screen"
  code=$?
  : > "$ended"
  exit "$code"
}
code=$?
rm -f "$screen" "$ended"
exit "$code"
