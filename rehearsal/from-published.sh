# Alex has a version that is really out, with everything on one computer: the server, a host, a sandbox from before, and a
# phone. Then this source comes out as the next version. Nothing of theirs may get lost. For ./check-install --from.
machine home
server=https://$(address_of home):8080
works home "curl -fsSL https://ocswarm.com/install.sh | sh -s -- $A"
works home "oc-swarm settings SWARM_ADDRESS=$(address_of home) && oc-swarm settings SWARM_PHONES=on"
works home 'oc-swarm server'
says "/phones/add"
create_alex home
ask home GET /people
alex=$(field '[0].id')
add_host home Home
home=$host
typing home "$join_code\n" "$command" || wrong "the host can't be added"
wait_for "the host is online" 'is_online home "$home"'

# A machine with the image that hosts had then, or any other if that version had none.
# Without a larger share, only one sandbox of a person runs there at a time.
image=node:24-alpine
! grep -q '^download tools ' "$state/releases/$A/oc-swarm-downloads.txt" || image=swarm-tools
ask home POST "/hosts/$home/machines" '{"name":"Linux containers","system":"linux"}'
ask home GET "/hosts/$home"
containers=$(field '.machines[0].id')
ask home PUT "/hosts/$home/machines/$containers/access/person-$alex"
wait_for "the host offers Docker" 'try_to_ask home PATCH "/hosts/$home/machines/$containers" "{\"network\":{\"network\":\"normal\"},
  \"sandboxes\":{\"backend\":\"docker\",\"image\":\"$image\",\"cpuMillis\":500,\"memoryMb\":256},
  \"shares\":{\"personSandboxes\":3,\"personRunning\":3}}"'
runs() {
  wait_for "the sandbox runs" "try_to_ask home GET /sandboxes/$1 && [ \"\$(field .state)\" = running ]"
}
ask home POST "/machines/$containers/sandboxes" '{"name":"Before"}'
before=$(field .id)
runs "$before"
in_before="docker exec \$(docker ps -q --filter label=swarm.sandbox=$before)"
as_root home "$in_before sh -c 'echo kept > /workspace/note'" || wrong "nothing can be written in the sandbox"

# As OpenCode Mobile does it: it trusts the certificate, and gets its access with a code.
phone=$(address_of home):28088
works home "curl -fsS http://$phone/opencode-swarm.crt | base64 > ~/body &&
  { echo '-----BEGIN CERTIFICATE-----'; cat ~/body; echo '-----END CERTIFICATE-----'; } > ~/phone.pem"
app="curl -sS -m 90 --cacert ~/phone.pem -A 'OpenCode/1 CFNetwork/3860 Darwin/25.6.0' -H 'accept: application/json'"
ask home POST /phones/code '{"onThisPhone":true}'
code=$(field .code)
works home "$app -f https://$phone/auth/connect/$code"
token=$(field .token)
phone_works() {
  wait_for "the phone sees its sessions" 'on home "$app -f -u opencode:$token https://$phone/api/session"'
}
phone_works

# look <file>: what may never change.
look() {
  wait_for "the host is online" 'is_online home "$home"'
  runs "$before"
  {
    as_root home "docker inspect -f '{{.Id}} {{.State.StartedAt}} {{.Image}}' \$(docker ps -q --filter label=swarm.sandbox=$before)
      $in_before cat /workspace/note" || wrong "the sandbox is gone"
    cat "$said"
    ask home GET /people
    field '.map((one) => [one.id, one.username, one.administrator, one.active]).join("\n")'
    ask home GET /status
    field .fingerprint
    ask home GET "/hosts/$home"
    field '.machines.map((one) => [one.id, one.name, one.network, one.backend, one.image, one.cpuMillis, one.memoryMb, one.personSandboxes, one.personRunning]).join("\n")'
    ask home GET /sign-ins
    field '.filter((one) => one.phone).map((one) => [one.id, one.device]).join("\n")'
    as_root home 'cd /home/alex/.local/share/oc-swarm && cat .env && sha256sum secrets/*-key secrets/*-password' || wrong "the settings are gone"
    cat "$said"
  } > "$1"
}
has() {
  works home 'oc-swarm status'
  says "oc-swarm $1 "
  says "Server: runs, version $1 "
  says "Host: its worker runs, version $1 "
}
has "$A"
look "$folder/before"
cat "$folder/before"

