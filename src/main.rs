//! `abc-rust -s -f <script>`, the invocation Yosys `abc9 -exe` uses for ABC.

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use abc_rust::script::run_script;
use clap::Parser;

#[derive(Parser, Debug)]
#[command(
    name = "abc-rust",
    about = "Drop-in for the ABC LUT-mapping path of Yosys abc9"
)]
struct Cli {
    /// Accepted and ignored; ABC uses it to skip its resource file.
    #[arg(short = 's')]
    skip_resource_file: bool,
    /// Script in ABC syntax to execute.
    #[arg(short = 'f', value_name = "SCRIPT")]
    script: PathBuf,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let text = match std::fs::read_to_string(&cli.script) {
        Ok(text) => text,
        Err(e) => {
            eprintln!("Error: cannot read script {}: {e}", cli.script.display());
            return ExitCode::FAILURE;
        }
    };
    let mut stdout = std::io::stdout().lock();
    match run_script(&text, &mut stdout) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            // Earlier command output goes out before the error so the log reads in order.
            if let Err(flush) = stdout.flush() {
                eprintln!("Error: cannot flush stdout: {flush}");
            }
            eprintln!("Error: {e}");
            ExitCode::FAILURE
        }
    }
}
