//! `wsp tell` under `WSP_ORDERS=store` (wsp-124), end to end: a `wsp daemon`
//! under `WSP_HOST=manager` against a loopback `wsp-manager` running a fake
//! `compound-sup`, the rig `tests/orders.rs` runs (copied, as each test binary
//! is its own crate).
//!
//! - `a_tell_under_store_says_what_files_says_and_is_one_acknowledged_order`:
//!   from a seat's shell, `wsp tell <seat> -` to an idle seat under `store`
//!   prints the same line, and with `--json` the same bytes, as the same tell
//!   under `files`; the store holds one order for the tell, `acknowledged`, and
//!   the files tell writes none.
//!
//! - `a_send_back_held_in_the_spool_…` (`wsp-1056`): a send-back held in a
//!   busy seat's spool, then typed once, by the `--anyway` tell the idle retry
//!   runs or by the daemon's flush, and recorded on the row as delivered.
//!
//! - `a_send_back_queued_as_an_order_…` (`wsp-1059`): under `store` the same
//!   send-back is an order, owed on the row until it is typed, still owed
//!   where the seat ends first, and typed by the idle retry where the order
//!   dies and the seat lives.
//!
//! - `a_tell_queued_as_an_order_for_a_seat_that_ends_…` (`wsp-1121`): any
//!   other tell queued as an order is cancelled and said back where the seat
//!   ends first.
//!
//! - `a_hub_message_handed_as_an_order_for_a_seat_that_ends_…` (`wsp-1139`):
//!   the same for a message the hub delivered, which is then not told.
//!
//! The answer's half (an answer to a busy asker is one order, its `Sent` hop
//! written once the order is acknowledged) is `cmd_message::tests`, against
//! the same orders machine and the daemon's own delivery worker.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::json;
use wsp_client::Client;
use wsp_engine::addon::Incoming;
use wsp_engine::store::Store;
use wsp_host_api::{At, Epoch, Message, Role, SeatId as HostSeat, Token, Turn, TurnEdge};
use wsp_manager::{Config, Manager, TOKEN_FILE};
use wsp_store_contract::{AskKind, Command as StoreCommand, Deliver, Leg, OrderState, Principal, SeatState};
use wsp_wire::host::{InProcess, Tcp};
use wsp_wire::manager::{install_record, Local};
use wsp_wire::place::{new_order_id, Agent, FirstOrder, Heard, Order, Place};
use wsp_wire::place_compound::Compound;

const WSP: &str = env!("CARGO_BIN_EXE_wsp");

/// The bound on a wait for something that is not under test (the daemon up,
/// the fold caught up): generous, and each wait ends as soon as it is seen.
const BUDGET: Duration = Duration::from_secs(60);

/// compound-sup as far as a seat's spawn, `vitals` and `deliver` use it.
/// `deliver <sock> <id>` answers an id once, and keeps it: asked again, it
/// gives the same answer and types nothing. Every typing is a line
/// `<id> <text>` in `<sock>.orders/typed`.
const FAKE_SUP: &str = r#"#!/bin/sh
OWNER=__OWNER__
verb=$1; shift
case "$verb" in
wire-version) echo "9 9" ;;
spawn)
  label=
  while [ $# -gt 0 ]; do
    case "$1" in
      --label) label=$2; shift 2 ;;
      --agent|--cwd|--ephemeral|--cols|--rows) shift 2 ;;
      --) shift; break ;;
      *) shift ;;
    esac
  done
  run=${COMPOUND_RUN_DIR:?}
  mkdir -p "$run"
  name=s$$
  echo "$$" > "$run/$name.sock"
  printf '%s' "$label" > "$run/$name.label"
  printf '%s' "${WSP_SEAT_EPOCH:-0}" > "$run/$name.epoch"
  printf 'sup %s\npid %s\nsocket %s\nrender %s\n' "$$" "$$" "$run/$name.sock" "$run/$name.rsock"
  exec perl -MPOSIX -e 'POSIX::setsid(); exec @ARGV or die' sh -c "trap 'exit 0' TERM; while kill -0 $OWNER 2>/dev/null; do sleep 0.2; done" "$0" spawn --label "$label" </dev/null >/dev/null 2>&1
  ;;
