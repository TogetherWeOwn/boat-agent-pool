use boat_agent_pool::Snapshot;
use std::io::{self, Write};
use std::process::ExitCode;

fn main() -> ExitCode {
    let Ok(snapshot) = serde_json::from_reader::<_, Snapshot>(io::stdin().lock()) else {
        eprintln!("invalid inventory snapshot");
        return ExitCode::FAILURE;
    };

    let mut out = io::stdout().lock();
    if serde_json::to_writer(&mut out, &snapshot.inventory()).is_err() || writeln!(out).is_err() {
        eprintln!("cannot write inventory");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
