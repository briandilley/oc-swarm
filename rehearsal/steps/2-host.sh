# Alex starts the server, and makes two other computers hosts with exactly what the pages of those show. For ./check-install.
server=https://$(address_of server):8080
# The first card of these machines leads to nobody else.
works server "oc-swarm settings SWARM_ADDRESS=$(address_of server)"
works server 'oc-swarm server'
says "Downloading the server, version $A."
says "$server"
create_alex server
works server 'oc-swarm status'
says "Server: runs, version $A"
works server 'sudo oc-swarm status'
says "It belongs to alex. Run the same command as alex, without sudo"
fails server "It belongs to alex. Run the same command as alex, without sudo" 'sudo oc-swarm backup'

# Both commands at once, as people copy them.
machine attic
needs_password attic
add_host server Attic
attic=$host
typing attic "correct horse\n$join_code\n" "$install
$command" || wrong "the host can't be added"
says "Installed oc-swarm $A: /usr/local/bin/oc-swarm"
says "This host is online."
# The terminal shows what Alex types there. It works only once, and nothing else may show it.
[ "$(grep -cF -- "$join_code" "$said")" = 1 ] || wrong "it shows the code again"
wait_for "Attic is online" 'is_online server "$attic"'
[ "$(version_of_worker attic)" = "$A" ] || wrong "the worker has another version"

# Another kind of install: only for this person, where sudo doesn't look. They may not use Docker either.
machine cellar
as_root cellar "gpasswd -d alex docker"
needs_password cellar
add_host server Cellar
cellar=$host
works cellar "$install --here"
says "Installed oc-swarm $A: /home/alex/.local/bin/oc-swarm"
fails cellar "You may not use Docker here." 'oc-swarm backup'
typing cellar "correct horse\n$join_code\n" "$command" || wrong "the host can't be added without Docker's group"
says "You may not use Docker here, so this runs as root"
wait_for "Cellar is online" 'is_online server "$cellar"'
as_root cellar '[ -z "$(find /home/alex -user root)" ]' || wrong "root left something in Alex's home"

# Something to lose.
ask server GET /people
alex=$(field '[0].id')
ask server POST "/hosts/$attic/machines" '{"name":"Linux containers","system":"linux"}'
ask server GET "/hosts/$attic"
containers=$(field '.machines[0].id')
ask server PUT "/hosts/$attic/machines/$containers/access/person-$alex"
wait_for "the host offers Docker" 'try_to_ask server PATCH "/hosts/$attic/machines/$containers" "{\"network\":{\"network\":\"normal\"},
  \"sandboxes\":{\"backend\":\"docker\",\"image\":\"node:24-alpine\",\"cpuMillis\":500,\"memoryMb\":256}}"'
# As on the page "Set up", because sessions work in the sandbox that this makes.
ask server POST "/machines/$containers/set-up"
shop=$(field .id)
wait_for "the sandbox runs" 'try_to_ask server GET "/sandboxes/$shop" && [ "$(field .state)" = running ]'
as_root attic "docker exec \$(docker ps -q --filter label=swarm.sandbox=$shop) sh -c 'echo kept > /workspace/note'" ||
  wrong "nothing can be written in the sandbox"
