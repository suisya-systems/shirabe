use std::process::ExitCode;

use shirabe::{Pace, Provider};

fn main() -> ExitCode {
    // SAFETY: nothing was done before, and a new `Provider` has nothing open.
    unsafe { shirabe::main(Provider::new(), || Pace::REAL) }
}
