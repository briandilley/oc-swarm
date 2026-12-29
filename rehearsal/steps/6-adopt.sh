# Riley has a server and a host from a copy of the source, with a beta that is really out. The program takes over both. The
# computer that runs ./check-install gets that beta from GitHub, once. For ./check-install.
old=0.1.0-beta.5
copy=$built/copy-$old
if [ ! -d "$copy" ]; then
  rm -rf "$copy.new"
  git clone -q https://github.com/briandilley/oc-swarm.git "$copy.new" && git -C "$copy.new" reset -q --hard "v$old" || wrong "there is no copy of $old"
  mv "$copy.new" "$copy"
fi
to=$state/releases/$old
arch=$(docker version --format '{{.Server.Arch}}')
if [ ! -d "$to" ]; then
  mkdir "$to"
  git -C "$copy" cat-file tag "v$old" | grep '^download ' > "$to/oc-swarm-downloads.txt"
  echo "$old $(git -C "$copy" rev-parse HEAD)" >> "$state/commits"
  worker=oc-swarm-worker-linux-$arch.tar.gz
  [ -f "$built/$old-$worker" ] || curl -fsSL -o "$built/$old-$worker" "https://github.com/briandilley/oc-swarm/releases/download/v$old/$worker" ||
    wrong "the worker of $old can't be downloaded"
  cp "$built/$old-$worker" "$to/$worker"
  for part in server builder phones tools; do
    from=briandilley/oc-swarm/$part@$(awk -v part="$part" -v arch="$arch" '$2 == part && $3 == arch { print $4 }' "$to/oc-swarm-downloads.txt")
    skopeo copy --preserve-digests --dest-tls-verify=false "docker://ghcr.io/$from" "docker://127.0.0.1:$(cat "$state/registry")/$from" \
      > "$said" 2>&1 || wrong "$part of $old can't be copied"
  done
  # Older than everything else.
  echo "$old" >> "$state/newest"
fi
tar -C "$copy" -czf "$state/hosts/ocswarm.com/copy.tar.gz" .

machine old
as_root old "dpkg -i /root/git/*.deb >/dev/null" || wrong "Git can't be installed"
server=https://$(address_of old):8080
works old 'mkdir oc-swarm && curl -fsSL https://ocswarm.com/copy.tar.gz | tar -xz -C oc-swarm --no-same-owner'
works old "cd oc-swarm && ./version && echo SWARM_ADDRESS=$(address_of old) > deploy/.env && ./deploy/start"
create_alex old
add_host old Garage
garage=$host
typing old "$join_code\n" "cd oc-swarm && $command" || wrong "the old host can't be added"
wait_for "Garage is online" 'is_online old "$garage"'

works old 'curl -fsSL https://ocswarm.com/install.sh | sh'
new=$(head -n 1 "$state/newest")
for one in update backup server; do
  fails old "oc-swarm adopt '/home/alex/oc-swarm'" "oc-swarm $one"
done
works old 'oc-swarm status'
says "oc-swarm adopt '/home/alex/oc-swarm'"
works old 'oc-swarm adopt'
says "This program looks after the server now, with all its data, keys and settings."
says "It still has version $old. To bring it to $new: oc-swarm update"
for one in start 'backup /tmp' host; do
  fails old "The program oc-swarm looks after this server now" "cd oc-swarm && ./deploy/$one"
done
works old '[ -f oc-swarm/deploy/secrets ] && oc-swarm status'
says "Server: runs, version $old"
# Alex is still signed in, and the host still belongs to it. Also after the computer was off, when Docker looks for the keys again.
wait_for "Garage is online" 'is_online old "$garage"'
turn_off old
machine old
wait_for "the server is back" 'try_to_ask old GET /people'
wait_for "Garage is online" 'is_online old "$garage"'

# Its data stays without it, and it comes back in the same version, although that one never had a program.
typing old 'remove\n\n' 'oc-swarm remove' || wrong "the server can't be removed"
says "The data stays."
works old 'oc-swarm server'
says "The data of this server is from version $old"
works old 'oc-swarm status'
says "Server: runs, version $old"
wait_for "Garage is online" 'is_online old "$garage"'

works old 'oc-swarm update'
says "Bringing the server to version $new, after a backup."
works old 'oc-swarm status'
says "Server: runs, version $new"
[ "$(version_of_worker old)" = "$new" ] || wrong "the old host wasn't updated"
wait_for "Garage is online" 'is_online old "$garage"'
turn_off old
