//! The real device process, with requests that never look for a mouse.

use std::process::Command;
use std::sync::mpsc;
use std::time::Duration;

use mx4_linux::device_process::{DeviceMessage, DeviceProcess};
use serde_json::json;

#[test]
fn it_answers_restarts_and_ends_when_told() {
    let command = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_mx4-linux"));
        command.arg("device");
        command
    };
    let (sender, messages) = mpsc::channel();
    let process = DeviceProcess::with_command(command, move |message| {
        let _ = sender.send(message);
    });
    let exited = || {
        let message = messages.recv_timeout(Duration::from_secs(10));
        let detail = String::new();
        assert_eq!(message, Ok(DeviceMessage::Exited { detail }));
    };
    for _ in 0..2 {
        assert_eq!(process.request(json!({"op": "stop"})).unwrap()["ok"], true);
        let error = process.request(json!({"op": "configure"})).unwrap_err();
        assert_eq!(error.to_string(), "Mouse integration is not running.");
        // Refused before the mouse is looked for.
        let id = process.send(json!({"op": "listen"})).unwrap();
        let refused = messages.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(matches!(refused, DeviceMessage::Refused { id: refused, .. } if refused == id));
        process.terminate();
        exited();
    }
    process.request(json!({"op": "stop"})).unwrap();
    process.shutdown();
    exited();
}
