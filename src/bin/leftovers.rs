//! The `leftovers` helper: prints the usage JSON (see src/lib.rs) for the Plasma widget.

fn main() {
    let skip = leftovers::skipped(&std::env::args().collect::<Vec<_>>());
    println!("{}", leftovers::report(&skip));
}