vitals)
  pid=$(cat "$1" 2>/dev/null)
  if [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null; then
    echo "renderer_attached false"; echo "output_at 0"
  else
    echo "no session at $1" >&2; exit 1
  fi
  ;;
deliver)
  sock=$1; id=$2; d=$sock.orders
  mkdir -p "$d"
  pid=$(cat "$sock" 2>/dev/null)
  if [ -f "$d/$id" ]; then cat "$d/$id"; exit 0; fi
  if [ -z "$pid" ] || ! kill -0 "$pid" 2>/dev/null; then echo "no session at $sock" >&2; exit 1; fi
  text=$(cat)
  echo "$id $text" >> "$d/typed"
  echo "delivered $id" > "$d/$id"
  cat "$d/$id"
  ;;
*) echo "fake compound-sup: no verb $verb" >&2; exit 2 ;;
esac
"#;

struct Rig {
    dir: PathBuf,
    state: PathBuf,
    manager: Option<Manager>,
    daemon: Option<Child>,
}

impl Drop for Rig {
    fn drop(&mut self) {
        if let Some(mut d) = self.daemon.take() {
            let _ = d.kill();
            let _ = d.wait();
        }
        if let Some(m) = self.manager.take() {
            m.stop();
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// `wsp` on this rig's store, as no seat, with nothing of the caller's `WSP_*`
/// and a home of its own.
fn wsp(state: &Path) -> Command {
    let mut cmd = wsp_testkit::command(WSP, &state.parent().unwrap().join("user"));
    cmd.env("WSP_STATE", state).env("WSP_HOME", state.parent().unwrap().join("home"));
    cmd
}

impl Rig {
    /// A manager on loopback with the fake supervisor, the machine record
    /// naming it, an initialised store, and `wsp daemon` on it under `orders`.
    fn up(tag: &str, orders: Option<&str>) -> Rig {
        let base = std::env::temp_dir();
        let dir = base.join(format!("wt-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let state = dir.join("state");
        fs::create_dir_all(&state).unwrap();
        fs::create_dir_all(dir.join("home")).unwrap();
        wsp_testkit::script(&dir.join("sup"), &FAKE_SUP.replace("__OWNER__", &std::process::id().to_string()));

        let mut cfg = Config::new(&dir.join("exec"), "test-host");
        cfg.port = 0;
        cfg.sup = Some(dir.join("sup"));
        let manager = Manager::start(cfg).expect("the manager starts on loopback");
        let mut local = Local::new(&dir.join("exec"), manager.addrs()[0].port());
        local.host = "test-host".into();
        install_record(&state, &local, Duration::from_secs(5)).unwrap();
        let init = wsp(&state).arg("init").output().unwrap();
        assert!(init.status.success(), "wsp init: {}", String::from_utf8_lossy(&init.stderr));

        // Port 0: the daemon writes the port it bound to `api.json`. One picked here and let go can be
        // taken before the daemon binds it, and then it runs without the API.
        let mut d = wsp(&state);
        d.arg("daemon")
            .env("WSP_HOST", "manager")
            .env("WSP_API_PORT", "0")
            .env("COMPOUND_SUP", dir.join("sup"))
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(o) = orders {
            d.env("WSP_ORDERS", o);
        }
        let daemon = d.spawn().expect("wsp daemon starts");
        Rig { dir, state, manager: Some(manager), daemon: Some(daemon) }
    }

    fn manager(&self) -> &Manager {
        self.manager.as_ref().unwrap()
    }

    fn token(&self) -> Token {
        Token(fs::read_to_string(self.dir.join("exec").join(TOKEN_FILE)).unwrap().trim().to_string())
    }

    /// A client of the daemon's API, once it listens.
    fn client(&self, by: Principal) -> Client {
        let end = Instant::now() + BUDGET;
        while !self.state.join("api.json").exists() {
            assert!(Instant::now() < end, "the daemon's API did not come up: {}", self.cycle_log());
            std::thread::sleep(Duration::from_millis(50));
        }
        Client::dial(&self.state, by, BUDGET).expect("the daemon's API answers")
    }

    fn cycle_log(&self) -> String {
        fs::read_to_string(self.state.join("cycle.log")).unwrap_or_default()
    }

    /// Every `<id> <text>` the fake supervisor typed.
    fn typed(&self) -> Vec<String> {
        let run = self.dir.join("exec").join(wsp_manager::seats::RUN_DIR);
        fs::read_dir(&run)
            .map(|d| d.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "orders")).collect::<Vec<_>>())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|e| fs::read_to_string(e.path().join("typed")).ok())
            .flat_map(|t| t.lines().map(str::to_string).collect::<Vec<_>>())
            .collect()
    }
}

fn seat_state(client: &mut Client, seat: &str) -> Option<SeatState> {
    let reply = client.request("seats", json!({})).ok()?;
    match reply.outcome {
        wsp_api::Outcome::Ok(wsp_api::Answer::Seats(seats)) => seats.into_iter().find(|s| s.id.0 == seat).map(|s| s.state),
        _ => None,
    }
}


/// A seat the manager runs, spawned and given its first order as `wsp spawn`
/// makes one, then read idle by the store.
fn idle_seat(rig: &Rig, client: &mut Client) -> (Tcp, wsp_wire::place::Seat) {
    idle_seat_for(rig, client, "wsp-124")
}

/// [`idle_seat`] working `row`: two seats of one rig need a row each.
fn idle_seat_for(rig: &Rig, client: &mut Client, row: &str) -> (Tcp, wsp_wire::place::Seat) {
    let tcp = Tcp::with_local(rig.manager().addrs()[0], rig.token(), Role::Cli, "test", InProcess::with_sup(&rig.dir.join("sup")));
    let compound = Compound { host: &tcp, ..Compound::at(rig.state.join(wsp_wire::place_compound::SEATS)) };
    let seat = compound
        .open(&Order { label: row.into(), cwd: Some(rig.dir.display().to_string()), ..Order::default() })
        .expect("a seat");
    let agent = Agent {
        kind: "claude".into(),
        name: row.into(),
        args: vec![],
        key: Some(wsp_host_api::Key { row: wsp_host_api::RowId(row.into()), attempt: 0 }),
    };
    let first = FirstOrder { order: new_order_id(&seat), text: "your work".into() };
    assert_eq!(compound.start_ordered(&seat, &agent, &first, Duration::from_secs(20)), Some(Ok(Heard::Acked)));
    turn_ended(rig, &seat);
    let end = Instant::now() + BUDGET;
    while seat_state(client, seat.as_str()) != Some(SeatState::Idle) {
        assert!(Instant::now() < end, "the seat never read idle in the store: {}", rig.cycle_log());
        std::thread::sleep(Duration::from_millis(50));
    }
    (tcp, seat)
}

/// The seat's turn ends: the hook's word in it, and the manager's `turn`.
fn turn_ended(rig: &Rig, seat: &wsp_wire::place::Seat) {
    let said = rig.state.join(wsp_wire::place_compound::SEATS).join(seat.as_str()).join("said.json");
    fs::write(&said, json!({ "state": "idle", "at": wsp_base::util::now_iso() }).to_string()).unwrap();
    let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    rig.manager()
        .emit(Message::Turn(Turn { seat: HostSeat(seat.as_str().into()), epoch: Epoch(0), edge: TurnEdge::Ended, at: At(now_ms), order: None }))
        .unwrap();
}

/// `wsp tell <seat> -` from the shell of seat `cpd-from`, under `orders`
/// (`None`: unset, which is `store` under the manager since wsp-128), `extra`
/// after the text's dash.
fn tell(rig: &Rig, seat: &str, text: &str, orders: Option<&str>, extra: &[&str]) -> (i32, String, String) {
    use std::io::Write;
    let mut cmd = wsp(&rig.state);
    cmd.args(["tell", seat, "-"])
        .args(extra)
        .env("WSP_HOST", "manager")
        .env("COMPOUND_SUP", rig.dir.join("sup"))
        .env("WSP_SEAT_ID", "cpd-from")
        .env("NO_COLOR", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(o) = orders {
        cmd.env("WSP_ORDERS", o);
    }
    let mut child = cmd.spawn().unwrap();
    child.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// The seat's orders the tells made: every one but the spawn's first.
fn tells_ordered(client: &mut Client, seat: &str) -> Vec<wsp_store_contract::Order> {
    let reply = client.request("orders", json!({ "seat": seat, "states": [] })).unwrap();
    match reply.outcome {
        wsp_api::Outcome::Ok(wsp_api::Answer::Orders(orders)) => orders.into_iter().filter(|o| !o.first).collect(),
        other => panic!("orders: {other:?}"),
    }
}

#[test]
fn a_tell_under_store_says_what_files_says_and_is_one_acknowledged_order() {
    let rig = Rig::up("tell", Some("store"));
    let mut ed = rig.client(Principal::Person("ed".into()));
    let (_tcp, seat) = idle_seat(&rig, &mut ed);
    let s = seat.as_str();

    // The line: under store, then the same sentence under files (`--again`,
    // past the repeat guard the first one armed).
    let (code, stored, err) = tell(&rig, s, "the line", Some("store"), &[]);
    assert_eq!(code, 0, "under store: {stored}{err}\n{}", rig.cycle_log());
    let ordered = tells_ordered(&mut ed, s);
    assert_eq!(ordered.len(), 1, "one order for one tell: {ordered:?}");
    assert_eq!(ordered[0].state, OrderState::Acknowledged, "{ordered:?}");
    assert!(ordered[0].text.contains("the line"), "{ordered:?}");

    turn_ended(&rig, &seat);
    let (code, filed, err) = tell(&rig, s, "the line", Some("files"), &["--again"]);
    assert_eq!(code, 0, "under files: {filed}{err}");
    assert_eq!(stored, filed, "the same line under store as under files");
    assert!(stored.contains("delivered"), "acknowledged prints as delivered: {stored}");
    assert_eq!(tells_ordered(&mut ed, s).len(), 1, "the files tell writes no order");

    // `--json`: the same bytes, a fresh sentence each way.
    turn_ended(&rig, &seat);
    let end = Instant::now() + BUDGET;
    while seat_state(&mut ed, s) != Some(SeatState::Idle) {
        assert!(Instant::now() < end, "the seat never read idle again: {}", rig.cycle_log());
        std::thread::sleep(Duration::from_millis(50));
    }
    let (code, stored, err) = tell(&rig, s, "the json", Some("store"), &["--json"]);
    assert_eq!(code, 0, "under store --json: {stored}{err}\n{}", rig.cycle_log());
    turn_ended(&rig, &seat);
    let (code, filed, err) = tell(&rig, s, "the json", Some("files"), &["--json", "--again"]);
    assert_eq!(code, 0, "under files --json: {filed}{err}");
    assert_eq!(stored, filed, "--json is byte-identical");
    let v: serde_json::Value = serde_json::from_str(stored.trim()).unwrap();
    assert_eq!((v["told"].as_bool(), v["turn"].as_bool()), (Some(true), Some(true)), "{v}");

    let ordered = tells_ordered(&mut ed, s);
    assert_eq!(ordered.len(), 2, "one order per tell under store: {ordered:?}");
    assert!(ordered.iter().all(|o| o.state == OrderState::Acknowledged), "{ordered:?}");
    let typed: Vec<String> = rig.typed().into_iter().filter(|t| t.contains("the line") || t.contains("the json")).collect();
    assert_eq!(typed.len(), 4, "each tell typed once: {typed:?}");
}

/// `wsp-1056`, through the real `wsp tell` receipt: a row is sent back while its
/// seat is mid-turn, so the reason is only held in the seat's spool, and the
/// `wsp reopen` that did it leaves it owed. It is then typed once, whole: by the
/// `--anyway` tell of the held sentence the idle retry runs, though holding it
/// is on the event log under the same id, or (`flushed`) by the daemon from the
/// spool. Either records it on the row as delivered.
fn a_held_send_back_is_typed_once(tag: &str, reason: &str, flushed: bool) {
    let mut rig = Rig::up(tag, Some("files"));
    let mut ed = rig.client(Principal::Person("ed".into()));
    let (_tcp, seat) = idle_seat(&rig, &mut ed);
    let s = seat.as_str();
    let state = rig.state.clone();
    let sup = rig.dir.join("sup");
    let piped = |args: &[&str], stdin: &str| {
        let mut child = wsp(&state)
            .args(args)
            .env("WSP_HOST", "manager")
            .env("WSP_ORDERS", "files")
            .env("COMPOUND_SUP", &sup)
            .env("NO_COLOR", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        std::io::Write::write_all(&mut child.stdin.take().unwrap(), stdin.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        let said = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(out.status.success(), "wsp {args:?}: {said}{}", String::from_utf8_lossy(&out.stderr));
        said
    };
    let run = |args: &[&str]| piped(args, "");
    run(&["add", "a row sent back", "--project", "none"]);
    let rows: serde_json::Value = serde_json::from_str(&run(&["ls", "--json"])).unwrap();
    assert_eq!(rows.as_array().map(Vec::len), Some(1), "the rig's store holds only its own row");
    let row = rows[0]["id"].as_str().unwrap_or_else(|| panic!("{rows}")).to_string();
    assert_eq!(rows[0]["title"], "a row sent back", "{rows}");
    run(&["claim", &row, "--pane", s]);
    run(&["caption", &row, "a row sent back"]);
    run(&["review", &row, "ready"]);

    turn_started(&rig, &seat);
    let end = Instant::now() + BUDGET;
    while seat_state(&mut ed, s) != Some(SeatState::Working) {
        assert!(Instant::now() < end, "the seat never read working: {}", rig.cycle_log());
        std::thread::sleep(Duration::from_millis(50));
    }
    // Without the daemon nothing but the tells below types.
    if !flushed {
        if let Some(mut d) = rig.daemon.take() {
            let _ = d.kill();
            let _ = d.wait();
        }
    }
    let typed = || {
        let run = rig.dir.join("exec").join(wsp_manager::seats::RUN_DIR);
        let all: String = fs::read_dir(&run)
            .unwrap()
            .flatten()
            .filter_map(|e| fs::read_to_string(e.path().join("typed")).ok())
            .collect();
        all
    };

    let full = format!("wsp sent {row} back: {reason}");
    piped(&["reopen", &row, "-"], reason);
    assert!(rig.cycle_log().contains("held in its spool"), "{}", rig.cycle_log());
    assert!(run(&["show", &row]).contains("did not reach its pane"), "owed on the row");
    assert!(!typed().contains("the check is red"), "{}", typed());

    turn_ended(&rig, &seat);
    if flushed {
        let end = Instant::now() + BUDGET;
        while !run(&["show", &row]).contains("reason reached its pane") {
            assert!(Instant::now() < end, "never flushed: {}", rig.cycle_log());
            std::thread::sleep(Duration::from_millis(100));
        }
    } else {
        // On stdin, as the retry gives it.
        let receipt: serde_json::Value =
            serde_json::from_str(piped(&["tell", &row, "-", "--json", "--anyway"], &full).trim()).unwrap();
        assert_eq!(receipt["told"].as_bool(), Some(true), "{receipt}\n{}", rig.cycle_log());
    }
    assert!(run(&["show", &row]).contains("reason reached its pane"), "owed no longer");
    let got = typed();
    // The flush types a sentence on one line, `--anyway` as it was written.
    let one_line = |s: &str| s.replace('\n', " ");
    assert!(one_line(&got).contains(&one_line(&format!("back: {reason}"))), "typed whole: {got}");
    assert_eq!(got.matches("the check is red").count(), 1, "{got}");

    if !flushed {
        // The held copy went with it, so this is a repeat of a sentence typed.
        let again: serde_json::Value =
            serde_json::from_str(piped(&["tell", &row, "-", "--json", "--anyway"], &full).trim()).unwrap();
        assert_eq!(again["told"].as_bool(), Some(false), "{again}");
    }
}

/// The seat takes a turn: the hook's word in it, and the manager's `turn`.
fn turn_started(rig: &Rig, seat: &wsp_wire::place::Seat) {
    let said = rig.state.join(wsp_wire::place_compound::SEATS).join(seat.as_str()).join("said.json");
    fs::write(&said, json!({ "state": "working", "at": wsp_base::util::now_iso() }).to_string()).unwrap();
    let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    rig.manager()
        .emit(Message::Turn(Turn { seat: HostSeat(seat.as_str().into()), epoch: Epoch(0), edge: TurnEdge::Began, at: At(now_ms), order: None }))
        .unwrap();
}

#[test]
fn a_send_back_held_in_the_spool_is_not_a_repeat_to_an_anyway_tell() {
    a_held_send_back_is_typed_once("held", "the check is red", false);
}

#[test]
fn a_send_back_held_in_the_spool_and_flushed_is_owed_no_longer() {
    a_held_send_back_is_typed_once("heldflush", "the check is red\nand the whole of its output", true);
}

#[derive(Clone, Copy, PartialEq)]
enum Then {
    Idle,
    Ends,
    Anyway,
    Dies,
}

/// `wsp-1059`: a row is sent back under `store` while its seat is mid-turn, so
/// `wsp tell` only queues the reason as an order. It is owed on the row, not
/// delivered; then the seat either reads idle and the daemon types it, once, and
/// the row has it delivered, or (`ends`) ends first, and the order is cancelled
/// with the reason still owed. Or an `--anyway` tell, the idle retry's, types
/// it past the order, which is cancelled. Or (`dies`) the order is cancelled
/// while the seat lives, and the daemon's idle retry types it, once: the queued
/// tell on the event log is no send that retry would repeat.
fn a_queued_send_back_comes_to(tag: &str, then: Then) {
    let rig = Rig::up(tag, Some("store"));
    let mut ed = rig.client(Principal::Person("ed".into()));
    let (tcp, seat) = idle_seat(&rig, &mut ed);
    let s = seat.as_str();
    let run = |args: &[&str], stdin: &str| {
        let mut child = wsp(&rig.state)
            .args(args)
            .env("WSP_HOST", "manager")
            .env("WSP_ORDERS", "store")
            .env("COMPOUND_SUP", rig.dir.join("sup"))
            .env("NO_COLOR", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        std::io::Write::write_all(&mut child.stdin.take().unwrap(), stdin.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        let said = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(out.status.success(), "wsp {args:?}: {said}{}", String::from_utf8_lossy(&out.stderr));
        said
    };
    run(&["add", "a row sent back", "--project", "none"], "");
    let rows: serde_json::Value = serde_json::from_str(&run(&["ls", "--json"], "")).unwrap();
    let row = rows[0]["id"].as_str().unwrap_or_else(|| panic!("{rows}")).to_string();
    run(&["claim", &row, "--pane", s], "");
    run(&["caption", &row, "a row sent back"], "");
    run(&["review", &row, "ready"], "");

    turn_started(&rig, &seat);
    let end = Instant::now() + BUDGET;
    while seat_state(&mut ed, s) != Some(SeatState::Working) {
        assert!(Instant::now() < end, "the seat never read working: {}", rig.cycle_log());
        std::thread::sleep(Duration::from_millis(50));
    }
    run(&["reopen", &row, "-"], "the check is red");
    let shown = || run(&["show", &row], "");
    let queued = tells_ordered(&mut ed, s);
    assert_eq!(queued.iter().map(|o| o.state).collect::<Vec<_>>(), [OrderState::Queued], "{}", rig.cycle_log());
    assert!(shown().contains("did not reach its pane"), "owed, not delivered: {}", shown());
    assert!(!shown().contains("reason reached its pane"), "{}", shown());

    let want = match then {
        Then::Ends => {
            Compound { host: &tcp, ..Compound::at(rig.state.join(wsp_wire::place_compound::SEATS)) }.end(&seat).expect("the seat ends");
            OrderState::Cancelled
        }
        Then::Dies => {
            ed.apply(&StoreCommand::OrderCancel { order: queued[0].id.clone() }).expect("the order is cancelled");
            let end = Instant::now() + BUDGET;
            while !rig.cycle_log().contains("still owed on the row") {
                assert!(Instant::now() < end, "the dead order was never settled: {}", rig.cycle_log());
                std::thread::sleep(Duration::from_millis(100));
            }
            assert!(!shown().contains("reason reached its pane"), "{}", shown());
            turn_ended(&rig, &seat);
            OrderState::Cancelled
        }
        Then::Idle => {
            turn_ended(&rig, &seat);
            OrderState::Acknowledged
        }
        Then::Anyway => {
            let full = format!("wsp sent {row} back: the check is red");
            let receipt: serde_json::Value =
                serde_json::from_str(run(&["tell", &row, "-", "--json", "--anyway"], &full).trim()).unwrap();
            assert_eq!(receipt["told"].as_bool(), Some(true), "{receipt}\n{}", rig.cycle_log());
            OrderState::Cancelled
        }
    };
    // The idle retry is the repair pass's, a minute apart.
    let end = Instant::now() + BUDGET + if then == Then::Dies { BUDGET } else { Duration::ZERO };
    let done = || match then {
        Then::Ends => rig.cycle_log().contains("cancelled, still owed on the row"),
        Then::Idle | Then::Anyway | Then::Dies => shown().contains("reason reached its pane"),
    };
    while !done() {
        assert!(Instant::now() < end, "never settled:\n{}", rig.cycle_log());
        std::thread::sleep(Duration::from_millis(100));
    }
    // Dialled again: the manager closes a connection that sat out the retry.
    let after = tells_ordered(&mut rig.client(Principal::Person("ed".into())), s);
    assert_eq!(after.iter().map(|o| o.state).collect::<Vec<_>>(), [want], "{}", rig.cycle_log());
    let typed = rig.typed().iter().filter(|t| t.contains("the check is red")).count();
    assert_eq!(typed, usize::from(then != Then::Ends), "{:?}", rig.typed());
    assert_eq!(shown().contains("reason reached its pane"), then != Then::Ends, "{}", shown());
}

#[test]
fn a_send_back_queued_as_an_order_is_delivered_once_the_order_is_typed() {
    a_queued_send_back_comes_to("ordered", Then::Idle);
}

#[test]
fn a_send_back_queued_as_an_order_for_a_seat_that_ends_stays_owed() {
    a_queued_send_back_comes_to("orderedgone", Then::Ends);
}

#[test]
fn a_send_back_queued_as_an_order_and_typed_anyway_is_typed_once() {
    a_queued_send_back_comes_to("orderedpast", Then::Anyway);
}

#[test]
fn a_send_back_queued_as_an_order_that_dies_is_typed_by_the_idle_retry() {
    a_queued_send_back_comes_to("ordereddead", Then::Dies);
}

/// `wsp-1121`: a tell that is no send-back, queued as an order for a seat
/// mid-turn that then ends: the order is cancelled, nothing is typed, and the
/// sender is told.
#[test]
fn a_tell_queued_as_an_order_for_a_seat_that_ends_is_cancelled_and_said_back() {
    let rig = Rig::up("toldgone", Some("store"));
    let mut ed = rig.client(Principal::Person("ed".into()));
    let (tcp, seat) = idle_seat(&rig, &mut ed);
    let s = seat.as_str();
    turn_started(&rig, &seat);
    let end = Instant::now() + BUDGET;
    while seat_state(&mut ed, s) != Some(SeatState::Working) {
        assert!(Instant::now() < end, "the seat never read working: {}", rig.cycle_log());
        std::thread::sleep(Duration::from_millis(50));
    }
    let (code, out, err) = tell(&rig, s, "rebase first", Some("store"), &[]);
    assert_eq!(code, 0, "{out}{err}\n{}", rig.cycle_log());
    assert!(out.contains("queued as order"), "{out}");

    Compound { host: &tcp, ..Compound::at(rig.state.join(wsp_wire::place_compound::SEATS)) }.end(&seat).expect("the seat ends");
    let end = Instant::now() + BUDGET;
    while !rig.cycle_log().contains("said back to") {
        assert!(Instant::now() < end, "never said back:\n{}", rig.cycle_log());
        std::thread::sleep(Duration::from_millis(100));
    }
    let after = tells_ordered(&mut rig.client(Principal::Person("ed".into())), s);
    assert_eq!(after.iter().map(|o| o.state).collect::<Vec<_>>(), [OrderState::Cancelled], "{}", rig.cycle_log());
    assert!(!rig.typed().iter().any(|t| t.contains("rebase first")), "{:?}", rig.typed());
    let log = wsp(&rig.state).args(["tell", "--log", s, "--json"]).output().unwrap();
    let log = String::from_utf8_lossy(&log.stdout).into_owned();
    assert!(log.contains("held, then dropped"), "{log}");
}

/// `wsp-1139`: a hub message handed as an order to a seat mid-turn that then
/// ends: the order is cancelled, nothing is typed, and it is not left told. No
/// hub is logged in here, so it is the person here who is told.
#[test]
fn a_hub_message_handed_as_an_order_for_a_seat_that_ends_is_said_back_and_not_told() {
    let rig = Rig::up("hubgone", Some("store"));
    let mut ed = rig.client(Principal::Person("ed".into()));
    let (tcp, seat) = idle_seat(&rig, &mut ed);
    let s = seat.as_str();
    turn_started(&rig, &seat);
    let end = Instant::now() + BUDGET;
    while seat_state(&mut ed, s) != Some(SeatState::Working) {
        assert!(Instant::now() < end, "the seat never read working: {}", rig.cycle_log());
        std::thread::sleep(Duration::from_millis(50));
    }
    let store = Store::at(rig.dir.join("home"), rig.state.clone());
    wsp_engine::cmd_message::tests_govern(&store, "primary", s);
    let m = Incoming {
        id: "h-1".into(),
        to: "primary".into(),
        user: "ed".into(),
        from_user: "ed".into(),
        from: "primary:ed".into(),
        seat: None,
        text: "rebase first".into(),
        re: None,
        by: None,
        kind: AskKind::Tell,
        deliver: Deliver::WhenActive,
        leg: Leg::Delivered,
        answered_by: None,
        why: None,
        corrects: None,
    };
    // As the daemon's own hand does it, through the API.
    let hand = |to: &wsp_store_contract::SeatId, text: &str, _: &Principal, key: &str| {
        wsp_engine::orders::send_keyed(&store, to, text, &Principal::Person("ed".into()), false, key).map(|o| o.0).map_err(|e| e.to_string())
    };
    assert_eq!(wsp_engine::cmd_message::receive(&store, &m, &hand), Ok(true), "{}", rig.cycle_log());
    let queued = tells_ordered(&mut ed, s);
    assert_eq!(queued.iter().map(|o| o.state).collect::<Vec<_>>(), [OrderState::Queued], "{}", rig.cycle_log());

    Compound { host: &tcp, ..Compound::at(rig.state.join(wsp_wire::place_compound::SEATS)) }.end(&seat).expect("the seat ends");
    let end = Instant::now() + BUDGET;
    while !rig.cycle_log().contains("said back to the person here") {
        assert!(Instant::now() < end, "never said back:\n{}", rig.cycle_log());
        std::thread::sleep(Duration::from_millis(100));
    }
    let after = tells_ordered(&mut rig.client(Principal::Person("ed".into())), s);
    assert_eq!(after.iter().map(|o| o.state).collect::<Vec<_>>(), [OrderState::Cancelled], "{}", rig.cycle_log());
    assert!(!rig.typed().iter().any(|t| t.contains("rebase first")), "{:?}", rig.typed());
    let record = wsp_engine::cmd_message::received(&store, "h-1").expect("recorded");
    assert!(record["undelivered"].is_string(), "{record}");
    let log = wsp(&rig.state).args(["tell", "--log", s, "--json"]).output().unwrap();
    let log = String::from_utf8_lossy(&log.stdout).into_owned();
    assert!(log.contains("held, then dropped"), "{log}");
}

/// `wsp-1107`: a send-back run from a shell with no seat (as a check or a
/// verifier runs it) is signed by wsp, not by the person: with no governor
/// seated it offers no reply, and with one its footer names that seat, and the
/// member's reply by the footer's own command reaches it.
#[test]
fn a_send_back_offers_only_a_reply_that_answers() {
    let rig = Rig::up("footer", Some("files"));
    let mut ed = rig.client(Principal::Person("ed".into()));
    let (_member_tcp, member) = idle_seat(&rig, &mut ed);
    let (_gov_tcp, governor) = idle_seat_for(&rig, &mut ed, "wsp-1107");
    let (state, sup) = (rig.state.clone(), rig.dir.join("sup"));
    let run = |seat: Option<&str>, args: &[&str], stdin: &str| {
        let mut cmd = wsp(&state);
        cmd.args(args)
            .env("WSP_HOST", "manager")
            .env("WSP_ORDERS", "files")
            .env("COMPOUND_SUP", &sup)
            .env("NO_COLOR", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(s) = seat {
            cmd.env("WSP_SEAT_ID", s);
        }
        let mut child = cmd.spawn().unwrap();
        std::io::Write::write_all(&mut child.stdin.take().unwrap(), stdin.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        let said = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(out.status.success(), "wsp {args:?}: {said}{}\n{}", String::from_utf8_lossy(&out.stderr), rig.cycle_log());
        said
    };
    run(None, &["project", "new", "sb"], "");
    run(None, &["add", "a row sent back", "--project", "sb"], "");
    let rows: serde_json::Value = serde_json::from_str(&run(None, &["ls", "--json"], "")).unwrap();
    let row = rows[0]["id"].as_str().unwrap_or_else(|| panic!("{rows}")).to_string();
    run(None, &["claim", &row, "--pane", member.as_str()], "");
    run(None, &["caption", &row, "a row sent back"], "");

    // The line the fake supervisor typed that holds `what`.
    let typed = |what: &str| rig.typed().into_iter().find(|l| l.contains(what)).unwrap_or_else(|| panic!("{what}: {:?}\n{}", rig.typed(), rig.cycle_log()));
    let send_back = |reason: &str| {
        turn_ended(&rig, &member);
        run(None, &["review", &row, "ready"], "");
        run(None, &["reopen", &row, "-"], reason);
        typed(reason)
    };

    let unseated = send_back("the first check is red");
    assert!(unseated.contains(&format!("wsp says: wsp sent {row} back: ")), "{unseated}");
    assert!(!unseated.contains("reply:"), "nobody answers, so no reply is offered: {unseated}");

    run(Some(governor.as_str()), &["govern", "sb", "--take"], "");
    let seated = send_back("the second check is red");
    assert!(seated.contains(&format!("wsp says: wsp sent {row} back: ")), "{seated}");
    let footer = seated.split_once("reply: wsp ").and_then(|(_, f)| f.strip_suffix(" -]")).unwrap_or_else(|| panic!("no footer: {seated}"));
    assert!(footer.starts_with("tell governor:sb --re "), "{seated}");

    turn_ended(&rig, &member);
    turn_ended(&rig, &governor);
    let reply: Vec<&str> = footer.split(' ').chain(["-"]).collect();
    run(Some(member.as_str()), &reply, "the check was wrong");
    typed("the check was wrong");
}
