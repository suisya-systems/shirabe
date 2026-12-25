use std::process::ExitCode;

use shirabe::{NoLookUp, Pace};

fn main() -> ExitCode {
    shirabe::main(NoLookUp, || Pace::REAL)
}
