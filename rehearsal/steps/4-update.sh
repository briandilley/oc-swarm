# A new version is out. Alex updates the server and both hosts. Needs 1-install and 2-host. For ./check-install.
sandbox() {
  as_root attic "docker ps --no-trunc --filter label=swarm.sandbox=$shop --format '{{.ID}} {{.CreatedAt}}'" || wrong "Docker doesn't answer"
  cat "$said"
}
before=$(sandbox)
[ -n "$before" ] || wrong "the sandbox doesn't run before the update"
publish "$B"

works server 'oc-swarm update'
says "This program has version $B now. Before, it was $A."
says "Bringing the server to version $B, after a backup."
works server 'oc-swarm status'
says "oc-swarm $B"
says "Server: runs, version $B"
says "Newest backup: /home/alex/.local/share/oc-swarm/backups/oc-swarm-"
works server 'oc-swarm update'
says "The server has version $B already."
# A worker that is older still works with it.
wait_for "both hosts are back" 'is_online server "$attic" && is_online server "$cellar"'
[ "$(version_of_worker attic)" = "$A" ] || wrong "the host was updated by itself"

for one in attic cellar; do
  typing "$one" 'correct horse\n' 'oc-swarm update' || wrong "$one can't be updated"
  says "This program has version $B now. Before, it was $A."
  [ "$(version_of_worker "$one")" = "$B" ] || wrong "the worker of $one has another version"
  as_root "$one" "docker image inspect -f '{{index .Config.Labels \"org.opencontainers.image.version\"}}' swarm-tools" || wrong "no tools"
  [ "$(cat "$said")" = "$B" ] || wrong "$one still has older tools"
done
works cellar 'ls -l ~/.local/bin/oc-swarm'
says "alex alex"
wait_for "both hosts are back" 'is_online server "$attic" && is_online server "$cellar"'
[ "$(sandbox)" = "$before" ] || wrong "the sandbox isn't the one from before"
as_root attic "docker exec \$(docker ps -q --filter label=swarm.sandbox=$shop) cat /workspace/note" || wrong "its file is gone"
[ "$(cat "$said")" = kept ] || wrong "its file has changed"
turn_off cellar
