//! The seats this manager runs (`docs/agent-manager.md` 2.5, 3.2, 3.3; wsp-022):
//! `seat.spawn`, `seat.stop`, `order.deliver` and `order.cancel`, `seats` and
//! `seat.read`, over `wsp-host`'s in-process code.
//!
//! - **One compound-sup per seat, forked here.** The manager runs
//!   `compound-sup spawn --label <seat>` itself, with `COMPOUND_RUN_DIR` at
//!   `<exec_dir>/run`, so a seat's session sockets (and their `.label`
//!   sidecars) live under the manager's own directory. compound-sup is durable
//!   (`setsid`) and outlives the manager.
//! - **Keys.** `seat.spawn` is idempotent on `(row, attempt)`: a retry gets the
//!   same `seat.started`, and a spawn still forking gets that same answer when
//!   it comes, so one key never starts two agents. A key whose seat already
//!   ran and stopped, or a seat id already running under another key, is
//!   refused `duplicate`.
//! - **Epochs.** One per start of a seat, counted from the journal, so they run
//!   on across a restart. A `seat.stop` or `order.deliver` naming an older
//!   epoch than the seat's is refused `stale_epoch`.
//! - **Orders** go through `compound-sup deliver <socket> <id>`, whose id is its
//!   at-most-once key. Before it is asked the order is written to
//!   `<exec_dir>/orders/`; its answer is journalled and only then is the file
//!   removed. `delivered` is answered `order.delivered` and `order.acked`:
//!   compound-sup says `delivered` only once the agent's own
//!   `UserPromptSubmit` hook has said the turn began. That `turn` is the hook
//!   fold's to journal (wsp-032), never this file's: before compound-sup is
//!   asked, the fold is told the seat's next turn is this order's
//!   ([`wsp_host::hooks::Fold::awaiting`]), so the `turn` began it journals
//!   carries the order id. `failed <why>` is
//!   `order.refused` with compound-sup's `FailWhy`. A repeat of an answered
//!   order gets the same answer and is never typed again.
//! - **Restart.** The table is rebuilt from the `*.sock` files in
//!   `<exec_dir>/run`, each joined by its `.label` to the journal's last
//!   `seat.started` for that seat, and kept if `compound-sup vitals` answers
//!   for it. A seat the journal has running whose session is gone is reported
//!   `seat.stopped`. An order still in `<exec_dir>/orders/` is asked again under
//!   the same id, unless the journal already holds its answer.
//! - **Adoption from the in-process host** (wsp-029, 6.2). A labelled session in
//!   one of `Config::inproc_runs` that answers `vitals` and that the journal
//!   does not have is a seat started in-process before the switch: it is
//!   adopted at start under the next epoch, its compound-sup's pid read from
//!   one `ps`, and its `seat.started` journalled, so it is told and stopped
//!   as a seat this manager started. The reverse needs nothing here: a seat
//!   this manager started is a compound-sup session the in-process host
//!   reaches by its socket and stops by its group.
//! - **`seats`** answers from the table, `compound-sup vitals` per seat and one
//!   `ps` for every seat's rss and shells; it renders no screen. `seat.read` is
//!   the one render, for a person's peek.
//!
//! Local seats are not gated (d1 Q12): a `gate: required` is refused
//! `unsupported` until the gate's lease is written here (section 5).

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::Ordering;
use std::sync::mpsc::Sender;
use std::sync::{mpsc, Arc, MutexGuard};
use std::time::{Duration, Instant};

use wsp_base::calls::Command;
use wsp_base::util::{Clock, Wall};
use wsp_host::inproc::{self, Spawn, Stop};
use wsp_host::{Delivery, InProcess, Refusal as HostRefusal, Seat as HostSeat};
use wsp_host_api::{
    At, Epoch, Frame, Gate, Key, Message, OrderAcked, OrderCancel, OrderDeliver, OrderDelivered, OrderFail,
    OrderId, OrderRefused, Refusal, Refused, ReqId, RowId, SeatEpoch, SeatId, SeatRead, SeatRefused, SeatRow,
    SeatScreen, SeatSpawn, SeatStarted, SeatState, SeatStop, SeatStopped, SeatsList, TurnEdge, Workdir,
};

use crate::{now, Shared};

/// Under `<exec_dir>`: compound-sup's run directory, and the orders asked and
/// not yet answered.
pub const RUN_DIR: &str = "run";
pub const ORDERS_DIR: &str = "orders";

/// How long one `compound-sup deliver` is waited on before it is asked again
/// under the same id.
const DELIVER_WAIT: Duration = Duration::from_secs(60);
/// Between asks of a delivery that came back with no answer: the first gap.
const ASK_AGAIN: Duration = Duration::from_secs(1);
/// ...and the longest: the gap doubles from [`ASK_AGAIN`] up to this (wsp-109).
const ASK_AGAIN_MOST: Duration = Duration::from_secs(60);
/// An order nobody has asked about for this long is dropped, silently: its
/// entry and its record go, and its thread stops (wsp-109, the owner's d1 on
/// wsp-104). The daemon asks again every tick under the same id while it keeps
/// the id (900 s, `DELIVER_PENDING_FOR` in place_compound.rs), so an order
/// nobody has asked about is one it has stopped asking about.
const UNASKED: Duration = Duration::from_secs(900);
/// What a seat's shells are called, for `seats`' count.
const SHELLS: &[&str] = &["sh", "bash", "zsh", "dash", "fish", "ksh", "tcsh", "csh"];

/// Who asked: the answer goes back to them with their `req`, once.
#[derive(Clone)]
pub(crate) struct Asker {
    /// The connection's client id; `None` for the manager's own asks (restart).
    pub(crate) client: Option<u64>,
    pub(crate) out: Option<Sender<Frame>>,
    pub(crate) req: Option<ReqId>,
}

impl Asker {
    pub(crate) fn nobody() -> Asker {
        Asker { client: None, out: None, req: None }
    }

    pub(crate) fn send(&self, msg: Message) {
        self.send_frame(Frame { id: None, req: self.req, msg });
    }

    pub(crate) fn send_frame(&self, frame: Frame) {
        if let Some(out) = &self.out {
            let _ = out.send(Frame { req: self.req, ..frame });
        }
    }

    fn refuse(&self, why: Refusal, detail: impl Into<String>) {
        self.send(Message::Refused(Refused { why, detail: detail.into() }));
    }
}

/// One start of a seat, running.
struct Running {
    key: Key,
    epoch: Epoch,
    /// compound-sup's pid: the session's whole life, and its own group.
    pid: u32,
    socket: PathBuf,
    render: Option<PathBuf>,
    started: SeatStarted,
    /// What it was spawned with, to tell a retry from another spawn on one key.
    spec: SeatSpawn,
    /// Asked to stop: the askers waiting on `seat.stopped`.
    stopping: Option<Vec<Asker>>,
    /// The supervisor's exit, when the manager is its parent and saw it.
    exit: Option<i32>,
    turn: Option<TurnEdge>,
    last_turn: Option<At>,
    last_word: Option<String>,
}

enum KeyState {
    /// Forking: every asker gets the answer when it comes.
    Spawning { seat: SeatId, waiters: Vec<Asker> },
    Running(SeatId),
    /// Ran and stopped: a retry cannot be answered `started`.
    Ended(SeatId, Epoch),
}

enum Order {
    /// Handed to compound-sup and not yet answered; `asked` is the last time
    /// anyone asked for it (the first ask, a later one, or a restart's).
    InFlight { waiters: Vec<Asker>, asked: Instant },
    /// Answered: the answer, sent again to whoever asks again.
    Answered(Vec<Message>),
}

#[derive(Default)]
pub(crate) struct Table {
    seats: BTreeMap<SeatId, Running>,
    keys: BTreeMap<Key, KeyState>,
    /// The latest epoch each seat id has had, running or not.
    epochs: BTreeMap<SeatId, Epoch>,
    orders: BTreeMap<OrderId, Order>,
}

