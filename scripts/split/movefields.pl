# Tool for the core/view split (stage 1, memory project_core_view_split; deleted when the split is done): cut named fields out of `pub struct PhotonApp` and their initialisers out of its `Self { … }` literal, WITH the doc lines and attributes above each (a `#[cfg]` left behind lands on the next field, the trap of 2026-12-03), and append them to a Core struct body and a Core initialiser body.
# usage: perl movefields.pl photon_app.rs out_decls out_inits name name …   (dies, writing nothing, on a shape it does not know)
use strict; use warnings;
my ($file, $od, $oi, @names) = @ARGV;
local $/; open(my $fh, '<', $file) or die; my $src = <$fh>; close $fh;
my ($decls, $inits) = ('', '');
for my $n (@names) {
    # declaration: the `///` and `#[…]` lines above, an optional visibility, then `name: …,` on one line, or a multi-line type closed by `>,` or `)>,`
    if ($src =~ s{((?:^    (?:///|#\[)[^\n]*\n)*)^    (?:pub(?:\([a-z]+\))? )?\Q$n\E: ([^\n]*[^<(\n],|[^\n<(]*,)\n}{}m) {
        $decls .= "$1    pub(super) $n: $2\n";
    } elsif ($src =~ s{((?:^    (?:///|#\[)[^\n]*\n)*)^    (?:pub(?:\([a-z]+\))? )?\Q$n\E: ([^\n]*[<(]\n(?:^        [^\n]*\n)*?^    \)?>,\n)}{}m) {
        $decls .= "$1    pub(super) $n: $2";
    } else { die "no declaration found for $n"; }
    # initialiser: the `#[…]` lines above, then `name: …,` on one line (a shorthand `name,` or a multi-line value is moved by hand)
    if ($src =~ s{((?:^            #\[[^\n]*\n)*)^            \Q$n\E: ([^\n]*[^(\{\n],|[^\n(\{]*,)\n}{}m) { $inits .= "$1            $n: $2\n"; }
    # a block or call spread over lines, closed at the field's own indent
    elsif ($src =~ s{((?:^            #\[[^\n]*\n)*)^            \Q$n\E: ([^\n]*[(\{]\n(?:^                [^\n]*\n)*?^            [)\}]+,\n)}{}m) { $inits .= "$1            $n: $2"; }
    # the shorthand `name,`: its `let` is moved into Core::new by hand
    elsif ($src =~ s{((?:^            #\[[^\n]*\n)*)^            \Q$n\E,\n}{}m) { $inits .= "$1            $n,\n"; }
    else { die "no initialiser found for $n"; }
}
open($fh, '>', $file) or die; print $fh $src; close $fh;
open($fh, '>>', $od) or die; print $fh $decls; close $fh;
open($fh, '>>', $oi) or die; print $fh $inits; close $fh;
