//! The `--json` projections, byte for byte (wsp-305): the record before the
//! code that draws them moves into `crates/view`, and the guard while it does.
//!
//! A `wsp sandbox --fake` store, seeded at one pinned instant (`WSP_TEST_NOW`,
//! read by `util::epoch_secs` under a test build), holds two projects; open,
//! blocked, done, inbox and archived rows with tags, refs, `after`, a caption,
//! legs and a `## Verification`; a running list with two groups; a machine; a
//! claim; and spend ledger lines. Each command below prints, under the same
//! pinned instant, exactly the bytes in `tests/fixtures/view/<name>.json`,
//! once the sandbox's own directory is written `<dir>`.
//!
//! Every live reading is pinned too. The machine's (cores, load, memory,
//! thermal, idle) by `WSP_TEST_MACHINE` (`throttle::pinned`), its name by
//! `HOSTNAME`. No daemon runs, so `wip` reads the files (`WSP_READ=files`), and
//! its seats come from this machine's manager (`WSP_HOST=manager`): a fake one
//! here, on loopback, that answers `hello` and `seats` with a fixed reply.
//!
//! `WSP_VIEW_BLESS=1 cargo test --test view_golden` writes the fixtures from
//! what the commands print now; only for a change that means to move them.
//!
//! The API's view verbs (wsp-307) are held to the same bytes: with `wsp
//! daemon` serving the same store under the same pins on an ephemeral port,
//! `throttle`, `spend` and `show` asked through `wsp-client` and printed as the
//! CLI prints are exactly what `throttle --json`, `spend --json` and `show <id>
//! --json` print, and a `show` of nothing is `not_found` with the CLI's
//! sentence.

mod view_seed;

use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

use view_seed::{fixture, seeded, HOST, NOW, SEAT};

/// What is captured: the fixture's name and the command line.
const CAPTURES: &[(&str, &[&str])] = &[
    ("ls", &["ls", "--json"]),
    ("ls-all", &["ls", "--all", "--json"]),
    ("wip", &["wip", "--json"]),
    ("worklist-ls", &["worklist", "ls", "--json"]),
    ("worklist-show", &["worklist", "show", "list-a", "--json"]),
    ("worklist-show-all", &["worklist", "show", "--all", "--json"]),
    ("machine-ls", &["machine", "ls", "--json"]),
    ("flag-person", &["flag", "--person", "--json"]),
    ("yours", &["yours", "--json"]),
    ("yours-alpha", &["yours", "-p", "alpha", "--json"]),
    ("yours-beta", &["yours", "-p", "beta", "--json"]),
    ("throttle", &["throttle", "--json"]),
    ("spend", &["spend", "--json"]),
    ("show-open", &["show", "alpha-001", "--json"]),
    ("show-archived", &["show", "alpha-003", "--json"]),
];

#[test]
fn every_json_projection_prints_the_recorded_bytes() {
    // The store calls made from here stamp at the same instant the commands do.
    std::env::set_var("WSP_TEST_NOW", NOW);
    std::env::set_var("HOSTNAME", HOST);
    let sb = seeded("");
    let bless = std::env::var_os("WSP_VIEW_BLESS").is_some_and(|v| !v.is_empty() && v != "0");
    let mut moved = Vec::new();
    for (name, args) in CAPTURES {
        let now = sb.capture(args);
        let path = fixture(name);
        if bless {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, &now).unwrap();
            continue;
        }
        let was = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e} (WSP_VIEW_BLESS=1 writes it)", path.display()));
        if was != now {
            moved.push(format!("── wsp {} (tests/fixtures/view/{name}.json) ──\n{now}", args.join(" ")));
        }
    }
    assert!(moved.is_empty(), "the --json output moved from its recording:\n{}", moved.join("\n"));
}

