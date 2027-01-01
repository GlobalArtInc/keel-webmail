use strict; use warnings; use IO::Socket::UNIX; use Time::HiRes qw(time sleep);
my ($name, @commands) = @ARGV;
my $s = IO::Socket::UNIX->new(Peer => "/run/keel-mail/imap.sock") or die $!;
<$s>; my $n = 0; my @times;
for my $c ('LOGIN reader@example.org "correct horse battery"', @commands) {
  if ($c =~ /^PAUSE (\S+)/) { sleep $1; next }
  my $t = time; $n++; print $s "a$n $c\r\n"; my $last;
  while (my $l = <$s>) { if ($l =~ /^a$n (.*)/) { $last = $1; last } }
  push @times, sprintf("%s=%d%s", substr($c, 0, 10), 1000 * (time - $t), $last =~ /^OK/ ? "" : "[$last]");
}
print "DIAG $name: @times[1..$#times]\n";
