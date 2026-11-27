//! Drives the real plugin binary through a simulated OxideTerm host.

use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::Duration,
};

use serde_json::{Value, json};

struct FakeHost {
    child: Child,
    stdin: ChildStdin,
    frames: Receiver<Value>,
    /// Answers for returnable host calls, by "namespace.method".
    answer: Box<dyn Fn(&str, &Value) -> Result<Value, String>>,
    /// Every host call the plugin made: (namespace.method, args).
    calls: Vec<(String, Value)>,
    /// Every outbound non-call message, e.g. registrations.
    messages: Vec<Value>,
}

impl FakeHost {
    fn start(answer: impl Fn(&str, &Value) -> Result<Value, String> + 'static) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_exs-tools"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("start plugin");
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (sender, frames) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                let frame: Value = serde_json::from_str(&line).expect("plugin wrote a non-JSON stdout line");
                assert_eq!(frame["protocolVersion"], 1);
                if sender.send(frame).is_err() {
                    break;
                }
            }
        });
        Self { child, stdin, frames, answer: Box::new(answer), calls: Vec::new(), messages: Vec::new() }
    }

    fn send(&mut self, payload: Value) {
        let request_id = payload.get("requestId").cloned().unwrap_or(Value::Null);
        let frame = json!({ "protocolVersion": 1, "requestId": request_id, "payload": payload });
        writeln!(self.stdin, "{frame}").unwrap();
        self.stdin.flush().unwrap();
    }

    fn request(&mut self, request_id: &str, kind: Value) {
        self.send(json!({ "requestId": request_id, "kind": kind }));
    }

    /// Processes frames until `done` returns true, answering host calls on the way.
    fn pump_until(&mut self, mut done: impl FnMut(&FakeHost, &Value) -> bool) -> Value {
        loop {
            let frame = self.frames.recv_timeout(Duration::from_secs(20)).expect("plugin stopped answering");
            let payload = frame["payload"].clone();
            if payload["type"] == "callHostApi" {
                let name = format!("{}.{}", payload["namespace"].as_str().unwrap(), payload["method"].as_str().unwrap());
                self.calls.push((name.clone(), payload["args"].clone()));
                let request_id = payload["requestId"].as_str().unwrap().to_string();
                let one_way = matches!(name.as_str(), "ui.openTab" | "ui.showToast");
                if !one_way {
                    let result = match (self.answer)(&name, &payload["args"]) {
                        Ok(value) => json!({ "status": "ok", "value": value }),
                        Err(message) => json!({ "status": "error", "error": { "kind": "runtime", "code": "test", "message": message } }),
                    };
                    self.send(json!({ "requestId": request_id, "result": result }));
                }
            } else if payload.get("result").is_none() {
                self.messages.push(payload.clone());
            }
            if done(self, &payload) {
                return payload;
            }
        }
    }

    fn response_to(&mut self, request_id: &str) -> Value {
        let id = request_id.to_string();
        self.pump_until(move |_, p| p["requestId"] == id.as_str() && p.get("result").is_some())
    }

    fn activate(&mut self) {
        self.request("activate-1", json!({ "type": "activate", "manifest": {}, "permissions": { "capabilities": [], "allowedHostApis": [] } }));
        let response = self.response_to("activate-1");
        assert_eq!(response["result"]["status"], "ok", "{response}");
    }

    fn click(&mut self, control: &str) {
        self.request(
            &format!("event-{control}"),
            json!({ "type": "sendEvent", "event": { "name": "ui.event", "payload": { "type": "click", "controlId": control } } }),
        );
    }

    /// The last registered tab schema whose result section is no longer running.
    fn wait_for_result(&mut self) -> Value {
        let payload = self.pump_until(|_, p| {
            p["type"] == "registerContribution"
                && p["registration"]["kind"] == "tab"
                && p.pointer("/registration/metadata/schema/sections/1/controls/0/kind") == Some(&json!("statusBadge"))
                && p.pointer("/registration/metadata/schema/sections/0/controls/1/children/0/disabled") == Some(&json!(false))
        });
        payload["registration"]["metadata"]["schema"]["sections"][1]["controls"].clone()
    }

    fn calls_to(&self, name: &str) -> Vec<Value> {
        self.calls.iter().filter(|(n, _)| n == name).map(|(_, a)| a.clone()).collect()
    }
}