impl Table {
    /// `hello`'s seats.
    pub(crate) fn epochs(&self) -> Vec<SeatEpoch> {
        self.seats.values().map(|s| SeatEpoch { seat: s.started.seat.clone(), epoch: s.epoch }).collect()
    }

    /// The epoch `seat` runs at, if it runs here.
    pub(crate) fn running(&self, seat: &SeatId) -> Option<Epoch> {
        self.seats.get(seat).map(|s| s.epoch)
    }

    /// Whether `seat` runs here or is being started: the seats whose end this
    /// manager will say.
    pub(crate) fn holds(&self, seat: &SeatId) -> bool {
        self.seats.contains_key(seat) || self.keys.values().any(|k| matches!(k, KeyState::Spawning { seat: s, .. } if s == seat))
    }
}

fn table(shared: &Shared) -> MutexGuard<'_, Table> {
    shared.seats.lock().unwrap_or_else(|e| e.into_inner())
}

fn host(shared: &Shared) -> InProcess {
    match &shared.cfg.sup {
        Some(sup) => InProcess::with_sup(sup),
        None => InProcess::new(),
    }
}

fn sup_path(shared: &Shared) -> Option<PathBuf> {
    shared.cfg.sup.clone().or_else(inproc::compound_sup_binary)
}

/// Journal `msg` and send it to subscribers and to `to` (once, with its req);
/// a journal that cannot be written is logged and the asker still answered.
fn emit(shared: &Shared, msg: Message, to: &[Asker]) {
    let first = to.first();
    match shared.emit_for(msg.clone(), first) {
        Ok(_) => {}
        Err(e) => {
            shared.log.line(&format!("the journal could not be written, {} not journalled: {e}", kind(&msg)));
            if let Some(a) = first {
                a.send(msg.clone());
            }
        }
    }
    for a in to.iter().skip(1) {
        a.send(msg.clone());
    }
}

fn kind(msg: &Message) -> String {
    serde_json::to_value(msg).ok().and_then(|v| v.get("type").and_then(|t| t.as_str()).map(str::to_string)).unwrap_or_default()
}

// ---------------------------------------------------------------- seat.spawn

pub(crate) fn spawn(shared: &Arc<Shared>, asker: Asker, s: SeatSpawn) {
    let refuse = |why: Refusal, detail: String| {
        asker.send(Message::SeatRefused(SeatRefused { key: s.key.clone(), seat: s.seat.clone(), why, detail }))
    };
    let epoch = {
        let mut t = table(shared);
        match t.keys.get_mut(&s.key) {
            Some(KeyState::Running(seat)) => {
                let seat = seat.clone();
                let run = t.seats.get(&seat).expect("a running key's seat is in the table");
                return if same_spawn(&run.spec, &s) {
                    asker.send(Message::SeatStarted(run.started.clone()))
                } else {
                    refuse(Refusal::Duplicate, format!("key {}/{} already runs seat {} with other arguments", s.key.row.0, s.key.attempt, seat.0))
                };
            }
            Some(KeyState::Spawning { seat, waiters }) => {
                return if *seat == s.seat {
                    waiters.push(asker.clone())
                } else {
                    refuse(Refusal::Duplicate, format!("key {}/{} is already starting seat {}", s.key.row.0, s.key.attempt, seat.0))
                };
            }
            Some(KeyState::Ended(seat, epoch)) => {
                return refuse(
                    Refusal::Duplicate,
                    format!("key {}/{} already ran seat {} (epoch {}), which has stopped", s.key.row.0, s.key.attempt, seat.0, epoch.0),
                );
            }
            None => {}
        }
        if let Some(run) = t.seats.get(&s.seat) {
            return refuse(Refusal::Duplicate, format!("seat {} already runs under key {}/{}", s.seat.0, run.key.row.0, run.key.attempt));
        }
        if t.keys.values().any(|k| matches!(k, KeyState::Spawning { seat, .. } if *seat == s.seat)) {
            return refuse(Refusal::Duplicate, format!("seat {} is already starting under another key", s.seat.0));
        }
        if let Err((why, detail)) = admissible(shared, &t, &s) {
            return refuse(why, detail);
        }
        t.keys.insert(s.key.clone(), KeyState::Spawning { seat: s.seat.clone(), waiters: vec![asker] });
        Epoch(t.epochs.get(&s.seat).map_or(1, |e| e.0 + 1))
    };

    let shared = shared.clone();
    std::thread::spawn(move || {
        let forked = fork(&shared, &s, epoch);
        let mut t = table(&shared);
        let waiters = match t.keys.remove(&s.key) {
            Some(KeyState::Spawning { waiters, .. }) => waiters,
            _ => vec![],
        };
        match forked {
            Ok(f) => {
                let started = SeatStarted {
                    key: s.key.clone(),
                    seat: s.seat.clone(),
                    epoch,
                    pid: f.pid,
                    sockets: std::iter::once(&f.socket).chain(f.render.as_ref()).map(|p| p.display().to_string()).collect(),
                };
                t.epochs.insert(s.seat.clone(), epoch);
                t.keys.insert(s.key.clone(), KeyState::Running(s.seat.clone()));
                t.seats.insert(
                    s.seat.clone(),
                    Running {
                        key: s.key.clone(),
                        epoch,
                        pid: f.pid,
                        socket: f.socket,
                        render: f.render,
                        started: started.clone(),
                        spec: SeatSpawn { first_order: None, ..s.clone() },
                        stopping: None,
                        exit: None,
                        turn: None,
                        last_turn: None,
                        last_word: None,
                    },
                );
                shared.log.line(&format!("seat {} started (epoch {}, pid {})", s.seat.0, epoch.0, f.pid));
                emit(&shared, Message::SeatStarted(started), &waiters);
                drop(t);
                if let Some(child) = f.child {
                    reap(&shared, child, f.pid, s.seat.clone(), epoch);
                }
                if let Some(first) = &s.first_order {
                    let o = OrderDeliver { order: first.order.clone(), seat: s.seat.clone(), epoch, text: first.text.clone(), now: false };
                    deliver(&shared, Asker::nobody(), o);
                }
            }
            Err(detail) => {
                drop(t);
                shared.log.line(&format!("seat {} did not start: {detail}", s.seat.0));
                let refused = SeatRefused { key: s.key.clone(), seat: s.seat.clone(), why: Refusal::Failed, detail };
                for w in &waiters {
                    w.send(Message::SeatRefused(refused.clone()));
                }
            }
        }
    });
}

/// A retry is the same spawn: the same seat, agent and place. An adopted
/// seat's arguments were not kept, so for it the same seat is enough.
fn same_spawn(running: &SeatSpawn, b: &SeatSpawn) -> bool {
    running.seat == b.seat
        && (is_adopted(running) || (running.agent == b.agent && running.workdir == b.workdir && running.gate == b.gate))
}

/// What the manager itself refuses before forking: what is beyond it, never a
/// judgement of wsp's.
fn admissible(shared: &Shared, t: &Table, s: &SeatSpawn) -> Result<(), (Refusal, String)> {
    if s.agent.argv.is_empty() {
        return Err((Refusal::Malformed, "the agent's argv is empty".into()));
    }
    if s.gate == Gate::Required {
        return Err((Refusal::Unsupported, "local seats are not gated (d1 Q12); the gate's lease is written from section 5's step".into()));
    }
    match &s.workdir {
        Workdir::Cwd(_) => {}
        Workdir::Tree(tree) => {
            return Err((
                Refusal::NoTree,
                format!("trees are not placed on hosts until Q6 (tree {} on {}); send the seat's cwd", tree.row.0, tree.host.0),
            ))
        }
    }
    let starting = t.keys.values().filter(|k| matches!(k, KeyState::Spawning { .. })).count();
    if t.seats.len() + starting >= shared.cfg.seats as usize {
        return Err((Refusal::Full, format!("{} seats run or start here, its capacity", shared.cfg.seats)));
    }
    Ok(())
}

