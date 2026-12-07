# Tool for the core/view split (stage 1, memory project_core_view_split; deleted when the split is done): cut named fields (doc lines and all) out of `pub struct PhotonApp` and their initialisers out of its `Self { … }` literal, and print them as a Core struct body + a Core initialiser body.
# usage: perl movefields.pl photon_app.rs out_decls out_inits name name …
use strict; use warnings;
my ($file, $od, $oi, @names) = @ARGV;
local $/; open(my $fh, '<', $file) or die; my $src = <$fh>; close $fh;
my ($decls, $inits) = ('', '');
for my $n (@names) {
    # declaration: preceding `///` lines, then `    name: …,` on one line, or a multi-line type closed by `    >,`
    if ($src =~ s{((?:^    ///[^\n]*\n)*)^    \Q$n\E: ([^\n]*,)\n}{}m) {
        my ($doc, $ty) = ($1, $2);
        if ($ty =~ /,$/ && $ty !~ /^(Option<|std::sync::mpsc::Sender<\()$/) { $decls .= "$doc    pub(super) $n: $ty\n"; }
        else { die "unexpected one-line shape for $n: $ty"; }
    } elsif ($src =~ s{((?:^    ///[^\n]*\n)*)^    \Q$n\E: ([^\n]*\n(?:^        [^\n]*\n|^    [^>\n][^\n]*\n)*?^    >,\n)}{}m) {
        $decls .= "$1    pub(super) $n: $2";
    } else { die "no declaration found for $n"; }
    # initialiser: `            name: …,` on one line
    if ($src =~ s{^            \Q$n\E: ([^\n]*,)\n}{}m) { $inits .= "            $n: $1\n"; }
    else { die "no initialiser found for $n"; }
}
open($fh, '>', $file) or die; print $fh $src; close $fh;
open($fh, '>>', $od) or die; print $fh $decls; close $fh;
open($fh, '>>', $oi) or die; print $fh $inits; close $fh;
