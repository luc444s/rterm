//! Thin entry point for the `rterm` binary.

fn main() {
    std::process::exit(rterm::cli::run());
}
