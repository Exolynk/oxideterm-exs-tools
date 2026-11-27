//! Declarative tab schema rendered by OxideTerm (no HTML/CSS).

use serde_json::{Value, json};

use crate::exec::Action;

pub const TAB_ID: &str = "exs-tools";
pub const TAB_REGISTRATION_ID: &str = "exs-tools-tab";

/// Largest output shown in the tab; longer local output is cut at the end.
pub const MAX_OUTPUT_CHARS: usize = 60_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Info,
    Success,
    Error,
}

impl Tone {
    fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Success => "success",
            Self::Error => "error",
        }
    }
}

#[derive(Clone, Debug)]
pub struct RunResult {
    pub tone: Tone,
    pub status: String,
    pub detail: String,
    pub command: Option<String>,
    pub output: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Settings {
    pub local: bool,
    pub server_command: String,
    pub local_command: String,
    pub save_before_run: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            local: false,
            server_command: "exs".into(),
            local_command: "exs".into(),
            save_before_run: true,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct State {
    pub settings: Settings,
    pub running: Option<Action>,
    pub last: Option<RunResult>,
}

fn button(action: Action, id: &str, icon: &str, state: &State, enabled: bool) -> Value {
    json!({
        "kind": "button",
        "id": id,
        "label": action.label(),
        "icon": icon,
        "variant": if action == Action::TestFile { "default" } else { "secondary" },
        "size": "small",
        "disabled": state.running.is_some() || !enabled,
        "loading": state.running == Some(action),
    })
}

pub fn truncate_output(output: &str) -> String {
    if output.chars().count() <= MAX_OUTPUT_CHARS {
        return output.to_string();
    }
    let kept: String = output.chars().take(MAX_OUTPUT_CHARS).collect();
    format!("{kept}\n… output truncated …")
}

pub fn schema(state: &State) -> Value {
    let settings = &state.settings;
    let location = if settings.local {
        format!(
            "**Runs on:** this computer (`{}`). The active file is downloaded first; imports of other `.exs` files are not available.",
            settings.local_command
        )
    } else {
        format!(
            "**Runs on:** the remote server, in the terminal of the IDE connection (`{}`). The output appears in that terminal.",
            settings.server_command
        )
    };

    let mut result_controls = Vec::new();
    match &state.last {
        None => result_controls.push(json!({
            "kind": "emptyState",
            "label": "No run yet",
            "description": "Open an .exs file in IDE mode and choose an action above.",
            "icon": "flask-conical",
        })),
        Some(last) => {
            result_controls.push(json!({
                "kind": "statusBadge",
                "label": last.status,
                "tone": last.tone.as_str(),
            }));
            if !last.detail.is_empty() {
                result_controls.push(json!({ "kind": "markdown", "text": last.detail }));
            }
            if let Some(command) = &last.command {
                result_controls.push(json!({ "kind": "codeBlock", "language": "sh", "text": command }));
            }
            if let Some(output) = &last.output {
                let text = if output.trim().is_empty() { "(no output)".to_string() } else { truncate_output(output) };
                result_controls.push(json!({ "kind": "codeBlock", "text": text }));
            }
        }
    }

    json!({
        "componentVersion": 1,
        "kind": "form",
        "title": "ExS Tools",
        "description": "Check, run and test the active .exs file of the IDE with the exs command-line tool.",
        "sections": [
            {
                "id": "actions",
                "title": "Active IDE file",
                "controls": [
                    { "kind": "markdown", "text": location },
                    {
                        "kind": "actionRow",
                        "gap": "compact",
                        "children": [
                            button(Action::Check, "check", "check", state, true),
                            button(Action::Run, "run", "play", state, true),
                            button(Action::TestFile, "test", "flask-conical", state, true),
                            button(Action::TestProject, "test-project", "list-checks", state, !settings.local),
                        ]
                    }
                ]
            },
            {
                "id": "result",
                "title": "Last result",
                "controls": result_controls
            },
            {
                "id": "setup",
                "title": "Setup",
                "controls": [{
                    "kind": "markdown",
                    "text": "Install the exs command-line tool where it should run:\n\n\
                             - **Remote server:** run `cargo install exs-cli` on the server, open a terminal for the IDE connection, and keep *Run ExS on* at *Remote server*.\n\
                             - **This computer:** run `cargo install exs-cli` locally and set *Run ExS on* to *This computer*.\n\n\
                             Change these options in **Plugin Manager → ExS Tools → Settings**. \
                             ExS: <https://github.com/Exolynk/exs>"
                }]
            }
        ]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disables_project_tests_in_local_mode() {
        let mut state = State::default();
        state.settings.local = true;
        let schema = schema(&state);
        let buttons = schema.pointer("/sections/0/controls/1/children").unwrap();
        let project = buttons.as_array().unwrap().iter().find(|b| b["id"] == "test-project").unwrap();
        assert_eq!(project["disabled"], true);
    }

    #[test]
    fn marks_the_running_action() {
        let state = State { running: Some(Action::Run), ..State::default() };
        let schema = schema(&state);
        let buttons = schema.pointer("/sections/0/controls/1/children").unwrap().as_array().unwrap();
        assert!(buttons.iter().all(|b| b["disabled"] == true));
        assert_eq!(buttons.iter().find(|b| b["id"] == "run").unwrap()["loading"], true);
    }

    #[test]
    fn truncates_long_output() {
        let long = "x".repeat(MAX_OUTPUT_CHARS + 10);
        assert!(truncate_output(&long).ends_with("… output truncated …"));
        assert_eq!(truncate_output("short"), "short");
    }
}