publish "$B"
forget_asked
works home 'oc-swarm update'
cat "$said"
says "This program has version $B now. Before, it was $A."
says "The server has version $B now."
says "This host is online."
has "$B"
look "$folder/after"
diff "$folder/before" "$folder/after" > "$said" || wrong "this isn't as before"

# The phone goes on without a new code, and with the part of the new version.
phone_works
as_root home "docker ps --filter label=com.docker.compose.service=phones --format '{{.Label \"org.opencontainers.image.version\"}}'" ||
  wrong "Docker doesn't answer"
[ "$(cat "$said")" = "$B" ] || wrong "the part for phones has another version"

# made_from <sandbox> <image>: containers only say its checksum.
made_from() {
  as_root home "[ \"\$(docker inspect -f '{{.Image}}' \$(docker ps -q --filter label=swarm.sandbox=$1))\" = \"\$(docker image inspect -f '{{.Id}}' $2)\" ]" ||
    wrong "the sandbox isn't from $2"
}
# The machine still has its image, which no version brings any more, so new sandboxes start too.
! asked "/oc-swarm/tools/" || wrong "it still asks for the image swarm-tools"
ask home POST "/machines/$containers/sandboxes" '{"name":"After"}'
after=$(field .id)
runs "$after"
made_from "$after" "$image"
# Agents are root in new ones by themselves, but only with a Docker that is new enough.
as_root home "docker version --format '{{.Server.Version}}'"
user=1000 root=false
[ "$({ cat "$said"; echo 29.10.1; } | sort -V | head -n 1)" != 29.10.1 ] || user=0 root=true
# is_user <sandbox> <user> <true | false>: what its programs run as, and whether its page says that they are root.
is_user() {
  as_root home "docker exec \$(docker ps -q --filter label=swarm.sandbox=$1) id -u" || wrong "nothing can run in the sandbox"
  [ "$(cat "$said")" = "$2" ] || wrong "programs in the sandbox don't run as $2"
  wait_for "the page says whether programs are root" "try_to_ask home GET /sandboxes/$1 && [ \"\$(field .root)\" = $3 ]"
}
is_user "$after" "$user" "$root"
is_user "$before" 1000 false

works home 'oc-swarm update'
says "The server has version $B already."
says "The worker is up to date, so it wasn't restarted."
look "$folder/after"
diff "$folder/before" "$folder/after" > "$said" || wrong "a second update changed something"

# As the guide says for hosts without the internet: an image that somebody prepared comes in a file. From here on, this
# computer reaches nobody, and Docker has nothing of that image but the file.
works home 'one=$(docker create node:24-alpine) && docker commit "$one" team-tools && docker rm "$one" &&
  docker save -o team-tools.tar team-tools && docker image rm team-tools'
as_root home "docker image rm node:24-alpine >/dev/null 2>&1; docker image inspect node:24-alpine team-tools" && wrong "the images are still there"
works home 'curl -sS -m 10 -o /dev/null https://ghcr.io/v2/'
# All but port 81, where ./check-install itself tells this computer what to do.
as_root home 'iptables -I OUTPUT -d 10.0.2.100 -p tcp ! --dport 81 -j REJECT && iptables -I FORWARD -d 10.0.2.100 -j REJECT' ||
  wrong "the internet can't be cut"
fails home "Failed to connect" 'curl -sS -m 10 https://ghcr.io/v2/ 2>&1'
forget_asked
works home 'docker load -i team-tools.tar'
says "Loaded image: team-tools"
ask home PATCH "/hosts/$home/machines/$containers" "{\"network\":{\"network\":\"normal\"},
  \"sandboxes\":{\"backend\":\"docker\",\"image\":\"team-tools\",\"script\":\"\",\"cpuMillis\":500,\"memoryMb\":256}}"
ask home POST "/machines/$containers/sandboxes" '{"name":"Alone"}'
alone=$(field .id)
runs "$alone"
made_from "$alone" team-tools
as_root home "docker exec \$(docker ps -q --filter label=swarm.sandbox=$alone) node --version" || wrong "the sandbox doesn't run without the internet"
# The worker also starts again without it.
as_root home "systemctl restart swarm-worker" || wrong "the worker doesn't restart"
wait_for "the host is online without the internet" 'is_online home "$home" && [ "$(version_of_worker home)" = "$B" ]'
runs "$alone"
! asked "" || wrong "something reached the internet: $(cat "$state/asked")"
turn_off home
