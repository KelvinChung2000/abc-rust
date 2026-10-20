pub mod abc_compat;
pub mod command;
pub mod session;

use std::io::Write;
use std::path::PathBuf;

use thiserror::Error;

pub use abc_compat::{ScriptError, parse_abc_script};
pub use command::Command;
pub use session::{Session, SessionError};

#[derive(Error, Debug)]
pub enum RunError {
    #[error(transparent)]
    Script(#[from] ScriptError),
    #[error("{error}{}", unremoved_suffix(.unremoved))]
    Command {
        error: SessionError,
        /// Written files that could not be deleted after the failure.
        unremoved: Vec<(PathBuf, std::io::Error)>,
    },
}

fn unremoved_suffix(unremoved: &[(PathBuf, std::io::Error)]) -> String {
    unremoved
        .iter()
        .map(|(path, e)| format!("; also cannot remove {}: {e}", path.display()))
        .collect()
}

/// Parses the whole script, then runs it. On a failing command every file the run wrote is
/// deleted, because Yosys reintegrates a stale `output.aig` after only a warning.
pub fn run_script(text: &str, out: &mut dyn Write) -> Result<(), RunError> {
    let commands = parse_abc_script(text)?;
    let mut session = Session::new();
    for command in &commands {
        if let Err(error) = session.run(command, out) {
            let unremoved = session
                .written_files()
                .iter()
                .filter_map(|path| std::fs::remove_file(path).err().map(|e| (path.clone(), e)))
                .collect();
            return Err(RunError::Command { error, unremoved });
        }
    }
    Ok(())
}
