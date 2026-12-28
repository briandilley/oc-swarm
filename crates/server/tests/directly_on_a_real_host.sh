# Runs as root in the virtual machine that `directly_on_a_real_host.rs` starts, which puts what the tests
# need into /tests. Alex follows the README, and then a test runs as the worker's user.
set -eu
installed=/usr/local/lib/swarm-worker
hostname tower
printf '%s\n' '127.0.0.1 localhost' '127.0.1.1 tower' > /etc/hosts
# Nobody needs this data after a power cut, and waiting for the disk takes long here.
su postgres -c "psql -q" <<'END'
ALTER USER postgres PASSWORD 'test';
ALTER SYSTEM SET fsync = off;
ALTER SYSTEM SET synchronous_commit = off;
SELECT pg_reload_conf() \g /dev/null
END
docker load -qi /tests/images.tar
rm /tests/images.tar

# This project, built before, because there is neither Rust nor a network here.
mv /tests/project /home/alex/oc-swarm
chown -R alex: /home/alex/oc-swarm

# As `deploy/backup` leaves one there.
install -d -o alex /srv/backups
runuser -u alex -- sh -c 'umask 077; echo secret > /srv/backups/swarm.backup; cat /srv/backups/swarm.backup' > /dev/null

follow() {
  echo "# $1 after $(cut -d ' ' -f 1 /proc/uptime) seconds"
  # Each command has to work. People would see it if one doesn't.
  runuser -l alex -c "cd oc-swarm && bash -eux /tests/$1"
}
follow install

# The test looks for its programs where they were built.
mkdir -p "$programs"
ln -s /tests/swarm-server "$programs/swarm-server"
ln -s "$installed/swarm-worker" "$programs/swarm-worker"
echo "# the test after $(cut -d ' ' -f 1 /proc/uptime) seconds"
runuser -u swarm -- env -i PATH=/usr/bin:/bin HOME=/home/swarm TEST_POSTGRES=127.0.0.1:5432 \
  /tests/sessions --ignored --exact "$test"

answers() {
  perl -MIO::Socket::UNIX -e 'IO::Socket::UNIX->new("/run/swarm-accounts.sock") or exit 1'
}
follow update
answers
follow stop
if answers; then
  echo "the program for accounts still answers"
  exit 1
fi
