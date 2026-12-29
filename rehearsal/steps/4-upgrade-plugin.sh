# The plugin gets the new version too. Needs 3-plugin and 4-update. For ./check-install.
. rehearsal/opencode.sh
# OpenCode was open all the time, and goes on with the plugin that it had.
runs laptop /swarm-details
sees laptop "$B on the server, $A in this plugin.*opencode plugin update 'oc-swarm@latest'"
press laptop Escape
sees laptop "The command said: kept"
enters laptop '$ echo still-$((40 + 2))'
sees laptop "The agent wants to run this.*Allow once"
sleep 2
press laptop Enter
sees laptop "The command said: still-42"
close_opencode laptop

# The next morning. The new version comes by itself, and is there when OpenCode opens the next time.
turn_off laptop
machine laptop
open_opencode laptop
wait_for "OpenCode has the new plugin" 'has_plugin laptop "$B"'
close_opencode laptop
open_opencode laptop
runs laptop /swarm
sees laptop "Remote agents.*Reading a note"
enters laptop "Reading a note"
sees laptop "The command said: still-42"
enters laptop '$ cat /workspace/note'
sees laptop "The agent wants to run this.*Allow once"
sleep 2
press laptop Enter
sees laptop "The command said: kept.*The command said: kept"
runs laptop /swarm-details
sees laptop "$B on the server, $B in this plugin"
press laptop Escape
works laptop 'grep oc-swarm ~/.config/opencode/opencode.json'
says '"oc-swarm@latest"'
