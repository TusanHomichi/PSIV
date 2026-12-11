//! Prints the E3 scenario matrix as the markdown table kept in `DESIGN.md`.
//!
//! `cargo run -p reborn-kit --example resolver_matrix`

#[path = "../tests/support/matrix.rs"]
mod matrix;

fn main() {
    print!("{}", matrix::table());
}
