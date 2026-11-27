//! Building exs command lines and running the local exs binary.

use std::{
    env,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

/// What the user asked exs to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Check,
    Run,
    TestFile,
    TestProject,
}

impl Action {
    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "check" | "exs.check" => Some(Self::Check),
            "run" | "exs.run" => Some(Self::Run),
            "test" | "exs.test" => Some(Self::TestFile),
            "test-project" | "exs.testProject" => Some(Self::TestProject),
            _ => None,
        }
    }

    pub fn subcommand(self) -> &'static str {
        match self {
            Self::Check => "check",
            Self::Run => "run",
            Self::TestFile | Self::TestProject => "test",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Check => "Check",
            Self::Run => "Run",
            Self::TestFile => "Test file",
            Self::TestProject => "Test project",
        }
    }
}

/// Quotes one argument for a POSIX shell (sh, bash, zsh).
pub fn shell_quote(argument: &str) -> String {
    let safe = !argument.is_empty()
        && argument
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/._-+=:,@%".contains(&b));
    if safe {
        argument.to_string()
    } else {
        format!("'{}'", argument.replace('\'', r"'\''"))
    }
}

/// Quotes the configured command, keeping a leading `~/` expandable by the shell.
fn quote_command(command: &str) -> String {
    let command = command.trim();
    match command.strip_prefix("~/") {
        Some(rest) => format!("~/{}", shell_quote(rest)),
        None => shell_quote(command),
    }
}

/// The line typed into the server terminal, e.g. `exs test '/srv/app/a b.exs'`.
pub fn server_command_line(command: &str, action: Action, target: &str) -> String {
    format!(
        "{} {} {}",
        quote_command(if command.trim().is_empty() { "exs" } else { command }),
        action.subcommand(),
        shell_quote(target)
    )
}

/// Locates the local exs binary. A configured path is used as given; a bare
/// command is searched in PATH and the usual install locations, because GUI
/// apps on macOS start with a minimal PATH that lacks ~/.cargo/bin.
pub fn resolve_local_command(configured: &str) -> Result<PathBuf, String> {
    let configured = configured.trim();
    let configured = if configured.is_empty() { "exs" } else { configured };
    let home = env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .map(PathBuf::from);

    let expanded = match (configured.strip_prefix("~/"), &home) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(configured),
    };
    if expanded.components().count() > 1 || expanded.is_absolute() {
        return if expanded.is_file() {
            Ok(expanded)
        } else {
            Err(format!("exs was not found at {}", expanded.display()))
        };
    }

    let names: Vec<String> = if cfg!(windows) && !configured.to_ascii_lowercase().ends_with(".exe") {
        vec![format!("{configured}.exe"), configured.to_string()]
    } else {
        vec![configured.to_string()]
    };
    let mut directories: Vec<PathBuf> = env::var_os("PATH")
        .map(|path| env::split_paths(&path).collect())
        .unwrap_or_default();
    if let Some(home) = &home {
        directories.push(home.join(".cargo").join("bin"));
    }
    directories.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));

    directories
        .iter()
        .flat_map(|directory| names.iter().map(move |name| directory.join(name)))
        .find(|candidate| candidate.is_file())
        .ok_or_else(|| {
            "exs was not found on this computer. Install it with `cargo install exs-cli` \
             or set the local command in the plugin settings."
                .to_string()
        })
}

pub struct LocalOutcome {
    pub success: bool,
    pub exit_code: Option<i32>,
    pub output: String,
    pub timed_out: bool,
}

/// Runs `exs <subcommand> <file>` locally with a time limit, collecting stdout and stderr.
pub fn run_local(exs: &Path, action: Action, file: &Path, limit: Duration) -> Result<LocalOutcome, String> {
    let mut child = Command::new(exs)
        .arg(action.subcommand())
        .arg(file)
        .current_dir(file.parent().unwrap_or(Path::new(".")))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("Could not start {}: {error}", exs.display()))?;

    // exs prints results to stdout and failures to stderr; collect both into
    // one buffer as the chunks arrive so the report keeps its order.
    let combined = Arc::new(Mutex::new(Vec::new()));
    let readers = [
        collect(child.stdout.take().expect("piped stdout"), combined.clone()),
        collect(child.stderr.take().expect("piped stderr"), combined.clone()),
    ];

    let started = Instant::now();
    let mut timed_out = false;
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break Some(status);
        }
        if started.elapsed() >= limit {
            let _ = child.kill();
            let _ = child.wait();
            timed_out = true;
            break None;
        }
        thread::sleep(Duration::from_millis(50));
    };

    for reader in readers {
        let _ = reader.join();
    }
    let bytes = std::mem::take(&mut *combined.lock().unwrap_or_else(|e| e.into_inner()));
    let output = String::from_utf8_lossy(&bytes).into_owned();
    Ok(LocalOutcome {
        success: status.is_some_and(|s| s.success()),
        exit_code: status.and_then(|s| s.code()),
        output,
        timed_out,
    })
}

fn collect(mut stream: impl Read + Send + 'static, sink: Arc<Mutex<Vec<u8>>>) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut buffer = [0_u8; 4096];
        while let Ok(read) = stream.read(&mut buffer) {
            if read == 0 {
                break;
            }
            sink.lock().unwrap_or_else(|e| e.into_inner()).extend_from_slice(&buffer[..read]);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_only_when_needed() {
        assert_eq!(shell_quote("/srv/app/main.exs"), "/srv/app/main.exs");
        assert_eq!(shell_quote("/srv/my app/a.exs"), "'/srv/my app/a.exs'");
        assert_eq!(shell_quote("it's.exs"), r"'it'\''s.exs'");
        assert_eq!(shell_quote("$(rm -rf ~)"), "'$(rm -rf ~)'");
        assert_eq!(shell_quote(""), "''");
    }

    #[test]
    fn builds_server_command_lines() {
        assert_eq!(
            server_command_line("exs", Action::TestFile, "/srv/a b.exs"),
            "exs test '/srv/a b.exs'"
        );
        assert_eq!(
            server_command_line("~/.cargo/bin/exs", Action::Check, "/srv/x.exs"),
            "~/.cargo/bin/exs check /srv/x.exs"
        );
        assert_eq!(server_command_line("  ", Action::Run, "/x.exs"), "exs run /x.exs");
        assert_eq!(
            server_command_line("exs", Action::TestProject, "/srv/project"),
            "exs test /srv/project"
        );
    }

    #[test]
    fn maps_ui_and_command_ids() {
        assert_eq!(Action::from_id("check"), Some(Action::Check));
        assert_eq!(Action::from_id("exs.testProject"), Some(Action::TestProject));
        assert_eq!(Action::from_id("nope"), None);
    }

    #[test]
    fn reports_missing_local_binary() {
        let error = resolve_local_command("/nonexistent/exs").unwrap_err();
        assert!(error.contains("/nonexistent/exs"));
    }
}