struct Forked {
    pid: u32,
    socket: PathBuf,
    render: Option<PathBuf>,
    /// The process the manager ran, when it is the session itself (the real
    /// compound-sup never forks again), so its exit is the seat's end.
    child: Option<wsp_base::calls::Child>,
}

/// `compound-sup spawn --label <seat> … -- <argv>`, run here, its handshake read.
///
/// The seat's environment carries its epoch ([`wsp_host::hooks::EPOCH_ENV`]):
/// its hooks post it, and the `turn` they journal is this start's. Without it
/// every hook posted epoch 0, and a spawn waiting on its seat's first turn at
/// the epoch `seat.started` named heard none and stopped a working seat as
/// never ready (wsp-079). It carries this manager's address and `<exec_dir>`
/// too, and `WSP_HOST=manager`, so its hooks reach the manager that runs it.
fn fork(shared: &Shared, s: &SeatSpawn, epoch: Epoch) -> Result<Forked, String> {
    let sup = sup_path(shared).ok_or("compound-sup not found: set $COMPOUND_SUP or put it on PATH")?;
    let Workdir::Cwd(cwd) = &s.workdir else { unreachable!("refused before forking") };
    let (program, args) = s.agent.argv.split_first().expect("refused before forking");
    let mut env: BTreeMap<String, String> =
        s.agent.env.iter().filter_map(|name| std::env::var(name).ok().map(|v| (name.clone(), v))).collect();
    env.insert(wsp_base::base::seat::SEAT_ENV.into(), s.seat.0.clone());
    env.insert(wsp_host::hooks::EPOCH_ENV.into(), epoch.0.to_string());
    // Its hooks post to this manager, wherever it listens and whatever
    // `WSP_HOST` the process that started it had (wsp-030).
    env.insert(wsp_host::hooks::HOST_ENV.into(), "manager".into());
    env.insert(wsp_host::hooks::DIR_ENV.into(), shared.cfg.exec_dir.display().to_string());
    if let Some(addr) = shared.hook_addr {
        env.insert(wsp_host::hooks::ADDR_ENV.into(), addr.to_string());
    }
    let spawn = Spawn { key: s.key.clone(), seat: &s.seat.0, kind: Some(s.agent.kind.clone()), cwd: cwd.clone(), env, program, args };
    let mut cmd = inproc::sup_command(&sup, &spawn);
    // After `sup_command`, so this run directory is the one it uses.
    cmd.env("COMPOUND_RUN_DIR", shared.run_dir());
    let mut child = cmd.spawn().map_err(|e| format!("{} did not start: {e}", sup.display()))?;
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        return Err("compound-sup gave no handshake pipe".into());
    };
    match handshake(stdout, shared.cfg.handshake) {
        Some(Handshake { sup: pid, socket, render }) => {
            let pid = pid.unwrap_or(child.id());
            let child = (pid == child.id()).then_some(child);
            Ok(Forked { pid, socket, render, child })
        }
        None => {
            host(shared).signal_group(child.id(), "KILL");
            let _ = child.kill();
            Err("compound-sup never announced a socket".into())
        }
    }
}

struct Handshake {
    sup: Option<u32>,
    socket: PathBuf,
    render: Option<PathBuf>,
}

/// compound-sup's handshake (`sup <pid>`, `pid <pid>`, `socket <path>`,
/// `render <path>`), read with a deadline. `inproc::read_handshake` less the
/// `sup` line, which the manager needs: it is the session's pid.
fn handshake(stdout: std::process::ChildStdout, timeout: Duration) -> Option<Handshake> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let (mut sup, mut socket, mut render) = (None, None, None);
        for _ in 0..4 {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                break;
            }
            let line = line.trim();
            if let Some(pid) = line.strip_prefix("sup ") {
                sup = pid.trim().parse().ok();
            } else if let Some(path) = line.strip_prefix("socket ") {
                socket = Some(PathBuf::from(path));
            } else if let Some(path) = line.strip_prefix("render ") {
                render = Some(PathBuf::from(path));
                break;
            }
        }
        let _ = tx.send(socket.map(|socket| Handshake { sup, socket, render }));
    });
    rx.recv_timeout(timeout).ok().flatten()
}

/// Wait on the supervisor the manager is parent of: its exit ends the seat.
fn reap(shared: &Arc<Shared>, mut child: wsp_base::calls::Child, pid: u32, seat: SeatId, epoch: Epoch) {
    let shared = shared.clone();
    std::thread::spawn(move || {
        let exit = child.wait().ok().and_then(|s| s.code());
        let mut t = table(&shared);
        match t.seats.get_mut(&seat) {
            Some(run) if run.epoch == epoch && run.pid == pid => {
                run.exit = exit;
                // A stop in progress reports it; otherwise the seat ended itself.
                if run.stopping.is_none() {
                    drop(t);
                    ended(&shared, &seat, epoch, vec![pid], vec![]);
                }
            }
            _ => {}
        }
    });
}

/// A seat's start ended: out of the table, `seat.stopped` journalled, and
/// whoever waited on it answered. Once per start, whoever gets here first.
fn ended(shared: &Shared, seat: &SeatId, epoch: Epoch, gone: Vec<u32>, mut to: Vec<Asker>) {
    if shared.stopping.load(Ordering::SeqCst) {
        return;
    }
    let mut t = table(shared);
    if !t.seats.get(seat).is_some_and(|r| r.epoch == epoch) {
        return;
    }
    let Running { key, exit, stopping, render, .. } = t.seats.remove(seat).expect("found just above");
    if keyed(&key) {
        t.keys.insert(key, KeyState::Ended(seat.clone(), epoch));
    }
    if let Some(waiters) = stopping {
        to.extend(waiters);
    }
    let renderer_left = render.is_some_and(|r| std::os::unix::net::UnixStream::connect(&r).is_ok());
    shared.log.line(&format!("seat {} stopped (epoch {}, exit {exit:?}, ended {gone:?})", seat.0, epoch.0));
    emit(shared, Message::SeatStopped(SeatStopped { seat: seat.clone(), epoch, exit, ended: gone, renderer_left }), &to);
}

// ---------------------------------------------------------------- seat.stop

/// Check `epoch` against the seat's; the refusal's reason when it is not its.
fn fence(run: &Running, epoch: Epoch) -> Result<(), (Refusal, String)> {
    if epoch < run.epoch {
        Err((Refusal::StaleEpoch, format!("epoch {} is older than seat {}'s epoch {}", epoch.0, run.started.seat.0, run.epoch.0)))
    } else if epoch > run.epoch {
        Err((Refusal::NoSeat, format!("seat {} has had no epoch {} (it is at {})", run.started.seat.0, epoch.0, run.epoch.0)))
    } else {
        Ok(())
    }
}

pub(crate) fn stop(shared: &Arc<Shared>, asker: Asker, s: SeatStop) {
    let (pid, socket) = {
        let mut t = table(shared);
        let Some(run) = t.seats.get_mut(&s.seat) else {
            let detail = match t.epochs.get(&s.seat) {
                Some(e) => format!("seat {} is not running (its last epoch, {}, has stopped)", s.seat.0, e.0),
                None => format!("this manager runs no seat {}", s.seat.0),
            };
            let why = if t.epochs.get(&s.seat).is_some_and(|e| s.epoch < *e) { Refusal::StaleEpoch } else { Refusal::NoSeat };
            return asker.refuse(why, detail);
        };
        if let Err((why, detail)) = fence(run, s.epoch) {
            return asker.refuse(why, detail);
        }
        if let Some(waiters) = &mut run.stopping {
            waiters.push(asker);
            return;
        }
        run.stopping = Some(vec![asker]);
        (run.pid, run.socket.clone())
    };
    let shared = shared.clone();
    std::thread::spawn(move || {
        let host = host(&shared);
        let tree = host.tree_of(pid);
        host.stop(Stop {
            group: pid,
            watch: Some(pid),
            grace: Duration::from_secs(s.grace_secs.into()),
            poll: Duration::from_millis(50),
            clock: &wsp_base::util::Wall,
        });
        // The rest of the tree a moment to follow its group's leader.
        let mut left = host.alive(&tree);
        for _ in 0..20 {
            if left.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
            left = host.alive(&tree);
        }
        let gone: Vec<u32> = tree.into_iter().filter(|p| !left.contains(p)).collect();
        host.clear_socket(&socket, &["label"]);
        ended(&shared, &s.seat, s.epoch, gone, vec![]);
    });
}

