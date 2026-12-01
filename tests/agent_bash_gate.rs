//! wsp-1091: the agent seat's Bash gate, `wsp agent bash-gate`, as Claude Code
//! runs it: the binary, a `PreToolUse` payload on stdin, its decision on
//! stdout. It answers with no store at all, so it runs before the store is
//! opened and before the agent seat's door, which would judge the hook's own
//! call as the agent's.

use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::{json, Value};

const WSP: &str = env!("CARGO_BIN_EXE_wsp");

fn gate(command: &str) -> (Value, i32) {
    let dir = std::env::temp_dir().join(format!("wsp-bash-gate-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut child = Command::new(WSP)
        .args(["agent", "bash-gate"])
        .current_dir(&dir)
        .env("HOME", &dir)
        .env("WSP_HOME", dir.join("no-store"))
        .env("WSP_STATE", dir.join("no-state"))
        .env("WSP_SEAT_ID", "cpd-1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let payload = json!({ "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": { "command": command } });
    child.stdin.take().unwrap().write_all(payload.to_string().as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    let said = String::from_utf8_lossy(&out.stdout).to_string();
    let v = serde_json::from_str(said.trim())
        .unwrap_or_else(|e| panic!("{e}: {said}{}", String::from_utf8_lossy(&out.stderr)));
    assert!(!dir.join("no-store").exists() && !dir.join("no-state").exists(), "the gate made no store");
    (v, out.status.code().unwrap_or(-1))
}

#[test]
fn the_bash_gate_allows_wsp_and_refuses_an_unquoted_glob_with_no_store() {
    let (v, code) = gate("wsp ls");
    assert_eq!(code, 0);
    assert_eq!(v["hookSpecificOutput"]["hookEventName"], "PreToolUse");
    assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "allow", "{v}");

    let (v, code) = gate("wsp ls /home/p/wsp/*");
    assert_eq!(code, 0);
    assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny", "{v}");
    let why = v["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap();
    assert!(why.contains("glob") && why.contains("quote"), "the agent is told why and what to do: {why}");

    let (v, _) = gate("wsp ls '/home/p/wsp/*'");
    assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "allow", "quoted, it reaches wsp as one word: {v}");
}
