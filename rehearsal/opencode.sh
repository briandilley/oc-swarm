# Uses OpenCode in a machine of ./check-install, as somebody who sits in front of it. The steps about the plugin read this.

# open_opencode <machine>: runs it in the folder ~/shop, and waits until one can type.
open_opencode() {
  works "$1" 'tmux -u new-session -d -s opencode -x 110 -y 34 -c ~/shop opencode'
  sees "$1" "What's new in|Build · Test Nobody"
  if line | grep -q "What's new in"; then
    press "$1" Enter
    sees "$1" "Build · Test Nobody"
  fi
}
close_opencode() {
  works "$1" "tmux kill-session -t opencode"
}

# sees <machine> <pattern>: waits until its screen shows that, however the lines are broken.
sees() {
  tries=0
  until on "$1" "tmux capture-pane -p -t opencode" && line | grep -qiE -- "$2"; do
    tries=$((tries + 1))
    [ "$tries" -lt 180 ] || wrong "the screen of $1 never showed: $2"
    sleep 0.5
  done
  echo "  $1 shows: $2"
}
line() {
  sed 's/█/ /g; s/▀/ /g; s/▄/ /g; s/│/ /g; s/┃/ /g' "$said" | tr -s '\r\n ' ' '
}

# press <machine> <key>, and types <machine> <text>, which can't have a single quote.
press() {
  on "$1" "tmux send-keys -t opencode $2" || wrong "nobody can type on $1"
  sleep 0.5
}
types() {
  on "$1" "tmux send-keys -t opencode -l -- '$2'" || wrong "nobody can type on $1"
  sleep 0.5
}
enters() {
  types "$1" "$2"
  press "$1" Enter
}
# runs <machine> <command of the plugin>: once OpenCode lists it, which can take a moment.
runs() {
  types "$1" "$2"
  sees "$1" "$2 +[A-Z]"
  press "$1" Enter
}

# has_plugin <machine> <version>
has_plugin() {
  on "$1" 'cd ~/shop && opencode plugin list' && grep -qE "^oc-swarm +$(echo "$2" | sed 's/\./\\./g') +oc-swarm@latest" "$said"
}