// ---------------------------------------------------------------- orders

/// The order asked of compound-sup and not yet answered, kept on disk so a
/// restart asks again under the same id.
fn pending_path(shared: &Shared, order: &OrderId) -> PathBuf {
    let hex: String = order.0.bytes().map(|b| format!("{b:02x}")).collect();
    shared.cfg.exec_dir.join(ORDERS_DIR).join(format!("{hex}.json"))
}

fn write_pending(shared: &Shared, o: &OrderDeliver) -> std::io::Result<()> {
    let path = pending_path(shared, &o.order);
    fs::create_dir_all(path.parent().expect("under the orders dir"))?;
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, serde_json::to_vec(o).map_err(std::io::Error::other)?)?;
    fs::rename(tmp, path)
}

fn refuse_order(shared: &Shared, t: &mut Table, asker: Asker, o: &OrderDeliver, why: OrderFail) {
    let msg = Message::OrderRefused(OrderRefused { order: o.order.clone(), seat: o.seat.clone(), why });
    emit(shared, msg.clone(), &[asker]);
    t.orders.insert(o.order.clone(), Order::Answered(vec![msg]));
}

pub(crate) fn deliver(shared: &Arc<Shared>, asker: Asker, o: OrderDeliver) {
    {
        let mut t = table(shared);
        let Some(asker) = known(&mut t, &o.order, asker, Instant::now()) else { return };
        let Some(run) = t.seats.get(&o.seat) else {
            let why = if t.epochs.get(&o.seat).is_some_and(|e| o.epoch < *e) { OrderFail::StaleEpoch } else { OrderFail::NoSeat };
            return refuse_order(shared, &mut t, asker, &o, why);
        };
        match fence(run, o.epoch) {
            Err((Refusal::StaleEpoch, _)) => return refuse_order(shared, &mut t, asker, &o, OrderFail::StaleEpoch),
            Err(_) => return refuse_order(shared, &mut t, asker, &o, OrderFail::NoSeat),
            Ok(()) => {}
        }
        if run.stopping.is_some() {
            return refuse_order(shared, &mut t, asker, &o, OrderFail::SessionGone);
        }
        if let Err(e) = write_pending(shared, &o) {
            // Not asked without the record a restart would ask again from.
            shared.log.line(&format!("order {}: not asked, its record could not be written: {e}", o.order.0));
            return asker.refuse(Refusal::Failed, format!("the order's record could not be written: {e}"));
        }
        begin(&mut t, &o.order, asker, Instant::now());
    }
    let shared = shared.clone();
    std::thread::spawn(move || ask(&shared, o));
}

/// An ask for `order` that is already in the table: an answered one is told
/// its answer again, one in flight is joined and counts as asked about at `at`.
/// Gives `asker` back when the order is not in the table, for [`begin`].
fn known(t: &mut Table, order: &OrderId, asker: Asker, at: Instant) -> Option<Asker> {
    match t.orders.get_mut(order) {
        Some(Order::Answered(said)) => {
            for msg in said.iter() {
                asker.send(msg.clone());
            }
            None
        }
        Some(Order::InFlight { waiters, asked }) => {
            joined(waiters, asked, asker, at);
            None
        }
        None => Some(asker),
    }
}

/// A new order in flight, first asked about at `at`, with `asker` its only waiter.
fn begin(t: &mut Table, order: &OrderId, asker: Asker, at: Instant) {
    t.orders.insert(order.clone(), Order::InFlight { waiters: vec![asker], asked: at });
}

/// One run of `compound-sup deliver`, as [`ask_until`] reads it.
enum Try {
    /// An answer: delivered (when the turn began), or why not.
    Answer(Result<At, OrderFail>),
    /// No answer this run (a wait that ran out, a run that printed neither
    /// `delivered` nor `failed`), and what it said.
    NoAnswer(String),
}

/// How [`ask_until`] ended.
#[derive(Debug, PartialEq)]
enum Asked {
    Answer(Result<At, OrderFail>),
    /// Nobody asked for it for [`UNASKED`]; already out of the table.
    Unasked,
    /// The manager is stopping; the next start asks again from the record.
    Stopping,
}

/// The gap after the `tries`-th run with no answer: 1 s, doubling, at most 60 s.
fn ask_again_after(tries: u32) -> Duration {
    ASK_AGAIN.saturating_mul(1u32 << tries.saturating_sub(1).min(6)).min(ASK_AGAIN_MOST)
}

/// A later ask for an order in flight: it waits with the others, and the
/// order counts as asked about at `at` (wsp-109).
fn joined(waiters: &mut Vec<Asker>, asked: &mut Instant, asker: Asker, at: Instant) {
    *asked = at;
    waiters.push(asker);
}

/// Take `order` out of the table when it is in flight and nobody has asked
/// for it for [`UNASKED`] at `now`; `true` when it did. An answered order, or
/// one not there, is left alone.
fn forget_unasked(t: &mut Table, order: &OrderId, now: Instant) -> bool {
    let unasked = matches!(t.orders.get(order), Some(Order::InFlight { asked, .. }) if now.saturating_duration_since(*asked) >= UNASKED);
    if unasked {
        t.orders.remove(order);
    }
    unasked
}

/// Ask until compound-sup answers, the order goes unasked for [`UNASKED`], or
/// the manager stops. `once` is one run. `unasked(now)` takes the order out of
/// the table and says `true` when nobody has asked for it for [`UNASKED`], in
/// one step under the table's lock, so an ask that comes at that moment either
/// keeps the order or finds it gone and starts it afresh, never waits on a
/// thread that has stopped. `said(tries, why)` hears each run with no answer.
/// Every gap is the clock's, so a test winds it.
fn ask_until(
    clock: &dyn Clock,
    stopping: &dyn Fn() -> bool,
    unasked: &mut dyn FnMut(Instant) -> bool,
    once: &mut dyn FnMut() -> Try,
    said: &mut dyn FnMut(u32, &str),
) -> Asked {
    let mut tries = 0u32;
    loop {
        if stopping() {
            return Asked::Stopping;
        }
        if unasked(clock.now()) {
            return Asked::Unasked;
        }
        match once() {
            Try::Answer(answer) => return Asked::Answer(answer),
            Try::NoAnswer(why) => {
                tries += 1;
                said(tries, &why);
                clock.rest(ask_again_after(tries));
            }
        }
    }
}

