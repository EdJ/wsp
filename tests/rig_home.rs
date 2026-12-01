//! wsp-1060: a test rig's `wsp` has a home of its own, so it cannot read the
//! caller's hub login or write to their hub (`wsp_testkit::command`).

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

const WSP: &str = env!("CARGO_BIN_EXE_wsp");

/// The caller is played by a planted home named in this process's environment,
/// as a developer's shell or seat names theirs; the real one is never touched.
#[test]
fn a_rig_wsp_does_not_see_the_callers_hub_login() {
    let dir = std::env::temp_dir().join(format!("wsp-rig-home-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let caller = dir.join("caller");
    let hubs = caller.join(".config/wsp/hubs.json");
    std::fs::create_dir_all(hubs.parent().unwrap()).unwrap();
    std::fs::write(&hubs, r#"{"url":"tls://planted.invalid:1","token":"t","user":"planted","at":"2026-11-23T00:00:00Z"}"#).unwrap();
    std::fs::set_permissions(&hubs, std::fs::Permissions::from_mode(0o600)).unwrap();
    for var in ["HOME", "WSP_HUB_HOME"] {
        std::env::set_var(var, &caller);
    }
    std::env::set_var("XDG_CONFIG_HOME", caller.join(".config"));

    let status = |home: &Path| {
        let out = wsp_testkit::command(WSP, home)
            .args(["hub", "status"])
            .env("WSP_HOME", dir.join("store"))
            .env("WSP_STATE", dir.join("state"))
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr)
    };
    let theirs = status(&caller);
    assert!(theirs.contains("planted.invalid"), "the planted login is not one wsp reads, so this shows nothing: {theirs}");
    let rigs = status(&dir.join("rig"));
    assert!(!rigs.contains("planted"), "a rig's wsp read the caller's login: {rigs}");
    let _ = std::fs::remove_dir_all(&dir);
}

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            sources(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

#[test]
fn no_rig_in_tests_starts_wsp_but_through_the_testkit() {
    let mut files = Vec::new();
    sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests"), &mut files);
    let mut found = Vec::new();
    for file in files.iter().filter(|f| !f.ends_with("rig_home.rs")) {
        let text = std::fs::read_to_string(file).unwrap();
        for (n, line) in text.lines().enumerate() {
            let bare = line.split("Command::new(").skip(1).any(|a| {
                let program = a.split(')').next().unwrap_or(a);
                program.contains("WSP") || program.contains("CARGO_BIN_EXE_wsp")
            });
            if bare {
                found.push(format!("{}:{}: {}", file.display(), n + 1, line.trim()));
            }
        }
    }
    assert!(found.is_empty(), "start these with wsp_testkit::command, which gives them a home of their own:\n{}", found.join("\n"));
}
