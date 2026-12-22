//! The `leftovers` helper: prints the usage JSON (see src/lib.rs) for the Plasma widget.

fn main() {
    let args: Vec<_> = std::env::args().collect();
    println!("{}", leftovers::report(&leftovers::skipped(&args), args.iter().any(|a| a == "--live")));
}