/// Ask compound-sup until it answers, then answer. The id is its at-most-once
/// key, so asking again (a wait that ran out, a restart) is the same order.
/// Between runs with no answer the gap doubles from 1 s to 60 s, and an order
/// nobody has asked about for 900 s is dropped with no answer (wsp-109).
fn ask(shared: &Arc<Shared>, o: OrderDeliver) {
    let Some(sup) = sup_path(shared) else {
        shared.log.line(&format!("order {}: compound-sup not found; left for the next start", o.order.0));
        return;
    };
    let seat = HostSeat::new(&o.seat.0);
    // The hook fires before compound-sup answers: tell the fold first.
    shared.hooks.lock().unwrap_or_else(|e| e.into_inner()).awaiting(o.seat.clone(), o.order.clone());
    let asked = ask_until(
        &Wall,
        &|| shared.stopping.load(Ordering::SeqCst),
        &mut |at| {
            let mut t = table(shared);
            let gone = forget_unasked(&mut t, &o.order, at);
            if gone {
                // Under the table's lock: a new ask under this id writes its
                // record under it too, so this never takes that one away.
                let _ = fs::remove_file(pending_path(shared, &o.order));
                // Still under it, as `answered` does: after it, a new ask of
                // this id could `awaiting` first and this would undo it.
                shared.hooks.lock().unwrap_or_else(|e| e.into_inner()).not_awaiting(&o.seat, &o.order);
            }
            gone
        },
        &mut || {
            let socket = {
                let t = table(shared);
                t.seats.get(&o.seat).filter(|r| r.epoch == o.epoch).map(|r| r.socket.clone())
            };
            let Some(socket) = socket else { return Try::Answer(Err(OrderFail::SessionGone)) };
            match inproc::deliver_with(&sup, &socket, &o.order.0, &o.text, DELIVER_WAIT, &seat) {
                // `deliver_with` answers only `Acked` for compound-sup's `delivered`.
                Ok(Delivery::Acked | Delivery::Started | Delivery::Unconfirmed) => Try::Answer(Ok(now())),
                Err(HostRefusal::Failed(why)) => Try::Answer(Err(fail_of(&why))),
                Err(HostRefusal::NoSeat(_)) => Try::Answer(Err(OrderFail::SessionGone)),
                Err(e) => Try::NoAnswer(e.to_string()),
            }
        },
        &mut |tries, why| {
            if tries == 1 || tries.is_multiple_of(30) {
                shared.log.line(&format!("order {}: no answer yet ({why}); asked again under the same id", o.order.0));
            }
        },
    );
    match asked {
        Asked::Answer(outcome) => answered(shared, &o, outcome),
        Asked::Stopping => {}
        Asked::Unasked => {
            shared.log.line(&format!("order {} to {}: dropped, nobody asked for it in {}s", o.order.0, o.seat.0, UNASKED.as_secs()));
        }
    }
}

/// compound-sup's `failed <id> <why>`, its why read as an [`OrderFail`]; the
/// host's message is `<seat>: <why>`.
fn fail_of(said: &str) -> OrderFail {
    let why = said.rsplit_once(": ").map_or(said, |(_, w)| w).trim();
    let word = why.split_whitespace().next().unwrap_or("").replace('-', "_");
    serde_json::from_value(serde_json::Value::String(word)).unwrap_or(OrderFail::Unknown)
}

fn answered(shared: &Shared, o: &OrderDeliver, outcome: Result<At, OrderFail>) {
    let mut t = table(shared);
    if shared.stopping.load(Ordering::SeqCst) {
        // The next start asks again from the record and answers then.
        return;
    }
    let waiters = match t.orders.remove(&o.order) {
        Some(Order::InFlight { waiters, .. }) => waiters,
        _ => vec![],
    };
    let said = match outcome {
        Ok(began) => {
            let delivered = Message::OrderDelivered(OrderDelivered { order: o.order.clone(), seat: o.seat.clone() });
            let acked = Message::OrderAcked(OrderAcked { order: o.order.clone(), seat: o.seat.clone(), turn_began: began });
            emit(shared, delivered.clone(), &waiters);
            emit(shared, acked.clone(), &waiters);
            if let Some(run) = t.seats.get_mut(&o.seat).filter(|r| r.epoch == o.epoch) {
                run.turn = Some(TurnEdge::Began);
                run.last_turn = Some(began);
            }
            vec![delivered, acked]
        }
        Err(why) => {
            shared.hooks.lock().unwrap_or_else(|e| e.into_inner()).not_awaiting(&o.seat, &o.order);
            let refused = Message::OrderRefused(OrderRefused { order: o.order.clone(), seat: o.seat.clone(), why });
            emit(shared, refused.clone(), &waiters);
            vec![refused]
        }
    };
    shared.log.line(&format!("order {} to {}: {}", o.order.0, o.seat.0, said.iter().map(kind).collect::<Vec<_>>().join(", ")));
    t.orders.insert(o.order.clone(), Order::Answered(said));
    let _ = fs::remove_file(pending_path(shared, &o.order));
}

pub(crate) fn cancel(shared: &Shared, asker: Asker, c: OrderCancel) {
    let mut t = table(shared);
    match t.orders.get(&c.order) {
        Some(Order::Answered(said)) => {
            for msg in said {
                asker.send(msg.clone());
            }
        }
        Some(Order::InFlight { .. }) => asker.refuse(
            Refusal::Failed,
            format!("order {} is already with compound-sup, which owns its delivery; its answer follows", c.order.0),
        ),
        None => {
            let msg = Message::OrderRefused(OrderRefused { order: c.order.clone(), seat: c.seat.clone(), why: OrderFail::Cancelled });
            emit(shared, msg.clone(), &[asker]);
            t.orders.insert(c.order, Order::Answered(vec![msg]));
        }
    }
}

// ---------------------------------------------------------------- seats and seat.read

/// `compound-sup vitals <socket>`: its lines when the session answers.
fn vitals(sup: &Path, socket: &Path) -> Option<String> {
    let out = Command::new(sup).arg("vitals").arg(socket).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// `ps -A -o pid=,ppid=,rss=,comm=`, read.
fn rows(ps: &str) -> Vec<(u32, u32, u64, String)> {
    ps.lines()
        .filter_map(|l| {
            let mut w = l.split_whitespace();
            let pid = w.next()?.parse().ok()?;
            let ppid = w.next()?.parse().ok()?;
            let rss = w.next()?.parse().ok()?;
            let comm = w.collect::<Vec<_>>().join(" ");
            Some((pid, ppid, rss, comm))
        })
        .collect()
}

/// A seat's rss in bytes and its shells, out of the one `ps`.
fn measure(rows: &[(u32, u32, u64, String)], root: u32) -> (u64, u32) {
    let mut tree = vec![root];
    let mut i = 0;
    while i < tree.len() {
        let parent = tree[i];
        tree.extend(rows.iter().filter(|r| r.1 == parent && !tree.contains(&r.0)).map(|r| r.0).collect::<Vec<_>>());
        i += 1;
    }
    let mine: Vec<&(u32, u32, u64, String)> = rows.iter().filter(|r| tree.contains(&r.0)).collect();
    let rss = mine.iter().map(|r| r.2 * 1024).sum();
    let shells = mine
        .iter()
        .filter(|r| r.0 != root)
        .filter(|r| {
            let base = r.3.rsplit('/').next().unwrap_or("").trim_start_matches('-');
            SHELLS.contains(&base)
        })
        .count() as u32;
    (rss, shells)
}

pub(crate) fn list(shared: &Shared, asker: Asker) {
    struct Look {
        seat: SeatId,
        epoch: Epoch,
        pid: u32,
        socket: PathBuf,
        stopping: bool,
        turn: Option<TurnEdge>,
        last_turn: Option<At>,
        last_word: Option<String>,
    }
    let looks: Vec<Look> = table(shared)
        .seats
        .values()
        .map(|r| Look {
            seat: r.started.seat.clone(),
            epoch: r.epoch,
            pid: r.pid,
            socket: r.socket.clone(),
            stopping: r.stopping.is_some(),
            turn: r.turn,
            last_turn: r.last_turn,
            last_word: r.last_word.clone(),
        })
        .collect();
    // The turn as the seat's hooks last said, over the order's ack (wsp-038):
    // an ack says a turn began and nothing ever says it ended, and a turn the
    // person started at the pane has no ack at all. Read after the table is let
    // go, since an order's answer takes the hooks while it holds the table.
    let heard: Vec<Option<TurnEdge>> = {
        let fold = shared.hooks.lock().unwrap_or_else(|e| e.into_inner());
        looks.iter().map(|l| fold.turn(&l.seat, l.epoch)).collect()
    };
    let looks: Vec<Look> = looks.into_iter().zip(heard).map(|(l, h)| Look { turn: h.or(l.turn), ..l }).collect();
    let ps = if looks.is_empty() { Vec::new() } else { host(shared).table("pid=,ppid=,rss=,comm=", false).map(|t| rows(&t)).unwrap_or_default() };
    let sup = sup_path(shared);
    let mut seats = Vec::new();
    for l in looks {
        let answers = sup.as_deref().and_then(|s| vitals(s, &l.socket)).is_some();
        // A pid that runs is not the session's once its socket file is gone:
        // after a restart the number is reused (wsp-094), and a seat read
        // `starting` on it would stay so for good.
        let running = ps.iter().any(|r| r.0 == l.pid) && (l.socket.as_os_str().is_empty() || l.socket.exists());
        if !answers && !running && !l.stopping && !ps.is_empty() {
            // Its session is gone and nothing said so: it ended.
            ended(shared, &l.seat, l.epoch, vec![], vec![]);
            continue;
        }
        let state = if l.stopping {
            SeatState::Stopping
        } else if l.turn == Some(TurnEdge::Began) {
            SeatState::Working
        } else if !answers {
            SeatState::Starting
        } else {
            SeatState::Idle
        };
        let (rss_bytes, shells) = measure(&ps, l.pid);
        seats.push(SeatRow { seat: l.seat, epoch: l.epoch, state, rss_bytes, shells, last_turn: l.last_turn, last_word: l.last_word });
    }
    // The host's facts, as the last beat read them: one reply carries both.
    let host = match shared.last_beat.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|f| &f.msg) {
        Some(Message::Beat(b)) => b.host.clone(),
        _ => None,
    };
    asker.send(Message::SeatsList(SeatsList { seats, host }));
}

