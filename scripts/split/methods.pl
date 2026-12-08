#!/usr/bin/perl
# Tool for the core/view split (deleted when the split is done): which PhotonApp methods can move to `impl Core` as they stand, and the move itself.
# A method can move when every `self.` in it is `self.core.` or a call to a method that can move, it never uses `self` whole, it sits in a plain `impl PhotonApp {` block and carries no #[cfg]. Fixpoint over the call graph.
# Usage: methods.pl list            one line per movable method: file name
#        methods.pl count           movable and staying, per file
#        methods.pl why NAME        what holds NAME back
#        methods.pl move            rewrite the files: movable methods into `impl Core` blocks in place, every `self.NAME(` call site elsewhere to `self.core.NAME(`
use strict; use warnings;
my $dir = "src/ui/photon_app";
my @files = (sort(glob("$dir/*.rs")), "src/ui/photon_app.rs");
my (%m, @order, %lines);
for my $f (@files) {
    next unless -f $f;
    next if $f =~ /app_core\.rs$/;
    open my $h, '<', $f or die; my @l = <$h>; close $h;
    $lines{$f} = \@l;
    my ($in_app, $i, $attr) = (0, 0, 0);
    while ($i < @l) {
        my $line = $l[$i];
        if ($line =~ /^impl PhotonApp \{/) { $in_app = 1; $attr = ($i > 0 && $l[$i-1] =~ /^#\[/) ? 1 : 0; $i++; next; }
        if ($line =~ /^impl\b/ || $line =~ /^mod tests/ || $line =~ /^\}/) { $in_app = 0; }
        if ($in_app && $line =~ /^    (?:pub(?:\([a-z]+\))? )?(?:const )?(?:async )?fn (\w+)/) {
            my $name = $1; my $start = $i;
            # Attributes and doc lines directly above belong to the method.
            my $top = $i; $top-- while $top > 0 && $l[$top-1] =~ /^    (\/\/|#\[)/;
            my $j = $i;
            # A one-line body ends on its own line; otherwise the method ends at the first line that is exactly four spaces and a brace.
            unless ($line =~ /\{/ && ($line =~ tr/{//) == ($line =~ tr/}//)) {
                $j++ while $j < @l && $l[$j] !~ /^    \}\s*$/;
            }
            my $sig = $line;
            my $k = $start; while ($sig !~ /\{\s*$/ && $k < $j) { $k++; $sig .= $l[$k]; }
            push @order, $name unless $m{$name};
            push @{$m{$name}}, { file => $f, top => $top, start => $start, end => $j, body => join('', @l[$start..$j]), sig => $sig, head => join('', @l[$top..$start-1]), attr => $attr };
            $i = $j + 1; next;
        }
        $i++;
    }
}
my (%bad, %calls);
for my $n (keys %m) {
    for my $d (@{$m{$n}}) {
        my $b = $d->{body};
        $b =~ s{//[^\n]*}{}g;
        $b =~ s{"(?:[^"\\]|\\.)*"}{""}g;
        my @why;
        $d->{assoc} = 1 unless $d->{sig} =~ /fn \w+(?:<[^>]*>)?\(\s*&?\s*(?:mut\s+)?self\b/;
        my $rest = $b; $rest =~ s/fn \w+(?:<[^>]*>)?\(\s*&?\s*(?:mut\s+)?self\b//;
        while ($rest =~ /\bself\b(?!\s*\.)/g) { push @why, "self used whole"; last; }
        while ($rest =~ /\bself\s*\.\s*(\w+)\s*(\(|::<)?/g) {
            my ($x, $call) = ($1, $2);
            next if $x eq 'core' && !$call;
            if ($call) { push @{$calls{$n}}, $x; } else { push @why, "app field self.$x"; }
        }
        while ($rest =~ /\bself\s*\.\s*core\b(?!\s*\.)/g) { push @why, "self.core used whole"; last; }
        push @why, "forwards to the core's own $n" if $rest =~ /\bself\s*\.\s*core\s*\.\s*\Q$n\E\s*\(/;
        # An associated function of the app named thru Self is a call like any other; any other use of Self (a constant, a constructor, the type) holds the method back.
        my $selfless = $rest;
        while ($selfless =~ s/\bSelf::(\w+)\b//) { my $x = $1; if ($m{$x} && $x =~ /^[a-z]/) { push @{$calls{$n}}, $x; } else { push @why, "names Self::$x"; } }
        push @why, "names Self" if $selfless =~ /\bSelf\b/;
        push @why, "a view function by its name" if $n =~ /^(draw|render|paint|layout|hit)_/;
        push @why, "names PhotonApp" if $rest =~ /\bPhotonApp\b/;
        push @why, "in an attributed impl block" if $d->{attr};
        push @why, "carries a cfg" if $d->{head} =~ /#\[cfg/;
        $bad{$n} = \@why if @why;
    }
    $bad{$n} //= ["defined more than once"] if @{$m{$n}} > 1;
}
my $changed = 1;
while ($changed) {
    $changed = 0;
    for my $n (keys %m) {
        next if $bad{$n};
        for my $c (@{$calls{$n} // []}) {
            if (!$m{$c}) { $bad{$n} = ["calls self.$c(), no PhotonApp method of that name found"]; $changed = 1; last; }
            if ($bad{$c}) { $bad{$n} = ["calls $c, which stays"]; $changed = 1; last; }
        }
    }
}
my $cmd = shift // 'list';
if ($cmd eq 'why') { my $n = shift; my %s; print "$n: ", ($bad{$n} ? join("\n  ", grep { !$s{$_}++ } @{$bad{$n}}) : "movable"), "\n"; exit; }
if ($cmd eq 'count') { my %by; for my $n (keys %m) { $by{$m{$n}[0]{file}}[ $bad{$n} ? 1 : 0 ]++; } for my $f (sort keys %by) { printf "%-44s movable %3d  stays %3d\n", $f, $by{$f}[0] // 0, $by{$f}[1] // 0; } exit; }
if ($cmd eq 'sole') { my %h; for my $n (keys %m) { next unless $bad{$n}; my %s; my @u = grep { !$s{$_}++ } @{$bad{$n}}; $h{$u[0]}++ if @u == 1; } printf "%4d %s\n", $h{$_}, $_ for sort { $h{$b} <=> $h{$a} } keys %h; exit; }
if ($cmd eq 'list') { for my $n (@order) { next if $bad{$n}; print "$m{$n}[0]{file} $n\n"; } exit; }
die "unknown command $cmd\n" unless $cmd eq 'move';
my @names = grep { !$bad{$_} } @order;
if (!@names) { print "moved 0 methods\n"; exit; }
my $alt = join '|', map { quotemeta } sort { length($b) <=> length($a) } @names;
my $n_moved = 0;
for my $f (@files) {
    next unless $lines{$f};
    my @l = @{$lines{$f}};
    my $core = $f eq "src/ui/photon_app.rs" ? "app_core::Core" : "super::app_core::Core";
    # Mark each moved method's lines, bottom first so the indices hold.
    my @mine = sort { $b->{top} <=> $a->{top} } map { $m{$_}[0] } grep { $m{$_}[0]{file} eq $f } @names;
    my %moved_line;
    for my $d (@mine) {
        for my $i ($d->{top} .. $d->{end}) {
            $l[$i] =~ s/&mut self\.core\b(?!\.)/self/g;
            $l[$i] =~ s/&self\.core\b(?!\.)/self/g;
            $l[$i] =~ s/\bself\.core\./self./g;
            $moved_line{$i} = 1;
        }
        $n_moved++;
    }
    # Call sites in everything that stays.
    for my $i (0 .. $#l) {
        next if $moved_line{$i};
        $l[$i] =~ s/\bself\.($alt)(\s*\(|::<)/self.core.$1$2/g;
        $l[$i] =~ s/\bSelf::($alt)\b/$core\::$1/g;
    }
    for my $d (@mine) {
        $l[$d->{end}] .= "}\n\nimpl PhotonApp {\n";
        $l[$d->{top}] = "}\n\nimpl $core {\n" . $l[$d->{top}];
    }
    my $text = join '', @l;
    # Blocks the cuts left empty, and core blocks that now sit back to back.
    1 while $text =~ s/impl PhotonApp \{\n(?:[ \t]*\n)*\}\n\n?//g;
    1 while $text =~ s/(impl \Q$core\E \{\n(?:(?!^\}).*\n)*?)^\}\n\n+impl \Q$core\E \{\n/$1\n/mg;
    open my $o, '>', $f or die; print $o $text; close $o;
}
print "moved $n_moved methods\n";
