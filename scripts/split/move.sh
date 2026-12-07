#!/bin/bash
# Tool for the core/view split (stage 1; deleted when the split is done): move the named PhotonApp fields into Core and rewrite their uses. Run from the repo root: scripts/split/move.sh name name …
set -e
D=$(mktemp -d)
perl scripts/split/movefields.pl src/ui/photon_app.rs "$D/decls" "$D/inits" "$@"
DECLS="$D/decls" INITS="$D/inits" perl -0pi -e '
    open(my $d, "<", $ENV{DECLS}) or die; local $/; my $decls = <$d>; close $d;
    open(my $i, "<", $ENV{INITS}) or die; my $inits = <$i>; close $i;
    s{\n\}\n\nimpl Core \{\n}{\n$decls\}\n\nimpl Core \{\n} or die "no struct end";
    s{(    pub\(super\) fn new\(\) -> Self \{\n        Self \{\n(?:            [^\n]*\n)*)}{$1$inits} or die "no initialiser";
' src/ui/photon_app/app_core.rs
scripts/split/corepath.sh "$@"
rm -rf "$D"