impl Drop for FakeHost {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn project() -> Value {
    json!({ "nodeId": "node-7", "rootPath": "/srv/my project", "name": "ai-mini", "isGitRepo": false, "gitBranch": null })
}

fn active_file(path: &str, dirty: bool) -> Value {
    json!({ "path": path, "name": "x", "language": "Plugin(\"exs\")", "isDirty": dirty, "isActive": true, "isPinned": false })
}

#[test]
fn activation_registers_tab_commands_and_activity_item() {
    let mut host = FakeHost::start(|name, _| match name {
        "settings.get" => Ok(Value::Null),
        _ => Err(format!("unexpected {name}")),
    });
    host.activate();
    let kinds: Vec<String> = host
        .messages
        .iter()
        .filter(|m| m["type"] == "registerContribution")
        .map(|m| m["registration"]["kind"].as_str().unwrap().to_string())
        .collect();
    assert!(kinds.contains(&"tab".to_string()));
    assert!(kinds.contains(&"activity-bar-item".to_string()));
    assert_eq!(kinds.iter().filter(|k| *k == "command").count(), 5);
    assert!(host.messages.iter().any(|m| m["type"] == "runtimeReady"));
    assert!(host.messages.iter().all(|m| m["type"] != "registerContribution" || m["registration"]["pluginId"] == "com.exolynk.exs-tools"));

    host.request("health-1", json!({ "type": "health" }));
    assert_eq!(host.response_to("health-1")["result"]["value"]["ok"], true);
}

#[test]
fn server_mode_writes_a_quoted_command_to_the_connection_terminal() {
    let mut host = FakeHost::start(|name, args| match name {
        "settings.get" => Ok(match args["key"].as_str().unwrap() {
            "serverCommand" => json!("~/.cargo/bin/exs"),
            _ => Value::Null,
        }),
        "ide.getProject" => Ok(project()),
        "ide.getActiveFile" => Ok(active_file("/srv/my project/main.exs", false)),
        "terminal.writeToNode" => Ok(json!(true)),
        _ => Err(format!("unexpected {name}")),
    });
    host.activate();
    host.click("test");
    let result = host.wait_for_result();
    assert_eq!(result[0]["tone"], "info", "{result}");
    let writes = host.calls_to("terminal.writeToNode");
    assert_eq!(writes, vec![json!({ "nodeId": "node-7", "text": "~/.cargo/bin/exs test '/srv/my project/main.exs'\n" })]);

    host.click("test-project");
    host.wait_for_result();
    assert_eq!(host.calls_to("terminal.writeToNode")[1]["text"], "~/.cargo/bin/exs test '/srv/my project'\n");
}

#[test]
fn saves_a_dirty_file_before_running() {
    let saved = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = saved.clone();
    let mut host = FakeHost::start(move |name, _| match name {
        "settings.get" => Ok(Value::Null),
        "ide.getProject" => Ok(project()),
        "ide.getActiveFile" => Ok(active_file("/srv/a.exs", !flag.load(std::sync::atomic::Ordering::SeqCst))),
        "ide.saveActive" => {
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(json!({ "queued": true }))
        }
        "terminal.writeToNode" => Ok(json!(true)),
        _ => Err(format!("unexpected {name}")),
    });
    host.activate();
    host.click("check");
    host.wait_for_result();
    let order: Vec<&str> = host.calls.iter().map(|(n, _)| n.as_str()).filter(|n| *n == "ide.saveActive" || *n == "terminal.writeToNode").collect();
    assert_eq!(order, vec!["ide.saveActive", "terminal.writeToNode"]);
}

#[test]
fn explains_missing_terminal_and_non_exs_files() {
    let mut host = FakeHost::start(|name, _| match name {
        "settings.get" => Ok(Value::Null),
        "ide.getProject" => Ok(project()),
        "ide.getActiveFile" => Ok(active_file("/srv/a.exs", false)),
        "terminal.writeToNode" => Ok(json!(false)),
        _ => Err(format!("unexpected {name}")),
    });
    host.activate();
    host.click("run");
    let result = host.wait_for_result();
    assert_eq!(result[0]["tone"], "error");
    assert!(result[1]["text"].as_str().unwrap().contains("No terminal is open"), "{result}");

    let mut host = FakeHost::start(|name, _| match name {
        "settings.get" => Ok(Value::Null),
        "ide.getProject" => Ok(project()),
        "ide.getActiveFile" => Ok(active_file("/srv/readme.md", false)),
        _ => Err(format!("unexpected {name}")),
    });
    host.activate();
    host.click("test");
    let result = host.wait_for_result();
    assert!(result[1]["text"].as_str().unwrap().contains("not an .exs file"), "{result}");
    assert!(host.calls_to("terminal.writeToNode").is_empty());
}

#[test]
fn command_palette_dispatch_runs_the_action() {
    let mut host = FakeHost::start(|name, _| match name {
        "settings.get" => Ok(Value::Null),
        "ide.getProject" => Ok(project()),
        "ide.getActiveFile" => Ok(active_file("/srv/a.exs", false)),
        "terminal.writeToNode" => Ok(json!(true)),
        _ => Err(format!("unexpected {name}")),
    });
    host.activate();
    host.request("cmd-1", json!({ "type": "dispatchCommand", "command": "exs.check" }));
    host.wait_for_result();
    assert_eq!(host.calls_to("terminal.writeToNode")[0]["text"], "exs check /srv/a.exs\n");
    assert!(!host.calls_to("ui.openTab").is_empty());
}

/// Uses a real local exs when EXS_TOOLS_TEST_EXS points to one.
#[test]
fn local_mode_runs_exs_on_a_downloaded_copy() {
    let Ok(exs) = std::env::var("EXS_TOOLS_TEST_EXS") else {
        eprintln!("skipped: set EXS_TOOLS_TEST_EXS to a local exs binary");
        return;
    };
    let script = "fn add(a: Int, b: Int) -> Int {\n    ret a + b;\n}\n\ntest \"adds\" {\n    assert_eq(add(1, 2), 3);\n}\n\ntest \"fails\" {\n    assert_eq(add(1, 1), 3);\n}\n";
    let mut host = FakeHost::start(move |name, args| match name {
        "settings.get" => Ok(match args["key"].as_str().unwrap() {
            "runLocation" => json!("local"),
            "localCommand" => json!(exs.clone()),
            _ => Value::Null,
        }),
        "ide.getProject" => Ok(project()),
        "ide.getActiveFile" => Ok(active_file("/srv/my project/calc.exs", false)),
        "sftp.readFile" => {
            assert_eq!(args["path"], "/srv/my project/calc.exs");
            assert_eq!(args["nodeId"], "node-7");
            Ok(json!(script))
        }
        _ => Err(format!("unexpected {name}")),
    });
    host.activate();
    host.click("test");
    let result = host.wait_for_result();
    eprintln!("{}", serde_json::to_string_pretty(&result).unwrap());
    let output = result.as_array().unwrap().last().unwrap()["text"].as_str().unwrap().to_string();
    assert_eq!(result[0]["tone"], "error", "one of the two tests must fail: {output}");
    assert!(output.contains("fails"), "{output}");
    assert!(host.calls_to("terminal.writeToNode").is_empty());
}
