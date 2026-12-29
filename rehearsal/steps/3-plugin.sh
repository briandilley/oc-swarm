# Alex works in OpenCode on a laptop, with the plugin from npm. Needs 1-install and 2-host. For ./check-install.
. rehearsal/opencode.sh
machine laptop
works laptop '! command -v git && ! command -v node && ! command -v npm'
# OpenCode has its own list of authorities, and the stand-ins have none that it knows.
works laptop "echo 'export NODE_EXTRA_CA_CERTS=/etc/ssl/certs/ca-certificates.crt' >> ~/.profile; mkdir -p ~/shop ~/.local/bin ~/.config/opencode
  curl -fsSL https://registry.npmjs.org$OPENCODE | tar -xzO package/bin/opencode > ~/.local/bin/opencode && chmod +x ~/.local/bin/opencode"
works laptop 'opencode --version'
# It wants some model before it does anything. Nobody uses this one.
works laptop 'cat > ~/.config/opencode/opencode.json <<END
{ "update": "disable", "model": "nobody/test", "providers": { "nobody": { "name": "Nobody", "package": "@opencode/ai/providers/openai-compatible",
  "settings": { "baseURL": "http://127.0.0.1:9/v1", "apiKey": "none" }, "models": { "test": { "name": "Test" } } } } }
END'

forget_asked
works laptop 'opencode plugin add oc-swarm@latest'
says "installed and added to"
asked "registry.npmjs.org/oc-swarm/-/oc-swarm-$A.tgz" || wrong "the plugin isn't from npm"

# A model in the own network, as the guide says.
ask server POST /model-servers '{"name":"Tower","address":"http://10.0.2.100","key":"","mostRequests":4,"hostId":null}'
tower=$(field .id)
ask server POST "/model-servers/$tower/models" '{"name":"Coder","model":"real-coder","protocol":"chat-completions","context":65536,"longestAnswer":8192,
  "mostRequests":null,"tools":true,"pictures":false,"everyone":true}'

open_opencode laptop
wait_for "OpenCode has the plugin" 'has_plugin laptop "$A"'
runs laptop /swarm
sees laptop "Enter the address of the server."
enters laptop "$server"
sees laptop "Is this your server\?"
shown=$(line)
ask server GET /status
fingerprint=$(field .fingerprint | sed 's/..../& /g; s/ $//')
echo "$shown" | grep -qF -- "$fingerprint" || wrong "OpenCode shows another fingerprint than the server has"
enters laptop yes
sees laptop "Your code is [A-Z]{4}-[A-Z]{4}"
code=$(line | sed -E 's/.*Your code is ([A-Z]{4}-[A-Z]{4}).*/\1/')
ask server POST /device-requests/answer "{\"code\":\"$code\",\"approve\":true}"
sees laptop "Remote agents.*Linux containers"

enters laptop "Linux containers"
sees laptop "Which AI connection should it use\?.*Shared local models"
press laptop Enter
sees laptop "Model for Shared local models.*Coder"
press laptop Enter
sees laptop "New session on Linux containers.*empty folder"
press laptop Enter
sees laptop "Linux containers · Coder"
enters laptop '$ cat /workspace/note'
sees laptop "The agent wants to run this.*cat /workspace/note.*Allow once"
# Nobody can have read it before.
sleep 2
press laptop Enter
sees laptop "The command said: kept"
runs laptop /swarm-details
sees laptop "$A on the server, $A in this plugin"
press laptop Escape
