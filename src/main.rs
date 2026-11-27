//! ExS Tools: an OxideTerm process plugin that checks, runs and tests the
//! active `.exs` file of the IDE with the exs command-line tool, either in the
//! terminal of the remote IDE connection or with a local exs installation.

mod exec;
mod protocol;
mod ui;

use std::{
    fs,
    io::{self, BufRead},
    path::PathBuf,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use serde_json::{Value, json};

use exec::Action;
use protocol::Host;
use ui::{RunResult, Settings, State, Tone};

/// Upper bound for one local exs run.
const LOCAL_RUN_LIMIT: Duration = Duration::from_secs(120);

const COMMANDS: [(&str, &str, &str); 5] = [
    ("exs.open", "ExS: Open ExS Tools", "flask-conical"),
    ("exs.check", "ExS: Check current file", "check"),
    ("exs.run", "ExS: Run current file", "play"),
    ("exs.test", "ExS: Test current file", "flask-conical"),
    ("exs.testProject", "ExS: Test project", "list-checks"),
];

#[derive(Clone)]
struct App {
    host: Host,
    state: Arc<Mutex<State>>,
}

impl App {
    fn new(host: Host) -> Self {
        Self { host, state: Arc::new(Mutex::new(State::default())) }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn render(&self) {
        let schema = ui::schema(&self.state());
        self.host.register(
            ui::TAB_REGISTRATION_ID,
            "tab",
            json!({ "tabId": ui::TAB_ID, "schema": schema }),
        );
    }

    fn setting(&self, key: &str) -> Option<Value> {
        self.host
            .call("settings", "get", json!({ "key": key }))
            .ok()
            .filter(|value| !value.is_null())
    }

    fn load_settings(&self) -> Settings {
        let defaults = Settings::default();
        let text = |key: &str, default: &str| {
            self.setting(key)
                .and_then(|v| v.as_str().map(str::trim).map(str::to_string))
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| default.to_string())
        };
        let settings = Settings {
            local: self.setting("runLocation").and_then(|v| v.as_str().map(|s| s == "local")).unwrap_or(defaults.local),
            server_command: text("serverCommand", &defaults.server_command),
            local_command: text("localCommand", &defaults.local_command),
            save_before_run: self
                .setting("saveBeforeRun")
                .and_then(|v| v.as_bool())
                .unwrap_or(defaults.save_before_run),
        };
        self.state().settings = settings.clone();
        settings
    }

    fn activate(&self) {
        self.load_settings();
        self.render();
        for (id, label, icon) in COMMANDS {
            self.host.register(
                &format!("command-{id}"),
                "command",
                json!({ "id": id, "label": label, "icon": icon, "section": "ExS" }),
            );
        }
        self.host.register("exs-tools-activity", "activity-bar-item", json!({ "itemId": "exs-tools" }));
        self.host.message(json!({ "type": "runtimeReady" }));
    }

    fn open_tab(&self) {
        self.host.emit("ui", "openTab", json!({ "tabId": ui::TAB_ID }));
    }

    /// Runs one action; called on a worker thread.
    fn perform(&self, action: Action) {
        {
            let mut state = self.state();
            if state.running.is_some() {
                return;
            }
            state.running = Some(action);
        }
        self.render();
        let result = self.execute(action);
        let toast = match result.tone {
            Tone::Error => Some("error"),
            Tone::Success => Some("success"),
            Tone::Info => None,
        };
        if let Some(variant) = toast {
            self.host.emit(
                "ui",
                "showToast",
                json!({ "title": format!("ExS {}", action.label()), "description": result.status, "variant": variant }),
            );
        }
        {
            let mut state = self.state();
            state.running = None;
            state.last = Some(result);
        }
        self.render();
    }

    fn execute(&self, action: Action) -> RunResult {
        match self.try_execute(action) {
            Ok(result) => result,
            Err(message) => RunResult {
                tone: Tone::Error,
                status: format!("{} failed", action.label()),
                detail: message,
                command: None,
                output: None,
            },
        }
    }

    fn try_execute(&self, action: Action) -> Result<RunResult, String> {
        let settings = self.load_settings();
        let project = self
            .host
            .call("ide", "getProject", json!({}))
            .map_err(|e| format!("Could not read the IDE project: {e}"))?;
        let node_id = project
            .get("nodeId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .ok_or("Open a remote project in IDE mode first. ExS Tools works with files of an SSH connection.")?
            .to_string();
        let root = project.get("rootPath").and_then(Value::as_str).unwrap_or_default().to_string();
        let project_name = project.get("name").and_then(Value::as_str).unwrap_or("project").to_string();

        let target = if action == Action::TestProject {
            if root.is_empty() {
                return Err("The IDE project has no root path.".into());
            }
            root.clone()
        } else {
            let file = self.active_exs_file()?;
            if file.dirty && settings.save_before_run {
                self.save_active_file()?;
            }
            file.path
        };

        if settings.local {
            if action == Action::TestProject {
                return Err("Testing a whole project needs the remote server mode, because the local mode only downloads the active file.".into());
            }
            self.run_locally(action, &node_id, &target, &settings)
        } else {
            self.run_on_server(action, &node_id, &project_name, &target, &settings)
        }
    }

    fn active_exs_file(&self) -> Result<ActiveFile, String> {
        let file = self
            .host
            .call("ide", "getActiveFile", json!({}))
            .map_err(|e| format!("Could not read the active IDE file: {e}"))?;
        let path = file
            .get("path")
            .and_then(Value::as_str)
            .filter(|p| !p.is_empty())
            .ok_or("No file is open in the IDE.")?;
        if !path.to_ascii_lowercase().ends_with(".exs") {
            return Err(format!("The active file `{path}` is not an .exs file."));
        }
        Ok(ActiveFile {
            path: path.to_string(),
            dirty: file.get("isDirty").and_then(Value::as_bool).unwrap_or(false),
        })
    }

    /// Saves the active file and waits until the IDE reports it as saved.
    fn save_active_file(&self) -> Result<(), String> {
        self.host
            .call_with_timeout("ide", "saveActive", json!({}), Duration::from_secs(5))
            .map_err(|e| format!("Could not save the active file: {e}"))?;
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if !self.active_exs_file()?.dirty {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(200));
        }
        Err("The active file has unsaved changes that could not be saved in time. Save it and try again.".into())
    }

    fn run_on_server(
        &self,
        action: Action,
        node_id: &str,
        project_name: &str,
        target: &str,
        settings: &Settings,
    ) -> Result<RunResult, String> {
        let line = exec::server_command_line(&settings.server_command, action, target);
        let sent = self
            .host
            .call("terminal", "writeToNode", json!({ "nodeId": node_id, "text": format!("{line}\n") }))
            .map_err(|e| format!("Could not write to the terminal: {e}"))?;
        if sent.as_bool() != Some(true) {
            return Err(format!(
                "No terminal is open for **{project_name}**. Open a terminal for this connection and try again."
            ));
        }
        Ok(RunResult {
            tone: Tone::Info,
            status: format!("{} sent to the terminal", action.label()),
            detail: format!("The command runs in the terminal of **{project_name}**; its output appears there."),
            command: Some(line),
            output: None,
        })
    }

    fn run_locally(
        &self,
        action: Action,
        node_id: &str,
        remote_path: &str,
        settings: &Settings,
    ) -> Result<RunResult, String> {
        let exs = exec::resolve_local_command(&settings.local_command)?;
        let content = self
            .host
            .call("sftp", "readFile", json!({ "nodeId": node_id, "path": remote_path }))
            .map_err(|e| format!("Could not download `{remote_path}`: {e}"))?;
        let content = content.as_str().ok_or("The file content is not text.")?;

        let file_name = remote_path.rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or("script.exs");
        let directory = local_work_dir()?;
        let local_file = directory.join(file_name);
        fs::write(&local_file, content).map_err(|e| format!("Could not write a local copy: {e}"))?;

        let outcome = exec::run_local(&exs, action, &local_file, LOCAL_RUN_LIMIT);
        let _ = fs::remove_dir_all(&directory);
        let mut outcome = outcome?;
        // Report the server path the user knows instead of the temporary copy.
        outcome.output = outcome.output.replace(&local_file.display().to_string(), remote_path);

        let command = format!(
            "{} {} {}",
            exec::shell_quote(&exs.display().to_string()),
            action.subcommand(),
            exec::shell_quote(file_name)
        );
        let (tone, status) = if outcome.timed_out {
            (Tone::Error, format!("{} stopped after {} seconds", action.label(), LOCAL_RUN_LIMIT.as_secs()))
        } else if outcome.success {
            (Tone::Success, format!("{} passed", action.label()))
        } else {
            let code = outcome.exit_code.map(|c| format!(" (exit code {c})")).unwrap_or_default();
            (Tone::Error, format!("{} failed{code}", action.label()))
        };
        Ok(RunResult {
            tone,
            status,
            detail: format!("Ran locally on a copy of `{remote_path}`."),
            command: Some(command),
            output: Some(outcome.output),
        })
    }
}

struct ActiveFile {
    path: String,
    dirty: bool,
}

/// A fresh private directory for one local run.
fn local_work_dir() -> Result<PathBuf, String> {
    let base = std::env::temp_dir().join("oxideterm-exs-tools");
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let directory = base.join(format!("{}-{nanos}", std::process::id()));
    fs::create_dir_all(&directory).map_err(|e| format!("Could not create a temporary directory: {e}"))?;
    Ok(directory)
}

fn handle_request(app: &App, payload: &Value) {
    let request_id = payload.get("requestId").and_then(Value::as_str).unwrap_or_default().to_string();
    let kind = payload.get("kind").cloned().unwrap_or(Value::Null);
    let host = &app.host;
    match kind.get("type").and_then(Value::as_str) {
        Some("activate") => {
            app.activate();
            host.respond_ok(&request_id, json!({ "activated": true }));
        }
        Some("dispatchCommand") => {
            let command = kind.get("command").and_then(Value::as_str).unwrap_or_default();
            if command == "exs.open" {
                app.open_tab();
                host.respond_ok(&request_id, json!({ "opened": true }));
            } else if let Some(action) = Action::from_id(command) {
                host.respond_ok(&request_id, json!({ "started": true }));
                app.open_tab();
                app.perform(action);
            } else {
                host.respond_error(&request_id, "unsupported_command", "Unsupported command");
            }
        }
        Some("sendEvent") => {
            let event = kind.get("event").cloned().unwrap_or(Value::Null);
            host.respond_ok(&request_id, json!({ "handled": true }));
            let is_click = event.get("name").and_then(Value::as_str) == Some("ui.event")
                && event.pointer("/payload/type").and_then(Value::as_str) == Some("click");
            if let Some(action) = is_click
                .then(|| event.pointer("/payload/controlId").and_then(Value::as_str))
                .flatten()
                .and_then(Action::from_id)
            {
                app.perform(action);
            }
        }
        Some("health") => host.respond_ok(&request_id, json!({ "ok": true })),
        Some("deactivate") | Some("kill") => {
            host.respond_ok(&request_id, json!({ "stopped": true }));
            std::process::exit(0);
        }
        Some("cancelRequest") => host.respond_ok(&request_id, json!({ "cancelled": false })),
        _ => host.respond_error(&request_id, "unsupported_request", "Unsupported request"),
    }
}

fn main() {
    let app = App::new(Host::stdout());
    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let Ok(envelope) = serde_json::from_str::<Value>(&line) else {
            eprintln!("exs-tools: ignoring a malformed frame");
            continue;
        };
        let payload = envelope.get("payload").cloned().unwrap_or(Value::Null);
        if app.host.route_response(&payload) {
            continue;
        }
        if payload.get("kind").is_none() {
            continue;
        }
        // Each request gets its own thread so host-call responses keep flowing.
        let worker = app.clone();
        thread::spawn(move || handle_request(&worker, &payload));
    }
}
