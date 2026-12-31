//! photon-cli as its own binary: the same command line the app's binary carries (`photon_messenger::cli`), for a build tree where the app is not installed.

fn main() {
    photon_messenger::cli::run(std::env::args().skip(1).collect());
}