pub(crate) fn read(shared: &Shared, asker: Asker, r: SeatRead) {
    let found = table(shared).seats.get(&r.seat).map(|s| (s.epoch, s.render.clone()));
    let Some((epoch, render)) = found else { return asker.refuse(Refusal::NoSeat, format!("this manager runs no seat {}", r.seat.0)) };
    let Some(render) = render else { return asker.refuse(Refusal::Failed, format!("seat {} has no render socket", r.seat.0)) };
    match host(shared).read_screen(&render) {
        Ok(text) => asker.send(Message::SeatScreen(SeatScreen { seat: r.seat, epoch, text })),
        Err(e) => asker.refuse(Refusal::Failed, format!("seat {}'s screen could not be read: {e}", r.seat.0)),
    }
}

// ---------------------------------------------------------------- restart

/// Rebuild the table at start: the journal's seats and answers, joined by label
/// to the sessions in `<exec_dir>/run`; then ask again what was asked and not
/// answered. Runs before any client is served.
pub(crate) fn adopt(shared: &Arc<Shared>) {
    let frames = {
        let journal = shared.journal.lock().unwrap_or_else(|e| e.into_inner());
        match journal.after(None) {
            Ok((frames, _)) => frames,
            Err(e) => {
                shared.log.line(&format!("the journal could not be read to adopt seats: {e}"));
                return;
            }
        }
    };
    let mut live: BTreeMap<SeatId, SeatStarted> = BTreeMap::new();
    let mut t = table(shared);
    for f in frames {
        match f.msg {
            Message::SeatStarted(s) => {
                let e = t.epochs.entry(s.seat.clone()).or_insert(s.epoch);
                *e = (*e).max(s.epoch);
                if keyed(&s.key) {
                    t.keys.insert(s.key.clone(), KeyState::Running(s.seat.clone()));
                }
                live.insert(s.seat.clone(), s);
            }
            Message::SeatStopped(s) => {
                if let Some(started) = live.get(&s.seat).filter(|l| l.epoch == s.epoch) {
                    if keyed(&started.key) {
                        t.keys.insert(started.key.clone(), KeyState::Ended(s.seat.clone(), s.epoch));
                    }
                    live.remove(&s.seat);
                }
            }
            Message::OrderDelivered(OrderDelivered { ref order, .. })
            | Message::OrderAcked(OrderAcked { ref order, .. })
            | Message::OrderRefused(OrderRefused { ref order, .. }) => {
                let order = order.clone();
                match t.orders.entry(order).or_insert_with(|| Order::Answered(vec![])) {
                    Order::Answered(said) => said.push(f.msg),
                    Order::InFlight { .. } => {}
                }
            }
            _ => {}
        }
    }

    // The sessions, by their labels: its own run directory's, and the
    // in-process host's, where a seat started before the switch stands.
    let sup = sup_path(shared);
    let mut sessions: BTreeMap<SeatId, PathBuf> = BTreeMap::new();
    let mut strays: BTreeMap<SeatId, PathBuf> = BTreeMap::new();
    let mut twice: std::collections::BTreeSet<SeatId> = std::collections::BTreeSet::new();
    let own = shared.run_dir();
    for dir in std::iter::once(&own).chain(&shared.cfg.inproc_runs) {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("sock") {
                continue;
            }
            let Ok(label) = fs::read_to_string(path.with_extension("label")) else { continue };
            let seat = SeatId(label.trim().to_string());
            if seat.0.is_empty() || sessions.contains_key(&seat) || twice.contains(&seat) {
                continue;
            }
            if !live.contains_key(&seat) && *dir == own {
                shared.log.line(&format!("{}: labelled {}, which the journal has not running here; left alone", path.display(), seat.0));
                continue;
            }
            if sup.as_deref().and_then(|s| vitals(s, &path)).is_none() {
                continue;
            }
            if live.contains_key(&seat) {
                sessions.insert(seat, path);
            } else if let Some(first) = strays.remove(&seat) {
                // Two sessions under one label (a bare shell not yet replaced):
                // which is the seat is not this scan's to guess.
                shared.log.line(&format!("seat {}: {} and {} both answer; left alone", seat.0, first.display(), path.display()));
                twice.insert(seat);
            } else {
                strays.insert(seat, path);
            }
        }
    }
    let mut gone = Vec::new();
    for (seat, started) in live {
        match sessions.remove(&seat) {
            Some(socket) => {
                let render = started.sockets.get(1).map(PathBuf::from);
                shared.log.line(&format!("seat {} adopted (epoch {}, pid {}, {})", seat.0, started.epoch.0, started.pid, socket.display()));
                t.seats.insert(seat.clone(), running(started, socket, render));
            }
            None => gone.push(started),
        }
    }
    // Started by the in-process host, so not in the journal: adopted under a
    // new epoch, and its `seat.started` journalled, so the next restart joins
    // it by label as it does its own. Its row is not the manager's to know:
    // the key goes out empty, so the daemon's fold writes no binding and no
    // claim for it, and no spawn's key is held for it.
    let mut found = Vec::new();
    if !strays.is_empty() {
        let ps = host(shared).table("pid=,ppid=,command=", false).unwrap_or_default();
        let name = sup.as_deref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        for (seat, socket) in strays {
            let pid = match sup_of(&ps, &name, &seat)[..] {
                [pid] => pid,
                [] => {
                    shared.log.line(&format!("{}: seat {} answers, and no compound-sup of it is running; left alone", socket.display(), seat.0));
                    continue;
                }
                ref pids => {
                    shared.log.line(&format!("{}: seat {} has compound-sups {pids:?}; left alone", socket.display(), seat.0));
                    continue;
                }
            };
            let epoch = Epoch(t.epochs.get(&seat).map_or(1, |e| e.0 + 1));
            let render = socket.with_extension("rsock");
            let started = SeatStarted {
                key: adopted_key(),
                seat: seat.clone(),
                epoch,
                pid,
                sockets: vec![socket.display().to_string(), render.display().to_string()],
            };
            shared.log.line(&format!("seat {} adopted from the in-process host (epoch {}, pid {pid}, {})", seat.0, epoch.0, socket.display()));
            t.epochs.insert(seat.clone(), epoch);
            t.seats.insert(seat, running(started.clone(), socket, Some(render)));
            found.push(started);
        }
    }
    // Asked and not answered before the restart.
    let mut again = Vec::new();
    for entry in fs::read_dir(shared.cfg.exec_dir.join(ORDERS_DIR)).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Some(o) = fs::read(&path).ok().and_then(|b| serde_json::from_slice::<OrderDeliver>(&b).ok()) else {
            shared.log.line(&format!("{}: an order record this build cannot read; left", path.display()));
            continue;
        };
        if matches!(t.orders.get(&o.order), Some(Order::Answered(said)) if !said.is_empty()) {
            // Answered and journalled; only the record's removal was lost.
            let _ = fs::remove_file(&path);
            continue;
        }
        t.orders.insert(o.order.clone(), Order::InFlight { waiters: vec![], asked: Instant::now() });
        again.push(o);
    }
    drop(t);

    for started in gone {
        // Put back so `ended` finds it: it ended while the manager was down.
        let mut t = table(shared);
        let socket = started.sockets.first().map(PathBuf::from).unwrap_or_default();
        t.seats.insert(started.seat.clone(), running(started.clone(), socket, None));
        drop(t);
        shared.log.line(&format!("seat {} (epoch {}) ended while the manager was down", started.seat.0, started.epoch.0));
        ended(shared, &started.seat, started.epoch, vec![], vec![]);
    }
    for started in found {
        emit(shared, Message::SeatStarted(started), &[]);
    }
    for o in again {
        shared.log.line(&format!("order {} to {}: asked again under the same id", o.order.0, o.seat.0));
        let shared = shared.clone();
        std::thread::spawn(move || ask(&shared, o));
    }
}

