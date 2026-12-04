use std::process::ExitCode;

fn main() -> ExitCode {
    if let Err(err) = dmg_core::platform::run() {
        eprintln!("error: {err}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
