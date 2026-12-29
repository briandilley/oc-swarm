# A computer has a server and a host. Two bad versions come out: the server of the first one never starts, and the worker of
# the second one doesn't. Both times, everything goes back by itself while the sandbox runs on, and then a good version works.
# This uses a computer of its own, and needs no other step. For ./check-install.
C=0.9.0-beta.3 D=0.9.0-beta.4

# like_a <version> <server or worker>: publishes a version that has everything of A, but that part is broken.
like_a() {
  arch=$(docker version --format '{{.Server.Arch}}')
  parts=$folder/parts-$1 made=$folder/made-$1
  mkdir "$parts" "$made"
  # The images of a version say which one they are.
  set -- "$1" "$2" --builder "$name" --provenance=false --sbom=false --label "org.opencontainers.image.version=$1" \
    --label "org.opencontainers.image.revision=$(commit_of "$1")"
  for part in server builder phones tools; do
    sum=$(sed -n "s/^download $part $arch \(sha256:[0-9a-f]*\) .*/\1/p" "$state/releases/$A/oc-swarm-downloads.txt")
    echo "FROM 127.0.0.1:$(cat "$state/registry")/briandilley/oc-swarm/$part@$sum" > "$parts/Dockerfile"
    case $part-$2 in
      # It still changes the database, and does everything else that a script asks for. It only never starts.
      server-server) echo 'CMD ["never-starts"]' >> "$parts/Dockerfile" ;;
      # Hosts ask a good server for its version, so it has to be built with that.
      server-worker) continue ;;
    esac
    (shift 2 && docker buildx build "$@" --output "type=oci,dest=$made/$part.tar" "$parts") > "$said" 2>&1 ||
      wrong "$part of $1 can't be made"
  done
  if [ "$2" = worker ]; then
    server_tar=$built/$1/server.tar
    if [ ! -f "$server_tar" ]; then
      echo "Building the server $1. This takes a while."
      mkdir -p "$built/$1"
      (version=$1 && shift 2 && docker buildx build "$@" --build-arg "SWARM_VERSION=$version" \
        --build-arg "SWARM_COMMIT=$(commit_of "$version")" --output "type=oci,dest=$server_tar.new" -f deploy/Dockerfile .) \
        > "$said" 2>&1 || wrong "the server $1 can't be built"
      mv "$server_tar.new" "$server_tar"
    fi
    cp "$server_tar" "$made/"
  fi
  mkdir "$parts/worker"
  worker=oc-swarm-worker-linux-$arch.tar.gz
  tar -xzf "$built/$A/$worker" -C "$parts/worker"
  if [ "$2" = worker ]; then
    cat > "$parts/worker/swarm-worker" <<END
#!/bin/sh
[ "\$1" != --version ] || { echo "swarm-worker $1"; exit; }
echo "This worker never starts." >&2
exit 1
END
  fi
  (cd "$parts/worker" && tar --owner=0 --group=0 --numeric-owner -czf "$made/$worker" -- *)
  publish "$1" "$made"
  rm -r "$parts" "$made"
}
# This one reaches the registry here.
docker buildx rm "$name" >/dev/null 2>&1 || :
new_builder --driver-opt network=host

