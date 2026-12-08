#!/usr/bin/perl
# Tool for the core/view split (deleted when the split is done): mend what methods.pl's line-wise rewrite cannot see, from the compiler's own words.
# A `.core` standing on its own line inside a moved method is dropped; a call to a moved method that the compiler still looks for on PhotonApp gains `.core`.
# Usage: fixcalls.pl LOG   (cargo check --message-format short output)
use strict; use warnings;
my %fix;
open my $h, '<', shift or die;
while (<$h>) {
    if (/^(\S+?):(\d+):(\d+): error\[E0609\]: no field `core` on type `&(?:mut )?Core`/) { push @{$fix{$1}}, [$2, $3, 'drop']; }
    elsif (/^(\S+?):(\d+):(\d+): error\[E0599\]: no method named `(\w+)` found for (?:mutable )?reference `&(?:mut )?(?:photon_app::)?PhotonApp`/) { push @{$fix{$1}}, [$2, $3, $4]; }
    elsif (/^(\S+?):(\d+):(\d+): error\[E0599\]: no method named `(\w+)` found for struct `(?:photon_app::)?PhotonApp`/) { push @{$fix{$1}}, [$2, $3, $4]; }
}
my $n = 0;
for my $f (keys %fix) {
    open my $i, '<', $f or die; my @l = <$i>; close $i;
    for my $e (sort { $b->[0] <=> $a->[0] || $b->[1] <=> $a->[1] } @{$fix{$f}}) {
        my ($line, $col, $what) = @$e;
        my $at = $col - 1;
        if ($what eq 'drop') {
            # The column names `core`; the dot before it goes too, and the line with it when nothing else is on it.
            if ($l[$line-1] =~ /^\s*\.core\s*$/) { $l[$line-1] = ''; $n++; }
            elsif (substr($l[$line-1], $at, 5) eq 'core.') { substr($l[$line-1], $at, 5) = ''; $n++; }
        } elsif (substr($l[$line-1], $at, length $what) eq $what) {
            substr($l[$line-1], $at, 0) = 'core.'; $n++;
        }
    }
    open my $o, '>', $f or die; print $o @l; close $o;
}
print "mended $n\n";