/// A seat found running at start, as the table holds it.
fn running(started: SeatStarted, socket: PathBuf, render: Option<PathBuf>) -> Running {
    Running {
        key: started.key.clone(),
        epoch: started.epoch,
        pid: started.pid,
        socket,
        render,
        spec: adopted_spec(&started),
        started,
        stopping: None,
        exit: None,
        turn: None,
        last_turn: None,
        last_word: None,
    }
}

/// The compound-sups that run `seat`, from a `pid=,ppid=,command=` table:
/// the processes whose command is `<sup> spawn … --label <seat>`. compound-sup
/// daemonizes once, so its pid leads the session's group for its whole life;
/// the in-process host stops it by that group. One is the seat's; more is a
/// seat this scan cannot tell apart.
///
/// A match whose parent is a match is not a second session (wsp-081): a child
/// the sup has forked and not yet `exec`ed carries the sup's own command line
/// until it does. Under load that window is wide enough for one `ps` to land in
/// it, and a seat was then refused as having two compound-sups, its own and its
/// own fork.
fn sup_of(ps: &str, sup: &str, seat: &SeatId) -> Vec<u32> {
    let found: Vec<(u32, u32)> = ps
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let pid = words.next()?.parse().ok()?;
            let ppid = words.next()?.parse().ok()?;
            // Its own flags only: the agent's argv after `--` names no seat.
            let words: Vec<&str> = words.take_while(|w| *w != "--").collect();
            let is_sup = words.iter().take_while(|w| **w != "spawn").any(|w| {
                let base = w.rsplit('/').next().unwrap_or(w);
                base == "compound-sup" || (!sup.is_empty() && base == sup)
            });
            let spawns = words.contains(&"spawn");
            let labelled = words.windows(2).any(|w| w[0] == "--label" && w[1] == seat.0);
            (is_sup && spawns && labelled).then_some((pid, ppid))
        })
        .collect();
    found.iter().filter(|(_, ppid)| !found.iter().any(|(pid, _)| pid == ppid)).map(|(pid, _)| *pid).collect()
}

/// The key an adopted seat goes out under: no row, since the in-process host
/// that started it kept its row in the daemon's store, not in a key.
fn adopted_key() -> Key {
    Key { row: RowId(String::new()), attempt: 0 }
}

/// Whether `key` names a spawn: an adopted seat's names none, and is not held
/// in the key table, where every adopted seat's would be the same key.
fn keyed(key: &Key) -> bool {
    !key.row.0.is_empty()
}

/// An adopted seat's spawn arguments are not in the journal; a retry of its
/// key is answered by key and seat alone.
fn adopted_spec(started: &SeatStarted) -> SeatSpawn {
    SeatSpawn {
        key: started.key.clone(),
        seat: started.seat.clone(),
        agent: wsp_host_api::AgentSpec { argv: vec![], env: vec![], kind: String::new(), model: None },
        workdir: Workdir::Cwd(String::new()),
        gate: Gate::None,
        first_order: None,
    }
}

