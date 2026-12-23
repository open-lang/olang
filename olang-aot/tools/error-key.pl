#!/usr/bin/perl
# The error a run ended with, as "MESSAGE | LINE": from `olang run`'s report
# or a native binary's "Error: ..." and "at FILE:LINE" (stdin). differential.sh
# compares these for cases marked loose_errors (tools/fuzz.py, tests/programs).
use utf8; use open qw(:std :utf8);
my @l = <STDIN>; chomp @l;
my ($msg, $line) = ("", "");
my $i = 0;
if (grep { /Execution Error|Parse Error/ } @l) {
    # olang run: the report after the banner
    for ($i = 0; $i < @l; $i++) { last if $l[$i] =~ /═══ .* ═══/; }
    my @m;
    for ($i++; $i < @l; $i++) {
        my $s = $l[$i];
        if ($s =~ /╭─\[[^\]]*:(\d+):\d+\]/) { $line = $1; last; }
        last if $s =~ /^\s*(Call stack|Suggestions:|Help:|ERROR: )/;
        next if $s =~ /^\s*File: /;
        $s =~ s/^\s*(×|│)\s?//; $s =~ s/^\s+//;
        push @m, $s if length $s;
    }
    $msg = join " ", @m;
    # raised inside a call: olang run points at the top-level statement
    # (and lists the calls), a binary at the innermost line, so the line
    # is not compared
    $line = "" if grep { /^\s*Call stack/ } @l;
} else {
    # native: "Error: MESSAGE" then "  at FILE:LINE"
    my @m;
    for (@l) {
        if (/^\s+at .*:(\d+)$/) { $line = $1; last; }
        push @m, $_ if @m || /^Error: /;
    }
    $msg = join " ", @m; $msg =~ s/^Error: //;
}
$msg =~ s/\s+/ /g; $msg =~ s/^ | $//g;
print "$msg | $line\n";