/// wsp-748: `ls --json` and `worklist show --json` read the seat's state from
/// the manager's `seats` reply. With an agent on record for the seat, and
/// `ps`, `lsof` and the renderer stubbed to write down that they ran, neither
/// runs any of them, and the idle seat's row reads `wants you`. The store has a
/// cap, a planned list and a held list with a seat on record, so the queue
/// counts the working agents: the manager's seat takes the one place, and the
/// held list's seat, which the manager does not list, takes none.
#[test]
fn ls_and_worklist_show_json_read_seats_from_the_manager_and_run_no_ps() {
    use std::os::unix::fs::PermissionsExt;

    std::env::set_var("WSP_TEST_NOW", NOW);
    std::env::set_var("HOSTNAME", HOST);
    let sb = seeded("p");
    let record = sb.state.join(wsp_wire::place_compound::SEATS).join(SEAT).join("seat.json");
    let agent = serde_json::json!({ "pid": std::process::id(), "agent": { "kind": "claude", "name": "a", "args": [] } });
    std::fs::write(record, agent.to_string()).unwrap();
    {
        use wsp_store::model::{Group, Worklist, WorklistStatus};
        let store = sb.store();
        for id in ["Held member", "Planned member"] {
            sb.ok(&["add", id, "-p", "alpha"]);
        }
        let list = |id: &str, member: &str, status| {
            let mut w = Worklist::new(id, id);
            w.set_status(status);
            w.set_groups(&[Group { members: vec![member.into()], agent: "claude sonnet high".into(), ..Group::default() }]);
            w
        };
        store.save_worklist(&list("list-h", "alpha-004", WorklistStatus::Held)).unwrap();
        let mut planned = list("list-p", "alpha-005", WorklistStatus::Draft);
        planned.status_raw = "planned".into();
        planned.planned = Some("2026-11-18T10:00:00Z".into());
        store.save_worklist(&planned).unwrap();
        let dir = sb.state.join(wsp_wire::place_compound::SEATS).join("cpd-8");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("seat.json"), agent.to_string()).unwrap();
        store.set_binding("cpd-8", serde_json::json!({ "pane": "cpd-8", "task_id": "alpha-004" }));
        store.set_seat_cap(Some(2)).unwrap();
    }
    let bin = sb.dir.join("stubs");
    let ran = sb.dir.join("ran");
    std::fs::create_dir_all(&bin).unwrap();
    for name in ["ps", "lsof", "compound-reader", "compound-render"] {
        let stub = bin.join(name);
        std::fs::write(&stub, format!("#!/bin/sh\necho {name} \"$@\" >> '{}'\n", ran.display())).unwrap();
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = std::env::join_paths(std::iter::once(bin.clone()).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap()))).unwrap();
    let json = |args: &[&str]| -> Value {
        let o = sb.cmd(args).env("PATH", &path).env("COMPOUND_RENDER", bin.join("compound-reader")).output().unwrap();
        assert!(o.status.success(), "wsp {}: {}", args.join(" "), String::from_utf8_lossy(&o.stderr));
        serde_json::from_slice(&o.stdout).unwrap()
    };
    let rows = json(&["ls", "--json"]);
    let row = rows.as_array().unwrap().iter().find(|r| r["id"] == "beta-003").unwrap();
    assert_eq!(row["stage"]["word"], "wants you", "{row}");
    for args in [&["worklist", "show", "list-a", "--json"][..], &["worklist", "show", "--all", "--json"]] {
        let shown = json(args).to_string();
        assert!(shown.contains("wants you"), "wsp {}: {shown}", args.join(" "));
    }
    // Two places, one taken: the planned list may start. One place: it may not.
    let planned = || {
        let ls = json(&["worklist", "ls", "--json"]);
        json(&["worklist", "show", "list-p", "--json"]);
        json(&["worklist", "show", "--all", "--json"]);
        ls.as_array().unwrap().iter().find(|r| r["id"] == "list-p").unwrap_or_else(|| panic!("{ls}")).clone()
    };
    let two = planned();
    sb.store().set_seat_cap(Some(1)).unwrap();
    let one = planned();
    let ran = std::fs::read_to_string(&ran).unwrap_or_default();
    assert!(ran.is_empty(), "a read ran: {ran}");
    assert_eq!(two["may_start"], true, "{two}");
    assert!(one["waits"].as_str().is_some_and(|w| w.starts_with("room")), "{one}");
}

/// wsp-1190: runs one `--json` read over the seeded store with an agent on
/// record for the manager's seat and for one it does not list, under a seat cap
/// (so the cap's working agents are counted), and with `ps`, `lsof` and the
/// renderer stubbed to write down that they ran. Asserts none ran.
fn read_running_no_ps(tag: &str, args: &[&str]) -> Value {
    use std::os::unix::fs::PermissionsExt;

    std::env::set_var("WSP_TEST_NOW", NOW);
    std::env::set_var("HOSTNAME", HOST);
    let sb = seeded(tag);
    let agent = serde_json::json!({ "pid": std::process::id(), "agent": { "kind": "claude", "name": "a", "args": [] } });
    for seat in [SEAT, "cpd-8"] {
        let dir = sb.state.join(wsp_wire::place_compound::SEATS).join(seat);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("seat.json"), agent.to_string()).unwrap();
    }
    sb.store().set_binding("cpd-8", serde_json::json!({ "pane": "cpd-8", "task_id": "alpha-001" }));
    sb.store().set_seat_cap(Some(2)).unwrap();
    // A verified row at review with a seat still bound to it: its holder is
    // read too. The seed's pass on alpha-001 holds, and the manager does not
    // list cpd-8.
    let mut t = sb.store().task("alpha-001").unwrap();
    t.set_status(wsp_store::model::Status::Review);
    sb.store().save_task(&t).unwrap();
    let bin = sb.dir.join("stubs");
    let ran = sb.dir.join("ran");
    std::fs::create_dir_all(&bin).unwrap();
    for name in ["ps", "lsof", "compound-reader", "compound-render"] {
        let stub = bin.join(name);
        std::fs::write(&stub, format!("#!/bin/sh\necho {name} \"$@\" >> '{}'\n", ran.display())).unwrap();
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = std::env::join_paths(std::iter::once(bin.clone()).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap()))).unwrap();
    let o = sb.cmd(args).env("PATH", &path).env("COMPOUND_RENDER", bin.join("compound-reader")).output().unwrap();
    assert!(o.status.success(), "wsp {}: {}", args.join(" "), String::from_utf8_lossy(&o.stderr));
    let ran = std::fs::read_to_string(&ran).unwrap_or_default();
    assert!(ran.is_empty(), "wsp {} ran: {ran}", args.join(" "));
    serde_json::from_slice(&o.stdout).unwrap()
}

