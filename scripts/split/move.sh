#!/bin/bash
# Tool for the core/view split (stage 1; deleted when the split is done): move the named PhotonApp fields into Core and rewrite their uses. Run from the repo root: scripts/split/move.sh name name …
# Nothing is written unless every step can be: the fields are cut from a COPY of photon_app.rs, the Core's file is checked for both insertion points first, and only then are the two files replaced.
set -e
D=$(mktemp -d)
trap 'rm -rf "$D"' EXIT
cp src/ui/photon_app.rs "$D/app.rs"
cp src/ui/photon_app/app_core.rs "$D/core.rs"
perl scripts/split/movefields.pl "$D/app.rs" "$D/decls" "$D/inits" "$@"
DECLS="$D/decls" INITS="$D/inits" perl -0pi -e '
    open(my $d, "<", $ENV{DECLS}) or die; local $/; my $decls = <$d>; close $d;
    open(my $i, "<", $ENV{INITS}) or die; my $inits = <$i>; close $i;
    s{\n\}\n\nimpl Core \{\n}{\n$decls\}\n\nimpl Core \{\n} or die "no struct end";
    s{(    pub\(super\) fn new\(\) -> Self \{\n(?:        [^\n]*\n)*?        Self \{\n(?:            [^\n]*\n|                [^\n]*\n)*)}{$1$inits} or die "no initialiser";
' "$D/core.rs"
cp "$D/app.rs" src/ui/photon_app.rs
cp "$D/core.rs" src/ui/photon_app/app_core.rs
scripts/split/corepath.sh "$@"
