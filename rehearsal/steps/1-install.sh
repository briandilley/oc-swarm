# Alex installs the program on a new computer, as the website says. For ./check-install.
machine server
works server '! command -v git && ! command -v oc-swarm'

# As on most computers, sudo wants a password. It asks in the terminal, although the script itself comes through a pipe.
as_root server "mv /etc/sudoers.d/no-password /root/"
typing server 'wrong\nwrong\nwrong\n' 'curl -fsSL https://ocswarm.com/install.sh | sh' && wrong "it took a wrong password"
says "oc-swarm wasn't installed. Nothing was changed."
works server '! command -v oc-swarm && [ -z "$(ls -A /usr/local/bin)" ]'
typing server 'correct horse\n' 'curl -fsSL https://ocswarm.com/install.sh | sh' || wrong "it can't be installed"
says "No stable version is out yet, so this takes the newest beta."
says "Writing to /usr/local/bin needs root's rights, so sudo may ask for your password now."
says "Installed oc-swarm $A: /usr/local/bin/oc-swarm"
says "oc-swarm server"
as_root server "mv /root/no-password /etc/sudoers.d/"
works server 'oc-swarm --version'
[ "$(cat "$said")" = "oc-swarm $A" ] || wrong "it is another version"
works server 'ls -l /usr/local/bin/oc-swarm; [ "$(ls -A /usr/local/bin)" = oc-swarm ]'
says "-rwxr-xr-x 1 root root"

# Someone else on that computer has it only for themselves.
as_root server "useradd --create-home --shell /bin/bash riley && runuser -l riley -c 'curl -fsSL https://ocswarm.com/install.sh | sh -s -- --here'" ||
  wrong "it can't be installed for one person"
says "Installed oc-swarm $A: /home/riley/.local/bin/oc-swarm"
as_root server "userdel -r riley 2>/dev/null"

# Changed on its way, and a connection that ends in the middle.
trouble "/oc-swarm-linux-" changed
fails server "isn't what was built for version $A, so it wasn't used. Nothing was changed." 'curl -fsSL https://ocswarm.com/install.sh | sh -s -- --here'
no_trouble
trouble "/oc-swarm-linux-" cut
fails server "Nothing was changed." 'curl -fsSL https://ocswarm.com/install.sh | sh -s -- --here'
no_trouble
works server '[ ! -e ~/.local ] && oc-swarm --version'
forget_asked
works server 'curl -fsSL https://ocswarm.com/install.sh | sh'
says "oc-swarm $A is here already"
! asked github.com || wrong "it asked GitHub for nothing"
