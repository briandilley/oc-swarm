# Runs as root in a virtual machine of its own, started by `machine.rs`. Each line that begins with
# "not ok" is a test that failed.
use strict;
use warnings;
use Errno;
use IO::Socket::UNIX;
use IO::Select;
use Time::HiRes qw(sleep time);

$| = 1;
$SIG{PIPE} = 'IGNORE';
my ($WORKER, $RILEY) = (1000, 1001);
my $SOCKET = '/run/swarm-accounts.sock';
my $SYSTEMD = '/etc/systemd/system';
my $GROUP = '/sys/fs/cgroup/swarm.slice/swarm-sandboxes.slice';

# Stands in for the helper: runs each line in a shell, and says when it's done.
my $HELPER = <<'P';
#!/usr/bin/perl
$| = 1;
while (my $line = <STDIN>) {
  chomp $line;
  if ($line eq 'halt') { kill 'STOP', $$; next }
  exit 3 if $line eq 'leave';
  if ($line eq 'complain') { print STDERR "complaint\n"; print "--end--\n"; next }
  # How long reading and writing may take, in seconds and millionths. Zero is for ever.
  if ($line eq 'limits') { print join(' ', map { unpack 'q2', getsockopt(STDIN, 1, $_) } 20, 21), "\n--end--\n"; next }
  open(my $shell, '-|', 'sh', '-c', "($line) 2>&1") or die;
  print while <$shell>;
  close $shell;
  print "--end--\n";
}
P

my ($section, $began) = '';
sub about { $section = shift; printf "# %s (%.1f s)\n", $section, time - $^T }
sub is {
  my ($what, $got, $expected) = @_;
  $got //= 'nothing';
  my $fine = ref $expected ? $got =~ $expected : $got eq $expected;
  print $fine ? "ok" : "not ok", " - $section: $what\n";
  print map { "#   $_\n" } "expected: $expected", split(/\n/, "got: $got") unless $fine;
}
sub root { my $said = `($_[0]) 2>&1`; chomp $said; $said }
sub write_file { my ($path, $text) = @_; open(my $file, '>', $path) or die "$path: $!"; print $file $text; close $file }
sub read_file { open(my $file, '<', $_[0]) or return "$!"; local $/; my $text = <$file>; $text }
sub sandbox { sprintf '0b1c2d3e-4f50-4a6b-8c7d-9e8f%08d', shift }

