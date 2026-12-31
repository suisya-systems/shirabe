use std::process::ExitCode;

use shirabe::{Pace, Provider};

fn main() -> ExitCode {
    shirabe::main(Provider::new(), || Pace::REAL)
}