# has <program> <server> <worker>: which version each of them is.
has() {
  works shed 'oc-swarm status'
  says "oc-swarm $1 "
  says "Server: runs, version $2 "
  says "Host: its worker runs, version $3 "
}
# look <file>: writes down what may never change. Alex is still signed in, or this fails.
look() {
  wait_for "Shed is online" 'is_online shed "$shed"'
  # A host stops it after a minute without its server, so going back has to be quicker. If anybody started it again since, it
  # has another time.
  as_root shed "id=\$(docker ps -aq --filter label=swarm.sandbox=$bench)
    docker inspect -f '{{.State.Status}} {{.Id}} {{.State.StartedAt}}' \$id" || wrong "the sandbox is gone"
  grep -q '^running ' "$said" || wrong "the host stopped the sandbox"
  cp "$said" "$folder/sandbox"
  wait_for "the server knows that the sandbox runs" 'try_to_ask shed GET "/sandboxes/$bench" && [ "$(field .state)" = running ]'
  {
    cat "$folder/sandbox"
    ask shed GET /people
    field '.map((one) => [one.id, one.username, one.administrator, one.active]).join("\n")'
    ask shed GET /status
    field .fingerprint
    ask shed GET "/hosts/$shed"
    field '.name'
    field '.machines.map((one) => [one.id, one.name, one.network, one.backend, one.image, one.cpuMillis, one.memoryMb]).join("\n")'
    ask shed GET "/sandboxes/$bench"
    field '.name'
    as_root shed "set -e
      id=\$(docker ps -q --filter label=swarm.sandbox=$bench)
      docker exec \$id cat /workspace/note
      cd /home/alex/.local/share/oc-swarm
      cat .env
      sha256sum secrets/*-key secrets/*-password
      database=\$(docker ps -q --filter label=com.docker.compose.service=database)
      docker exec \$database psql -U swarm -d postgres -Atc 'SELECT datname FROM pg_database ORDER BY 1'" ||
      wrong "the sandbox, the settings or the database can't be read"
    cat "$said"
  } > "$1"
}
is_as_before() {
  look "$folder/after"
  diff "$folder/before" "$folder/after" > "$said" || wrong "this isn't as before"
}

machine shed
server=https://$(address_of shed):8080
works shed "curl -fsSL https://ocswarm.com/install.sh | sh -s -- $A"
works shed "oc-swarm settings SWARM_ADDRESS=$(address_of shed) && oc-swarm settings SWARM_BACKUPS_TO_KEEP=9"
works shed 'oc-swarm server'
create_alex shed
ask shed GET /people
owner=$(field '[0].id')
add_host shed Shed
shed=$host
typing shed "$join_code\n" "$command" || wrong "the host can't be added"
wait_for "Shed is online" 'is_online shed "$shed"'
ask shed POST "/hosts/$shed/machines" '{"name":"Linux containers","system":"linux"}'
ask shed GET "/hosts/$shed"
containers=$(field '.machines[0].id')
ask shed PUT "/hosts/$shed/machines/$containers/access/person-$owner"
wait_for "the host offers Docker" 'try_to_ask shed PATCH "/hosts/$shed/machines/$containers" "{\"network\":{\"network\":\"normal\"},
  \"sandboxes\":{\"backend\":\"docker\",\"image\":\"swarm-tools\",\"cpuMillis\":500,\"memoryMb\":256}}"'
ask shed POST "/machines/$containers/sandboxes" '{"name":"Bench"}'
bench=$(field .id)
wait_for "the sandbox runs" 'try_to_ask shed GET "/sandboxes/$bench" && [ "$(field .state)" = running ]'
as_root shed "docker exec \$(docker ps -q --filter label=swarm.sandbox=$bench) sh -c 'echo kept > /workspace/note'" ||
  wrong "nothing can be written in the sandbox"
has "$A" "$A" "$A"
look "$folder/before"

# Before the bad version itself, somebody changes the program on its way, and then the server.
like_a "$C" server
trouble "/oc-swarm-linux-" changed
fails shed "isn't what was built for version $C, so it wasn't used." 'oc-swarm update'
says "Nothing was changed."
no_trouble
has "$A" "$A" "$A"
trouble "/oc-swarm/server/blobs/" changed
fails shed "isn't what was built for version $C, so it wasn't used." 'oc-swarm update'
says "Nothing was changed, and the server still runs."
no_trouble
has "$C" "$A" "$A"
is_as_before

# Now everything comes as it was built, and the server never starts. Meanwhile, something asks for the server all the time.
as_root shed "systemd-run -q --unit away sh -c 'while :; do curl -ks -m 1 -o /dev/null $server/ready || date +%s; sleep 0.2; done > /root/away'"
fails shed "The upgrade failed. Going back to the version from before." 'oc-swarm update'
says "The server doesn't start. It ends each time that Docker starts it. It says:"
says "The upgrade failed, as it says above. The version from before runs again, with all its data."
says "The server stays at version $A, as it says above, and so does the host."
as_root shed "systemctl stop away; sort -u /root/away | wc -l"
away=$(cat "$said")
echo "  The server was away for $away seconds."
[ "$away" -gt 0 ] && [ "$away" -lt 60 ] || wrong "that isn't what hosts can wait for"
has "$C" "$A" "$A"
is_as_before

# The next one has a good server, and the worker never starts.
like_a "$D" worker
fails shed "Going back to the worker from before." 'oc-swarm update'
says "The server has version $D now."
says "This worker never starts."
says "The update failed, as it says above. The worker from before runs again, and this host is online."
says "The host wasn't updated, as it says above."
has "$D" "$D" "$A"
is_as_before

# A good one. It is the newest, because it comes out last, and not because of its number.
publish "$B"
works shed 'oc-swarm update'
says "This program has version $B now. Before, it was $D."
says "The server has version $B now."
says "This host is online."
has "$B" "$B" "$B"
is_as_before
works shed 'oc-swarm update'
says "The server has version $B already."
says "The worker is up to date, so it wasn't restarted."

# For the steps after this one, they never came out.
withdraw "$C"
withdraw "$D"
turn_off shed