#[test]
fn machine_ls_json_reads_seats_from_the_manager_and_runs_no_ps() {
    let v = read_running_no_ps("m", &["machine", "ls", "--json"]);
    // The manager's seat counts against the cap; the one it does not list does not.
    let said = v.to_string();
    assert!(said.contains(SEAT) && !said.contains("cpd-8"), "{said}");
}

#[test]
fn yours_json_runs_no_ps() {
    let v = read_running_no_ps("y", &["yours", "--json"]);
    assert!(v.to_string().contains("Which scope do we ship first?"), "{v}");
}

#[test]
fn state_json_reads_seats_from_the_manager_and_runs_no_ps() {
    let v = read_running_no_ps("t", &["state", "--json"]);
    let state: wsp_store_contract::State = serde_json::from_value(v).unwrap();
    let seats: Vec<&str> = state.seats.keys().map(|s| s.0.as_str()).collect();
    assert_eq!(seats, [SEAT]);
    // cpd-8 is gone and still stands on its verified row: finished, to release.
    let action = state.rows.values().find(|r| r.id.0 == "alpha-001").and_then(|r| r.fields.get("action")).expect("the finished row's action");
    assert!(action.contains("Release and mark done"), "{action}");
}

/// `WSP_READ=files` (`view_seed::bare`): the fallback where no API answers.
#[test]
fn wip_json_off_the_files_reads_seats_from_the_manager_and_runs_no_ps() {
    let v = read_running_no_ps("w", &["wip", "--json"]);
    let panes: Vec<&str> = v["agents"].as_array().unwrap().iter().filter_map(|a| a["pane"].as_str()).collect();
    assert_eq!(panes, [SEAT], "{v}");
    let finished = &v["attention"]["needs_you"][0];
    assert_eq!((&finished["kind"], &finished["action"]["buttons"][0]["label"]), (&"finished".into(), &"Release and mark done".into()), "{v}");
}

/// A `wsp daemon`, killed when dropped.
struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn the_apis_throttle_spend_and_show_are_the_bytes_the_cli_prints() {
    use wsp_client::{Client, ViewError};

    std::env::set_var("WSP_TEST_NOW", NOW);
    std::env::set_var("HOSTNAME", HOST);
    let sb = seeded("a");
    let daemon = sb.cmd(&["daemon"]).env("WSP_API_PORT", "0").stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    let _daemon = Daemon(daemon);
    let wait = Duration::from_secs(120);
    let end = Instant::now() + wait;
    while !sb.state.join("api.json").exists() {
        assert!(Instant::now() < end, "the daemon wrote no api.json within {wait:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut c = Client::dial(&sb.state, wsp_store_contract::Principal::Wsp("view-golden".into()), wait).expect("the daemon's API answers");
    c.set_timeout(wait);

    let printed = |args: &[&str]| {
        let o = sb.cmd(args).output().unwrap();
        assert!(o.status.success(), "wsp {}: {}", args.join(" "), String::from_utf8_lossy(&o.stderr));
        String::from_utf8(o.stdout).unwrap()
    };
    type Ask = fn(&mut Client) -> Result<Value, ViewError>;
    let asks: [(&[&str], Ask); 4] = [
        (&["throttle", "--json"], |c| c.throttle()),
        (&["spend", "--json"], |c| c.spend()),
        (&["show", "alpha-001", "--json"], |c| c.show("alpha-001")),
        (&["show", "alpha-003", "--json"], |c| c.show("alpha-003")),
    ];
    for (args, ask) in asks {
        // The daemon ticks beside this, so the API's answer is read between two
        // of the CLI's, and compared once those two agree (nothing moved).
        let mut tries = 0;
        loop {
            let before = printed(args);
            let api = ask(&mut c).unwrap_or_else(|e| panic!("the API's {}: {e}", args[0]));
            let after = printed(args);
            if before != after {
                tries += 1;
                assert!(tries < 10, "wsp {} never printed the same twice running", args.join(" "));
                continue;
            }
            let drawn = serde_json::to_string_pretty(&api).unwrap() + "\n";
            assert_eq!(drawn, before, "the API's {} is not the bytes `wsp {}` prints", args[0], args.join(" "));
            break;
        }
    }

    // A show of nothing: the CLI says why and fails; the API is `not_found` with the same sentence.
    let o = sb.cmd(&["show", "gamma-404", "--json"]).output().unwrap();
    assert!(!o.status.success());
    match c.show("gamma-404") {
        Err(ViewError::Refused(f)) => {
            assert_eq!(f.code, wsp_api::Code::NotFound);
            assert_eq!(f.text + "\n", String::from_utf8_lossy(&o.stderr));
        }
        other => panic!("a show of nothing over the API gave {other:?}"),
    }
}
