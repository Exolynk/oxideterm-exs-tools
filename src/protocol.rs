//! OxideTerm plugin protocol v1 over stdio: one JSON frame per line.
//!
//! stdout carries only protocol frames; diagnostics go to stderr. The main
//! thread reads stdin and routes host-call responses to the thread waiting for
//! them, so request handlers can call the host without blocking the reader.

use std::{
    collections::HashMap,
    io::{self, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Sender},
    },
    time::Duration,
};

use serde_json::{Value, json};

pub const PLUGIN_ID: &str = "com.exolynk.exs-tools";

/// How long a returnable host call may take before the plugin gives up.
const HOST_CALL_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone)]
pub struct Host {
    inner: Arc<HostInner>,
}

struct HostInner {
    out: Mutex<Box<dyn Write + Send>>,
    pending: Mutex<HashMap<String, Sender<Result<Value, String>>>>,
    next_id: AtomicU64,
}

impl Host {
    pub fn new(out: Box<dyn Write + Send>) -> Self {
        Self {
            inner: Arc::new(HostInner {
                out: Mutex::new(out),
                pending: Mutex::new(HashMap::new()),
                next_id: AtomicU64::new(1),
            }),
        }
    }

    pub fn stdout() -> Self {
        Self::new(Box::new(io::stdout()))
    }

    fn write_frame(&self, request_id: Option<&str>, payload: Value) {
        let frame = json!({
            "protocolVersion": 1,
            "requestId": request_id,
            "payload": payload,
        });
        let mut out = self.inner.out.lock().unwrap_or_else(|e| e.into_inner());
        // A closed stdout means the host is gone; the reader loop ends soon after.
        let _ = writeln!(out, "{frame}");
        let _ = out.flush();
    }

    /// Sends an outbound message such as `registerContribution` or `runtimeReady`.
    pub fn message(&self, payload: Value) {
        self.write_frame(None, payload);
    }

    pub fn respond_ok(&self, request_id: &str, value: Value) {
        self.write_frame(
            Some(request_id),
            json!({ "requestId": request_id, "result": { "status": "ok", "value": value } }),
        );
    }

    pub fn respond_error(&self, request_id: &str, code: &str, message: &str) {
        self.write_frame(
            Some(request_id),
            json!({
                "requestId": request_id,
                "result": {
                    "status": "error",
                    "error": { "code": code, "message": message, "recoverable": true }
                }
            }),
        );
    }

    fn next_request_id(&self) -> String {
        format!("exs-tools-{}", self.inner.next_id.fetch_add(1, Ordering::Relaxed))
    }

    /// One-way host effect (e.g. `ui.openTab`, `ui.showToast`); no response is awaited.
    pub fn emit(&self, namespace: &str, method: &str, args: Value) {
        let request_id = self.next_request_id();
        self.message(json!({
            "type": "callHostApi",
            "requestId": request_id,
            "namespace": namespace,
            "method": method,
            "args": args,
        }));
    }

    /// Returnable host call; blocks the calling worker thread until the host answers.
    pub fn call(&self, namespace: &str, method: &str, args: Value) -> Result<Value, String> {
        self.call_with_timeout(namespace, method, args, HOST_CALL_TIMEOUT)
    }

    pub fn call_with_timeout(
        &self,
        namespace: &str,
        method: &str,
        args: Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        let request_id = self.next_request_id();
        let (sender, receiver) = mpsc::channel();
        self.inner
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(request_id.clone(), sender);
        self.message(json!({
            "type": "callHostApi",
            "requestId": request_id,
            "namespace": namespace,
            "method": method,
            "args": args,
        }));
        let result = receiver
            .recv_timeout(timeout)
            .unwrap_or_else(|_| Err(format!("{namespace}.{method} did not answer in time")));
        self.inner
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&request_id);
        result
    }

    /// Delivers a host-call response to its waiting thread. Returns false when
    /// the payload is not a response to one of our calls.
    pub fn route_response(&self, payload: &Value) -> bool {
        let (Some(request_id), Some(result)) = (
            payload.get("requestId").and_then(Value::as_str),
            payload.get("result"),
        ) else {
            return false;
        };
        let Some(sender) = self
            .inner
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(request_id)
        else {
            // A late answer to a timed-out call, or a stray result: ignore it.
            return true;
        };
        let outcome = if result.get("status").and_then(Value::as_str) == Some("ok") {
            Ok(result.get("value").cloned().unwrap_or(Value::Null))
        } else {
            Err(result
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("Host API call failed")
                .to_string())
        };
        let _ = sender.send(outcome);
        true
    }

    /// Registers or replaces a runtime contribution owned by this plugin.
    pub fn register(&self, registration_id: &str, kind: &str, metadata: Value) {
        self.message(json!({
            "type": "registerContribution",
            "registration": {
                "registrationId": registration_id,
                "pluginId": PLUGIN_ID,
                "kind": kind,
                "metadata": metadata,
            }
        }));
    }
}
