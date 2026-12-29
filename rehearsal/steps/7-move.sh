# The server moves to a new computer with a backup, and then everything is removed. Needs 1-install and 2-host. For
# ./check-install.
server=https://$(address_of server):8080
works server 'oc-swarm backup'
says "Backup made: /home/alex/.local/share/oc-swarm/backups/oc-swarm-"
file=$(sed -n 's/^Backup made: //p' "$said" | tr -d '\r')
works server 'oc-swarm backup --show-key'
key=$(grep -oE '[A-Za-z0-9+/_-]{40,}={0,2}' "$said" | head -n 1)
[ -n "$key" ] || wrong "it doesn't show the key"
# Alex carries it on a USB drive.
as_root server "cat '$file'" || wrong "the backup can't be read"
cp "$said" "$state/hosts/ocswarm.com/one.backup"
turn_off server

machine moved
server=https://$(address_of moved):8080
works moved 'curl -fsSL https://ocswarm.com/install.sh | sh'
works moved 'curl -fsSo one.backup https://ocswarm.com/one.backup'
typing moved 'not the key\n' 'oc-swarm restore one.backup' && wrong "it takes any key"
typing moved "$key\n" 'oc-swarm restore one.backup' || wrong "the backup can't be restored"
! grep -qF -- "$key" "$said" || wrong "it shows the key"
says "is restored. Starting the server."
# The settings came along, with the address of the old computer.
works moved "oc-swarm settings SWARM_ADDRESS=$(address_of moved)"
works moved 'oc-swarm server'
ask moved POST /sign-in "{\"username\":\"alex\",\"password\":\"$PASSWORD\"}"
ask moved GET "/hosts/$attic"
[ "$(field .name)" = Attic ] || wrong "the host isn't there any more"
as_root attic "mv /root/no-password /etc/sudoers.d/ 2>/dev/null; :"
works attic "sudo /usr/local/lib/swarm-worker/swarm-worker move $server"
wait_for "Attic is online" 'is_online moved "$attic"'

# Everything goes again.
typing attic 'remove\n' 'oc-swarm host --remove' || wrong "the host can't be removed"
says "The worker and its service are gone from this computer."
as_root attic '[ ! -e /usr/local/lib/swarm-worker/swarm-worker ]' || wrong "the worker is still there"
typing moved 'no\n' 'oc-swarm remove' && wrong "it removed the server without a yes"
typing moved 'remove\ndelete\n' 'oc-swarm remove' || wrong "the server can't be removed"
says "All data of the server is deleted"
as_root moved '[ -z "$(docker ps -aq)$(docker volume ls -q)" ]' || wrong "something of the server is left"
works moved 'oc-swarm status'
says "Nothing of the swarm is on this computer yet"
