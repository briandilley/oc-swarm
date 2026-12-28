FROM debian:stable-slim
RUN apt-get update && apt-get install -y --no-install-recommends procps strace && rm -rf /var/lib/apt/lists/*
# As systemd does: starts the program for each connection, and ends what is left once it's gone.
RUN cat > /listen <<'P'
use Socket;
$SIG{CHLD} = 'IGNORE';
socket(my $all, PF_UNIX, SOCK_STREAM, 0) or die;
bind($all, sockaddr_un("/run/swarm")) or die;
chmod 0666, "/run/swarm";
listen($all, 9) or die;
while (accept(my $one, $all)) {
  next if fork;
  $SIG{CHLD} = 'DEFAULT';
  my $program = fork;
  if (!$program) {
    setpgrp;
    open(STDIN, "<&", $one); open(STDOUT, ">&", $one);
    open(my $file, "<", "/program"); chomp(my $line = <$file>);
    exec(split(" ", $line));
  }
  close $one;
  waitpid($program, 0);
  kill("KILL", -$program);
  exit;
}
P
# Sends its first argument, and prints the answer. With a second one, it doesn't end the line.
RUN cat > /ask <<'P'
use Socket;
$SIG{PIPE} = 'IGNORE';
socket(my $to, PF_UNIX, SOCK_STREAM, 0) or die;
connect($to, sockaddr_un("/run/swarm")) or die;
syswrite($to, $ARGV[0] . (@ARGV > 1 ? "" : "\n"));
print while <$to>;
P