# As this user, because only the worker may connect.
sub connection {
  my $user = shift // $WORKER;
  local $> = $user;
  return IO::Socket::UNIX->new(Peer => $SOCKET);
}
# Everything until this pattern came, the connection ended, or the time is over.
sub hear {
  my ($socket, $until, $longest) = (@_, 20);
  my ($said, $late) = ('', time + $longest);
  my $select = IO::Select->new($socket);
  while ($said !~ $until) {
    my $left = $late - time;
    return "$said(too slow)" if $left <= 0;
    next unless $select->can_read($left);
    my $count = sysread($socket, my $part, 65536);
    # Linux resets it if the program ends without having read everything, such as files for `start`.
    return $said . (defined $count || $!{ECONNRESET} ? '(closed)' : "($!)") unless $count;
    $said .= $part;
  }
  return $said;
}
sub ask {
  my $socket = connection() or return "can't connect: $!";
  syswrite($socket, "1 $_[0]\n");
  my $said = hear($socket, qr/\0/, 90);
  $said =~ s/\(closed\)$//;
  return $said;
}
sub send_all {
  my ($socket, $bytes) = @_;
  while (length $bytes) { my $sent = syswrite($socket, $bytes) or return; substr($bytes, 0, $sent) = '' }
}
# Returns the connection and the first line.
sub start {
  my ($number, %with) = @_;
  my @files = ($with{helper} // $HELPER, "#!/bin/sh\necho found\n", "[include]\n");
  my $size = $with{size} // '300 60 50';
  my $socket = connection() or return (undef, "can't connect: $!");
  send_all($socket, join(' ', '1 start', sandbox($number), $size, map { length } @files) . "\n" . join('', @files));
  my $first = '';
  while ($first !~ /\n/) { my $one = hear($socket, qr/./s, 60); $first .= $one; last if $one =~ /\(/ }
  return ($socket, $first);
}
sub tell_it {
  my ($socket, $line) = @_;
  syswrite($socket, "$line\n");
  my $said = hear($socket, qr/--end--\n/);
  $said =~ s/--end--\n//; chomp $said;
  return $said;
}
sub count { my $number = shift; my $lines = root("ps -eo uid | grep -cx ' *$number'"); $lines }
sub waiting { root("pgrep -fc '^/proc/self/exe wait'") }
sub until_true { my ($longest, $test) = @_; my $begin = time; until ($test->()) { return if time - $begin > $longest; sleep 0.01 } time - $begin }
# Whether nothing of a sandbox runs, and nobody waits for it any more.
sub ends {
  my ($what, $number) = @_;
  my $took = until_true(8, sub { count($number) == 0 && !-e "$GROUP/swarm-$number.service" });
  is($what, defined $took ? 'ended' : 'still runs: ' . root("ps -eo user:20,stat,args | grep swarm-7"), 'ended');
  printf "#   after %d ms\n", $took * 1000 if defined $took;
}

about 'install';
root('groupadd -g 1000 worker; useradd -m -u 1000 -g 1000 worker; useradd -m -u 1001 riley');
root('mkdir -p /usr/local/libexec; install -m 755 /tests/swarm-accounts /usr/local/libexec/swarm-accounts');
my ($settings) = read_file('/tests/README.md') =~ /```\n([^`]*\nworker = .*?)```/s;
write_file('/etc/swarm-accounts.conf', $settings);
root("cp /tests/swarm-accounts.socket '/tests/swarm-accounts\@.service' $SYSTEMD; systemctl daemon-reload");
is('the socket starts', root('systemctl enable --now swarm-accounts.socket >/dev/null 2>&1; systemctl is-active swarm-accounts.socket'), 'active');
is('nobody has sandboxes yet', ask('list'), "1 ok\nend\n");
is('others can\'t connect', connection($RILEY) ? 'connected' : "$!", 'Permission denied');
is("make $_", ask('make ' . sandbox($_)), "1 ok\n") for 1..3;

my $FOLDER = '/var/lib/swarm-sandboxes';
my $reload = 'systemctl daemon-reload';

about 'limits of the slice';
my $touches = "#!/bin/sh\ntouch started\ncat\n";
sub refused {
  my ($what, $reason) = @_;
  # This one first, because systemd only applies some changes when a unit starts.
  is("$what, by check", ask('check'), qr/^1 problem [^\n]*$reason[^\n]*\n$/);
  my ($socket, $said) = start(1, helper => $touches);
  is($what, $said . hear($socket, qr/\0/), qr/^1 problem [^\n]*$reason[^\n]*\n\(closed\)$/);
  ends("$what, nothing runs", 70000);
}
# Starts a sandbox with a helper that ends at once, again and again.
sub slowest {
  my ($times, $expected) = @_;
  my ($slowest, @wrong) = 0;
  for (1..$times) {
    my $began = time;
    my ($socket, $said) = start(1, helper => "#!/bin/sh\n");
    $said .= hear($socket, qr/\0/, 4);
    push @wrong, $said unless ref $expected ? $said =~ $expected : $said eq $expected;
    my $took = time - $began;
    $slowest = $took if $took > $slowest;
  }
  printf "#   took at most %d ms\n", $slowest * 1000;
  return @wrong ? @wrong . " times: $wrong[0]" : 'always';
}
refused('no file', q(doesn't have the limit MemoryMax=4096M));
root("sed s/4096M/2048M/ /tests/swarm-sandboxes.slice > $SYSTEMD/swarm-sandboxes.slice; $reload");
refused('stricter', 'change that line to `all-memory = 2048`');
# Linux doesn't always report the end of a unit that ends so soon.
is('the connection ends each time', slowest(40, qr/^1 problem .*\n\(closed\)$/), 'always');
root("rm $SYSTEMD/swarm-sandboxes.slice; systemctl mask swarm-sandboxes.slice; $reload");
refused('masked', 'swarm-sandboxes.slice is masked');
root("systemctl unmask swarm-sandboxes.slice; cp /tests/swarm-sandboxes.slice $SYSTEMD/; $reload");
root("sed -i s/MaxConnections=40/MaxConnections=29/ $SYSTEMD/swarm-accounts.socket; $reload");
refused('too few connections', 'Write MaxConnections=30 into it');
root("cp /tests/swarm-accounts.socket $SYSTEMD/; $reload");
my $fine = "1 ok\nmost-accounts 20\nall-memory 4096\nall-processes 4000\nall-processors 200\nend\n";
is('check, now that all is right', ask('check'), $fine);
$began = time;
is('ten checks', join('', map { ask('check') } 1..10), $fine x 10);
printf "#   took %d ms each\n", (time - $began) * 100;
is('they leave nothing', root("systemctl list-units --all --plain --no-legend 'run-*.service'"), '');
is('nor anything in the logs', root("journalctl --no-pager -u 'run-*' -u 'swarm-accounts\@*' | grep -cE 'Started|Deactivated'"), 0);
is('problems are there', root("journalctl --no-pager -u 'swarm-accounts\@*' | grep -c 'Write MaxConnections=30 into it'"), 2);
is('the helper never ran', -e "$FOLDER/70000/workspace/started" ? 'it did' : 'no', 'no');

about 'what a sandbox gets';
root('echo secret | tee /home/riley/secret /srv/secret /var/log/secret > /etc/readable; chmod 644 /home/riley/secret; chmod 755 /home/riley; echo secret > /dev/shm/of-riley');
my ($one, $said) = start(1);
is('it starts', $said, "1 ok\n");
is('account', tell_it($one, 'echo $(id -u) $(id -g) $(id -G)'), '70000 70000 70000');
is('folder', tell_it($one, 'pwd'), "$FOLDER/70000/workspace");
is('environment', tell_it($one, 'echo $HOME $SWARM_WORKSPACE $PATH'),
  "$FOLDER/70000/home $FOLDER/70000/workspace /usr/local/bin:/usr/bin:/bin");
is('no rights', tell_it($one, 'echo $(grep -E "^(CapInh|CapPrm|CapEff|CapBnd|CapAmb|NoNewPrivs):" /proc/self/status | cut -f 2)'),
  join(' ', ('0' x 16) x 5, 1));
is('the helper knows that it shares the computer', tell_it($one, 'tr "\0" " " < /proc/$PPID/cmdline'), qr{programs/helper serve shares-computer });
is('the connection has no time limits', tell_it($one, 'limits'), '0 0 0 0');
is('errors of the helper go nowhere', tell_it($one, 'complain') . tell_it($one, 'echo hello'), 'hello');
is('also not to the logs', root('journalctl --no-pager | grep -c complaint'), 0);
sub limits { join ' ', map { my $text = read_file("$_[0]/$_"); chomp $text; $text } qw(memory.max memory.swap.max pids.max cpu.max) }
is('its limits', limits("$GROUP/swarm-70000.service"), (300 << 20) . ' 0 60 50000 100000');
is('limits of all', limits($GROUP), (4096 << 20) . ' 0 4000 200000 100000');
is('it can write', tell_it($one, 'echo 1 | tee file ~/file /tmp/file /dev/shm/file; cat ~/file'), "1\n1");
is('its programs work', tell_it($one, '../programs/rg; readlink ../programs/bin/gh; cat ../programs/gitconfig'), "found\n../helper\n[include]");
for my $place ('../programs/helper', '../programs/new', '../new', '/etc/new', '/usr/new', '/run/new', '/sys/fs/cgroup/new') {
  is("can't write $place", tell_it($one, "echo x > $place"), qr/Permission denied|Read-only file system/);
}
is('reads what everybody may', tell_it($one, 'cat /etc/readable'), 'secret');
for my $place (qw(/home/riley/secret /srv/secret /var/log/secret /run/dbus/system_bus_socket /run/systemd/private
    /run/swarm-accounts.sock /var/lib/swarm-accounts/next /proc/1/cmdline /dev/vda /dev/mem)) {
  is("can't see $place", tell_it($one, "ls $place"), qr/No such file|Permission denied/);
}
is('can\'t see other sandboxes', tell_it($one, "ls $FOLDER"), '70000');
is('can\'t see the shared memory of others', tell_it($one, 'ls /dev/shm'), 'file');

about 'the process that waits';
my $waits = root("pgrep -f '^/proc/self/exe wait'");
is('there is one', $waits, qr/^\d+$/);
is('no environment', length read_file("/proc/$waits/environ"), 0);
my @open = map { readlink $_ } glob "/proc/$waits/fd/*";
my @others = grep { !m{^socket:|^$GROUP/swarm-70000.service(/cgroup.events)?$} } @open;
is('nothing else is open', "@others", '');
is('two connections: the worker\'s and that for logs', scalar(grep { /^socket:/ } @open), 2);
is('no locks', root("awk '\$5 == $waits' /proc/locks"), '');
is('no other processes', root("pgrep -P $waits; pgrep -x systemd-run"), '');
printf "#   it uses %s of memory\n", root("grep VmRSS /proc/$waits/status | cut -f 2");

about 'stop';
is('it runs', ask('list'), qr/^1 ok\n(\S+ ready folder=\S+\n){3}end\n$/);
is('answer', ask('stop ' . sandbox(1)), "1 ok\n");
is('nothing runs right after the answer', count(70000), 0);
is('the connection ends', hear($one, qr/\0/), '(closed)');
ends('all', 70000);
is('files stay', read_file("$FOLDER/70000/home/file"), "1\n");
is('stop again', ask('stop ' . sandbox(1)), "1 ok\n");

about 'the worker leaves';
my $background = 'setsid sleep 500 > /dev/null 2>&1 &';
for my $how ('normal', 'halted', 'unread input', 'unread output') {
  ($one, $said) = start(1);
  tell_it($one, $background);
  if ($how eq 'halted') { syswrite($one, "halt\n"); sleep 0.2 }
  if ($how eq 'unread input') { $one->blocking(0); syswrite($one, "sleep 300\n" . "echo\n" x 50000); sleep 0.2 }
  if ($how eq 'unread output') { syswrite($one, "yes\n"); sleep 0.5 }
  is("$how, both run", count(70000) >= 2 ? 'yes' : 'no', 'yes');
  close $one;
  ends($how, 70000);
}

about 'the helper ends by itself';
($one, $said) = start(1);
tell_it($one, $background);
syswrite($one, "leave\n");
is('the worker notices', hear($one, qr/\0/), '(closed)');
ends('the rest', 70000);

about 'a helper that ends at once';
is('the worker notices', slowest(10, "1 ok\n(closed)"), 'always');
ends('all', 70000);

about 'the process that waits is ended';
($one, $said) = start(1);
tell_it($one, $background);
syswrite($one, "halt\n");
root("pkill -KILL -f '^/proc/self/exe wait'");
is('the worker notices', hear($one, qr/\0/), '(closed)');
ends('the halted sandbox', 70000);

about 'start again';
($one, $said) = start(1);
(undef, $said) = start(1);
is('twice', $said, qr/^1 problem .*already runs/);
is('the first one goes on', tell_it($one, 'echo hello'), 'hello');
my @all;
for (1..10) { close $one; ($one, $said) = start(1); push @all, $said, tell_it($one, 'echo hello') }
is('ten times right after the worker left', join('', @all), "1 ok\nhello" x 10);
@all = ();
for (1..10) { push @all, ask('stop ' . sandbox(1)), count(70000); ($one, $said) = start(1); push @all, $said }
is('stopped ten times right after the start', join('', @all), "1 ok\n01 ok\n" x 10);
sleep 1;
is('no late end from an earlier start', tell_it($one, 'echo hello'), 'hello');

about 'one that fights back';
my ($two) = start(2);
tell_it($two, $background);
tell_it($one, 'for i in 1 2 3; do setsid perl -e "while (1) { kill q(STOP), -1; fork if rand() < 0.01 }" > /dev/null 2>&1 & done');
sleep 0.5;
$began = time;
is('stop', ask('stop ' . sandbox(1)), "1 ok\n");
printf "#   took %d ms\n", (time - $began) * 1000;
is('nothing is left', count(70000), 0);
is('the other sandbox goes on', tell_it($two, 'pgrep -c sleep'), 1);

about 'too much';
is('memory', tell_it($two, q(perl -e 'my @all; push @all, "x" x 1000000 while 1'; echo still here)), qr/still here$/);
is('processes', tell_it($two, 'for i in $(seq 100); do sleep 1 & done; wait'), qr/fork|Resource/);
is('it goes on', tell_it($two, 'echo hello'), 'hello');

about 'a full host';
root("sed -i 's/^most-accounts = .*/most-accounts = 3/' /etc/swarm-accounts.conf; sed -i s/MaxConnections=40/MaxConnections=13/ $SYSTEMD/swarm-accounts.socket; $reload");
($one, $said) = start(1);
is('the first runs', $said, "1 ok\n");
(my $three, $said) = start(3);
is('the third runs', $said, "1 ok\n");
is('no fourth', ask('make ' . sandbox(4)), qr/already has 3 sandboxes/);
my @idle = map { connection() } 1..9;
is('list', ask('list'), qr/^1 ok\n(\S+ ready folder=\S+\n){3}end\n$/);
is('stop', ask('stop ' . sandbox(2)), "1 ok\n");
is('it ended', count(70001), 0);
push @idle, map { connection() } 1..4;
is('beyond that, connections just end', hear($idle[-1], qr/\0/, 2), '(closed)');
is('those that ask nothing end too', hear($idle[0], qr/\0/), qr/took too long/);
@idle = ();
is('the others go on', tell_it($one, 'echo 1') . tell_it($three, 'echo 3'), '13');

about 'all processes are used';
root("sed -i 's/^all-processes = .*/all-processes = 30/' /etc/swarm-accounts.conf; sed -i s/TasksMax=4000/TasksMax=30/ $SYSTEMD/swarm-sandboxes.slice; $reload");
is('check while there is room', ask('check'), qr/^1 ok\n/);
tell_it($one, q(setsid perl -e 'while (1) { my $new = fork; if (!defined $new) { select undef, undef, undef, 0.001 } elsif (!$new) { sleep 500; exit } }' > /dev/null 2>&1 & sleep 1));
printf "#   %s of 30\n", read_file("$GROUP/pids.current") =~ s/\n//r;
my $full = qr/^1 problem The sandboxes directly on this host use all 30 processes/;
is('check', ask('check'), $full);
(undef, $said) = start(2);
is('start', $said, $full);
is('stop', ask('stop ' . sandbox(1)), "1 ok\n");
is('check after that', ask('check'), qr/^1 ok\n/);
root("sed -i 's/^all-processes = .*/all-processes = 4000/' /etc/swarm-accounts.conf; sed -i s/TasksMax=30/TasksMax=4000/ $SYSTEMD/swarm-sandboxes.slice; $reload");
($one, $said) = start(1);

about 'an update';
syswrite($three, "halt\n");
root('install -m 755 /tests/swarm-accounts /usr/local/libexec/new; mv /usr/local/libexec/new /usr/local/libexec/swarm-accounts');
root("$reload; systemctl restart swarm-accounts.socket; systemctl daemon-reexec");
is('sandboxes go on', tell_it($one, 'echo hello') . count(70002), 'hello1');
is('somebody watches each', waiting(), 2);
is('new requests work', ask('list'), qr/^1 ok\n/);
close $three;
ends('the halted one, when the worker leaves', 70002);
tell_it($one, $background);
root("systemctl stop 'swarm-accounts\@*.service'");
is('stopping the service ends the connection', hear($one, qr/\0/), '(closed)');
ends('and its sandbox', 70000);

about 'refused';
(undef, $said) = start(9);
is('never made', $said, qr/^1 problem .*doesn't exist/);
my $short = connection();
syswrite($short, '1 start ' . sandbox(1) . " 300 60 50 100 100 100\nonly this");
shutdown($short, 1);
is('not everything came', hear($short, qr/\n/), qr/^1 problem The worker left before/);
root('echo riley:70001:1 > /etc/subuid');
(undef, $said) = start(2);
is('shared number', $said, qr/^1 problem .*containers may use/);
root(': > /etc/subuid');
($one, $said) = start(1, size => '300 60 50');
is('fine after all of that', $said, "1 ok\n");

about 'delete';
is('leaves something everywhere', tell_it($one, 'touch /tmp/x /var/tmp/x /dev/shm/x; ipcmk -M 100 > /dev/null; ipcs -m | grep -c 666; ' . $background), qr/^\d$/);
is("delete $_", ask('delete ' . sandbox($_)), "1 ok\n") for 1..3;
is('nothing runs', count(70000), 0);
is('no files on the whole computer', root('find / -path /proc -prune -o \( -uid +69999 -uid -100000 -o -gid +69999 -gid -100000 \) -print'), '');
is('no private folders', root('ls /tmp /var/tmp | grep swarm-7'), '');
is('no shared memory', root('ipcs -m | grep -c 7000'), 0);
is('nobody waits', waiting(), 0);
is('no failed units', root("systemctl list-units --failed --plain --no-legend 'swarm*'"), '');

printf "# took %.1f s\nall tests ran\n", time - $^T;
