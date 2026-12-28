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

my $section = '';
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
about 'requests through systemd';
root('groupadd -g 1000 worker; useradd -m -u 1000 -g 1000 worker; useradd -m -u 1001 riley');
root('mkdir -p /usr/local/libexec; install -m 755 /tests/swarm-accounts /usr/local/libexec/swarm-accounts');
my ($settings) = read_file('/tests/README.md') =~ /```\n([^`]*\nworker = .*?)```/s;
write_file('/etc/swarm-accounts.conf', $settings);
root("cp /tests/swarm-accounts.socket '/tests/swarm-accounts\@.service' $SYSTEMD; systemctl daemon-reload");
is('the socket starts', root('systemctl enable --now swarm-accounts.socket >/dev/null 2>&1; systemctl is-active swarm-accounts.socket'), 'active');
is('nobody has sandboxes yet', ask('list'), "1 ok\n");
is('others can\'t connect', connection($RILEY) ? 'connected' : "$!", 'Permission denied');
is("make $_", ask('make ' . sandbox($_)), "1 ok\n") for 1..3;
is('list', ask('list'), qr/^1 ok\n(\S+ ready\n){3}$/);
is("delete $_", ask('delete ' . sandbox($_)), "1 ok\n") for 1..3;
is('no failed units', root("systemctl list-units --failed --plain --no-legend 'swarm*'"), '');

printf "# took %.1f s\nall tests ran\n", time - $^T;