/// Whether this is an adopted seat's spec, whose arguments were not kept.
fn is_adopted(spec: &SeatSpawn) -> bool {
    spec.agent.argv.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fail_why_is_read_from_the_hosts_message() {
        assert_eq!(fail_of("cpd-1: busy"), OrderFail::Busy);
        assert_eq!(fail_of("cpd-1: no_composer seen in 30s"), OrderFail::NoComposer);
        assert_eq!(fail_of("cpd-1: session-gone"), OrderFail::SessionGone);
        assert_eq!(fail_of("cpd-1: teleported"), OrderFail::Unknown);
    }

    #[test]
    fn rss_and_shells_come_from_one_table() {
        let ps = "  10   1  1000 /usr/local/bin/compound-sup\n  11  10  2000 claude\n  12  11   100 /bin/zsh\n  13  12    50 -zsh\n  14   1  9999 other\n";
        let rows = rows(ps);
        assert_eq!(measure(&rows, 10), ((1000 + 2000 + 100 + 50) * 1024, 2));
        assert_eq!(measure(&rows, 99), (0, 0));
    }

    #[test]
    fn an_in_process_seat_is_found_by_its_supervisors_label() {
        let ps = "  10   1 /usr/local/bin/compound-sup spawn --label cpd-1 --agent claude -- claude\n  \
                  11  10 claude --label cpd-2\n  \
                  12   1 /bin/sh /tmp/wm-x.sup spawn --label cpd-2 --cwd / -- sleep 1\n  \
                  13   1 /usr/local/bin/compound-sup spawn --label cpd-10 -- claude\n  \
                  14   1 /usr/local/bin/compound-sup spawn --cwd / -- claude --label cpd-4\n";
        assert_eq!(sup_of(ps, "", &SeatId("cpd-1".into())), vec![10]);
        assert_eq!(sup_of(ps, "wm-x.sup", &SeatId("cpd-2".into())), vec![12]);
        assert_eq!(sup_of(ps, "", &SeatId("cpd-2".into())), Vec::<u32>::new());
        assert_eq!(sup_of(ps, "", &SeatId("cpd-3".into())), Vec::<u32>::new());
        let twice = format!("{ps}  15   1 /usr/local/bin/compound-sup spawn --label cpd-1 -- sh\n");
        assert_eq!(sup_of(&twice, "", &SeatId("cpd-1".into())), vec![10, 15], "both, for the caller to refuse");
        assert_eq!(sup_of(ps, "", &SeatId("cpd-4".into())), Vec::<u32>::new(), "a label in the agent's argv is not the session's");
        // wsp-081: the sup's fork, caught before its `exec`, reads as the sup.
        let forking = format!("{ps}  16  10 /usr/local/bin/compound-sup spawn --label cpd-1 --agent claude -- claude\n");
        assert_eq!(sup_of(&forking, "", &SeatId("cpd-1".into())), vec![10], "its own fork is not a second sup");
        let both = format!("{twice}  16  15 /usr/local/bin/compound-sup spawn --label cpd-1 -- sh\n");
        assert_eq!(sup_of(&both, "", &SeatId("cpd-1".into())), vec![10, 15], "two sups still refused, a fork of either aside");
    }

    /// A clock the test winds: `rest` moves it and returns at once.
    struct Wound(std::cell::Cell<Instant>);

    impl Clock for Wound {
        fn now(&self) -> Instant {
            self.0.get()
        }
        fn rest(&self, d: Duration) {
            self.0.set(self.0.get() + d);
        }
    }

    fn s(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    /// wsp-109 R1: 1 s, doubling, at most 60 s.
    #[test]
    fn the_gap_between_asks_doubles_from_one_second_to_sixty() {
        let gaps: Vec<Duration> = (1..=9).map(ask_again_after).collect();
        assert_eq!(gaps, vec![s(1), s(2), s(4), s(8), s(16), s(32), s(60), s(60), s(60)]);
        assert_eq!(ask_again_after(u32::MAX), s(60), "no overflow at any count");
    }

    /// wsp-109 R1 and R3: a supervisor that answers nothing at once, asked
    /// about by nobody, is run 20 times (at 0, 1, 3, 7, 15, 31, 63 s, then
    /// every 60 s) and dropped at 903 s, not run once a second forever.
    #[test]
    fn a_supervisor_that_never_answers_is_run_twenty_times_then_dropped_unasked() {
        let began = Instant::now();
        let clock = Wound(std::cell::Cell::new(began));
        let runs = std::cell::Cell::new(0u32);
        let asked = ask_until(
            &clock,
            &|| false,
            &mut |at| at.saturating_duration_since(began) >= UNASKED,
            &mut || {
                runs.set(runs.get() + 1);
                Try::NoAnswer("compound-sup deliver: sup: internal error".into())
            },
            &mut |_, _| {},
        );
        assert_eq!(asked, Asked::Unasked);
        assert_eq!(runs.get(), 20);
        assert_eq!(clock.now() - began, s(903));
    }

    /// wsp-109 R3: a supervisor that hangs (each run waits out `DELIVER_WAIT`)
    /// is dropped too: 10 runs, at 903 s.
    #[test]
    fn a_hanging_supervisor_is_dropped_once_nobody_asks() {
        let began = Instant::now();
        let clock = Wound(std::cell::Cell::new(began));
        let runs = std::cell::Cell::new(0u32);
        let asked = ask_until(
            &clock,
            &|| false,
            &mut |at| at.saturating_duration_since(began) >= UNASKED,
            &mut || {
                runs.set(runs.get() + 1);
                clock.rest(DELIVER_WAIT);
                Try::NoAnswer("delivery still pending after 60s".into())
            },
            &mut |_, _| {},
        );
        assert_eq!(asked, Asked::Unasked);
        assert_eq!(runs.get(), 10);
        assert_eq!(clock.now() - began, s(903));
    }

    /// wsp-109 R2: an order asked about again on every run outlives 900 s and
    /// is answered when compound-sup answers.
    #[test]
    fn an_order_asked_about_again_is_kept_past_900s() {
        let began = Instant::now();
        let clock = Wound(std::cell::Cell::new(began));
        let last = std::cell::Cell::new(began);
        let asked = ask_until(
            &clock,
            &|| false,
            &mut |at| at.saturating_duration_since(last.get()) >= UNASKED,
            &mut || {
                if clock.now() - began >= s(1200) {
                    return Try::Answer(Ok(At(7)));
                }
                last.set(clock.now());
                Try::NoAnswer("no answer yet".into())
            },
            &mut |_, _| {},
        );
        assert_eq!(asked, Asked::Answer(Ok(At(7))));
        assert!(clock.now() - began >= s(1200));
    }

    /// wsp-109 R1 and R6: an answer ends the asking at once, and so does a stop.
    #[test]
    fn an_answer_or_a_stop_ends_the_asking() {
        let clock = Wound(std::cell::Cell::new(Instant::now()));
        let runs = std::cell::Cell::new(0u32);
        let refused = ask_until(&clock, &|| false, &mut |_| false, &mut || Try::Answer(Err(OrderFail::Busy)), &mut |_, _| {});
        assert_eq!(refused, Asked::Answer(Err(OrderFail::Busy)));
        let stopped = ask_until(
            &clock,
            &|| runs.get() >= 3,
            &mut |_| false,
            &mut || {
                runs.set(runs.get() + 1);
                Try::NoAnswer("no answer yet".into())
            },
            &mut |_, _| {},
        );
        assert_eq!(stopped, Asked::Stopping);
        assert_eq!(runs.get(), 3);
    }

    /// wsp-697: a re-ask after the drop starts fresh. `deliver`'s table steps
    /// (`known`, then `begin`) are driven on the wound clock; `deliver` itself
    /// is not, as it needs a whole `Shared` and a running seat, and spawns
    /// `ask` on the wall clock with a real supervisor.
    #[test]
    fn a_re_ask_after_the_drop_starts_a_new_order_with_a_fresh_run_and_stamp() {
        let began = Instant::now();
        let clock = Wound(std::cell::Cell::new(began));
        let id = OrderId("o-1".into());
        let table = std::cell::RefCell::new(Table::default());
        assert!(known(&mut table.borrow_mut(), &id, Asker::nobody(), clock.now()).is_some(), "not in the table: new");
        begin(&mut table.borrow_mut(), &id, Asker::nobody(), clock.now());

        let run_to_drop = |from: Instant| {
            let runs = std::cell::Cell::new(0u32);
            let asked = ask_until(
                &clock,
                &|| false,
                &mut |at| forget_unasked(&mut table.borrow_mut(), &id, at),
                &mut || {
                    runs.set(runs.get() + 1);
                    Try::NoAnswer("compound-sup deliver: sup: internal error".into())
                },
                &mut |_, _| {},
            );
            assert_eq!(asked, Asked::Unasked);
            assert_eq!(clock.now() - from, s(903));
            runs.get()
        };
        assert_eq!(run_to_drop(began), 20);
        assert!(!table.borrow().orders.contains_key(&id), "dropped: out of the table");

        // Later, an ask under the same id finds nothing and starts afresh.
        clock.rest(s(100));
        let second = clock.now();
        let asker = known(&mut table.borrow_mut(), &id, Asker::nobody(), second).expect("gone: the ask is new, not joined");
        begin(&mut table.borrow_mut(), &id, asker, second);
        match table.borrow().orders.get(&id) {
            Some(Order::InFlight { waiters, asked }) => {
                assert_eq!(waiters.len(), 1, "a new order: no waiter of the dropped one");
                assert_eq!(*asked, second, "its own stamp, not the dropped order's");
                assert!(second.saturating_duration_since(began) > UNASKED, "the old stamp is older than UNASKED");
            }
            _ => panic!("the re-ask is in flight"),
        }
        assert!(!forget_unasked(&mut table.borrow_mut(), &id, second + s(899)), "the fresh stamp is not yet unasked");
        assert_eq!(run_to_drop(second), 20, "a fresh run: 20 runs and dropped 903 s on, as the first");
        assert!(!table.borrow().orders.contains_key(&id));
    }

    /// wsp-109 R3 and R5: only an order in flight and unasked for 900 s is
    /// taken out; one asked again meanwhile (`joined`) is kept.
    #[test]
    fn only_an_order_nobody_asked_about_for_900s_is_forgotten() {
        let began = Instant::now();
        let mut t = Table::default();
        let id = OrderId("o-1".into());
        t.orders.insert(id.clone(), Order::InFlight { waiters: vec![], asked: began });
        assert!(!forget_unasked(&mut t, &id, began + s(899)), "asked 899 s ago: kept");
        assert!(t.orders.contains_key(&id));

        // Asked again at 600 s: 900 s from then, not from the first ask.
        let asker = Asker { client: None, out: None, req: None };
        if let Some(Order::InFlight { waiters, asked }) = t.orders.get_mut(&id) {
            joined(waiters, asked, asker, began + s(600));
        }
        assert!(!forget_unasked(&mut t, &id, began + s(1000)), "asked again 400 s ago: kept");
        assert!(matches!(t.orders.get(&id), Some(Order::InFlight { waiters, .. }) if waiters.len() == 1));
        assert!(forget_unasked(&mut t, &id, began + s(1500)), "900 s since the last ask: gone");
        assert!(!t.orders.contains_key(&id));

        let done = OrderId("o-2".into());
        t.orders.insert(done.clone(), Order::Answered(vec![]));
        assert!(!forget_unasked(&mut t, &done, began + s(10_000)), "an answered order is never forgotten");
        assert!(t.orders.contains_key(&done));
        assert!(!forget_unasked(&mut t, &OrderId("o-3".into()), began + s(10_000)), "nor one not there");
    }
}
