# Runs as root in the virtual machine that `directly_on_the_host.rs` starts, and gets `folder` from it.
# Installs the program for accounts as its README says, and then runs the tests as the worker's user.
set -eu
useradd -m -u 1000 worker
install -D -m 755 /tests/swarm-accounts /usr/local/libexec/swarm-accounts
cp /tests/swarm-accounts.conf /etc/
cp /tests/swarm-accounts.socket /tests/swarm-accounts@.service /tests/swarm-sandboxes.slice \
  /etc/systemd/system/
systemctl daemon-reload
systemctl enable --now swarm-accounts.socket
# Where the tests were built.
mkdir -p "$folder" "$folder/../../target"
cp -r /tests/helpers "$folder/../../target/sandbox"

failed=0
run() {
  name=$1
  shift
  echo "# $name after $(cut -d ' ' -f 1 /proc/uptime) seconds"
  (cd /home/worker && exec runuser -u worker -- env -i PATH=/usr/bin:/bin HOME=/home/worker \
    SWARM_TEST_BACKEND=accounts "/tests/programs/$name" "$@") || failed=1
  # Nothing may stay behind.
  left=$(getent passwd | grep -c '^swarm-' || true)
  [ "$left" = 0 ] || { echo "$left accounts are left"; failed=1; }
}
