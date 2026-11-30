//! `wsp agent enable|disable|status`: the person's side of their own agent on
//! this wsp (docs/personal-agents.md, "Phase 1 on the hub"; wsp-878).
//!
//! These write and read the setting ([`wsp_store::agent_seat::Setting`], beside
//! the seat's record so the engine's reconciler can read both) and seat
//! nothing: the seat is the keep-alive's (`crate::repair`'s, which launches
//! `wsp agent seat --key <key>`, [`crate::cmd_spawn::seat_agent`]). `disable`
//! ends a recorded seat at its next idle and clears the record. `status` only
//! reads the record, so it says what was seated, not whether that pane still
//! answers.
//!
//! `enable --ask-after SECS` sets this wsp's bound on an ask nobody answers
//! (wsp-879): how long it may sit at `delivered` in the agent's inbox before
//! the keep-alive queues it for the person
//! ([`crate::repair::queue_unanswered_asks`]). Unset, it is
//! [`agent_seat::DEFAULT_ASK_AFTER`].
//!
//! `status` also says the agent's safeguards (wsp-990): the hop limit past
//! which its `wsp reply` queues a thread for the person
//! ([`crate::cmd_message::HOP_LIMIT`]), and the day's turns and spend against
//! their caps, read through [`crate::addon::SharedWork::agent_usage`] (the
//! person's count across their machines, or this machine's standalone).
//!
//! The seat is started under a harness profile (wsp-1072; docs/personal-agents.md,
//! Q1): its harness may read and write only the seat's own scratch and run
//! only `wsp`, so the store, the state directory and every project root are
//! outside it by not being allowed, and wsp's refusals of what the mandate
//! does not allow (wsp-649) are the only way it reaches a row. [`profile`]
//! renders it for the seat's kind; `status` says the one it was started under.

use std::path::{Path, PathBuf};

use serde_json::json;
use wsp_store::agent_seat::{self, AgentSeat, Setting};

use crate::agent_commands::ProfileForm;
use crate::base::args::Args;
use crate::store::Store;

const USAGE: &str =
    "usage: wsp agent enable [--kind K] [--model M] [--effort E] [--ask-after SECS] | wsp agent disable | wsp agent status [--json]";

/// What a verb says and the code it exits with: stdout for 0, stderr otherwise.
type Said = (String, i32);

/// The three verbs, `args.rest` still starting with the one asked for, and
/// the daemon's `seat --key K`, which says its own lines.
pub fn run(store: &Store, args: &Args) -> i32 {
    if args.rest.first().map(String::as_str) == Some("seat") {
        return match (args.get("key").filter(|k| !k.is_empty()), args.rest.len()) {
            (Some(key), 1) => crate::cmd_spawn::seat_agent(store, &key),
            _ => {
                eprintln!("wsp agent seat: usage: wsp agent seat --key K — the daemon's start of the agent seat, under the key it claimed");
                2
            }
        };
    }
    let (text, code) = answer(store, args);
    match code {
        0 => println!("{text}"),
        _ => eprintln!("{text}"),
    }
    code
}

fn answer(store: &Store, args: &Args) -> Said {
    let verb = args.rest.first().map(String::as_str).unwrap_or_default();
    if let Some(extra) = args.rest.get(1) {
        return (format!("wsp agent {verb}: unexpected `{extra}` — {USAGE}"), 2);
    }
    match verb {
        "enable" => enable(store, args),
        "disable" => disable(store, crate::cycle::seats()),
        "status" => status(store, args.json()),
        _ => (format!("wsp agent: {USAGE}"), 2),
    }
}

/// The policy line `--kind`, `--model` and `--effort` name, or `None` where
/// none was given. Any one of them replaces the whole choice, so a model never
/// outlives the kind it was named for; the kind left unsaid is the default's.
fn chosen(args: &Args) -> Result<Option<String>, String> {
    let (kind, model, effort) = (args.get("kind"), args.get("model"), args.get("effort"));
    if kind.is_none() && model.is_none() && effort.is_none() {
        return Ok(None);
    }
    for (flag, value) in [("kind", &kind), ("model", &model), ("effort", &effort)] {
        if value.as_deref().is_some_and(|v| v.is_empty() || v.contains(char::is_whitespace)) {
            return Err(format!("--{flag} takes one word"));
        }
    }
    let kind = kind.unwrap_or_else(|| Setting::default().policy().kind);
    if kind == crate::model::MANUAL {
        return Err(format!("--kind {kind} runs nothing — `wsp agent disable` turns the agent off"));
    }
    let efforts = crate::agent_kind::efforts_of(&kind);
    if let Some(e) = effort.as_deref().filter(|e| !efforts.contains(e)) {
        return Err(match efforts.is_empty() {
            true => format!("kind `{kind}` takes no --effort"),
            false => format!("--effort {e}: kind `{kind}` takes {}", efforts.join("|")),
        });
    }
    // The line is read back by word: an effort word there is the effort.
    if let Some(m) = model.as_deref().filter(|m| efforts.contains(m)) {
        return Err(format!("--model {m} is an effort of `{kind}` — pass it as --effort"));
    }
    Ok(Some([Some(kind), model, effort].into_iter().flatten().collect::<Vec<_>>().join(" ")))
}

/// The bound `--ask-after` names, in seconds, or `None` where it was not given.
fn ask_after(args: &Args) -> Result<Option<i64>, String> {
    match args.get("ask-after") {
        None => Ok(None),
        Some(v) => match v.trim().parse::<i64>() {
            Ok(n) if n > 0 => Ok(Some(n)),
            _ => Err(format!("--ask-after {v}: a number of seconds above 0 (the default is {})", agent_seat::DEFAULT_ASK_AFTER)),
        },
    }
}

fn enable(store: &Store, args: &Args) -> Said {
    let chosen = match chosen(args) {
        Ok(c) => c,
        Err(why) => return (format!("wsp agent enable: {why}"), 2),
    };
    let bound = match ask_after(args) {
        Ok(b) => b,
        Err(why) => return (format!("wsp agent enable: {why}"), 2),
    };
    let Some(user) = crate::address::logged_in_user() else {
        return ("wsp agent enable: not logged in to a hub, and the agent speaks as your login — `wsp login` first".into(), 1);
    };
    let written = agent_seat::update_setting(store, |s| {
        s.enabled = true;
        if chosen.is_some() {
            s.agent = chosen;
        }
        if bound.is_some() {
            s.ask_after = bound;
        }
    });
    match written {
        Ok(s) => (format!("agent:{user} enabled on this wsp, runs on {}", runs_on(&s)), 0),
        Err(e) => (format!("wsp agent enable: the setting was not written: {e}"), 1),
    }
}

/// Turn the agent off, and end its seat at the seat's next idle: the record
/// is cleared once that is arranged, so the pane stops speaking as the agent.
/// An ending that could not be arranged is said, and the keep-alive tries it
/// again on its next pass, since nothing owes the seat any more.
fn disable(store: &Store, seats: &dyn crate::cycle::Seats) -> Said {
    let was = agent_seat::setting(store).enabled;
    if was {
        if let Err(e) = agent_seat::update_setting(store, |s| s.enabled = false) {
            return (format!("wsp agent disable: the setting was not written: {e}"), 1);
        }
    }
    let said = if was { "the agent is disabled on this wsp" } else { "the agent is already disabled on this wsp" };
    match crate::repair::end_agent_seat(store, seats, "the agent was disabled") {
        None => (said.into(), 0),
        Some(Ok(pane)) => (format!("{said}; its seat {pane} ends at its next idle"), 0),
        Some(Err(e)) => (format!("{said}, but its seat's ending could not be arranged: {e} — the daemon tries again"), 1),
    }
}

/// The bound on an unanswered ask, as `status` says it.
/// The agent seat's harness profile: what its kind's runtime is started with
/// so that the harness reads and writes only `scratch` and runs only `wsp`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub form: ProfileForm,
    /// The one directory the harness may read and write: the seat's
    /// `$WSP_SCRATCH`.
    pub scratch: PathBuf,
    /// The file's contents, in the kind's own form.
    pub text: String,
}

impl Profile {
    /// The file it is written to, under the state directory and so outside
    /// what it allows: a profile in the scratch would be one the agent could
    /// edit.
    pub fn path(&self, state: &Path) -> PathBuf {
        let file = match self.form {
            ProfileForm::ClaudeSettings => "claude-settings.json",
            ProfileForm::PiExtension => "pi-extension.ts",
        };
        state.join("agent-profile").join(file)
    }

    /// The one line `wsp agent status` says it in.
    pub fn line(&self) -> String {
        let form = match self.form {
            ProfileForm::ClaudeSettings => "a Claude Code settings file",
            ProfileForm::PiExtension => "a pi extension",
        };
        format!("reads and writes only {}, runs only wsp ({form})", self.scratch.display())
    }
}

/// The profile the agent seat of `kind` is started under, or why that kind
/// cannot run the agent: it has no way to hold one
/// ([`crate::agent_commands::Kind::profile_form`]).
///
/// **Allowed, never denied by name.** Each form says what the harness may do
/// and refuses the rest, so the store, the state directory (which holds the
/// scratch, one level down) and every project root are outside it without
/// being named. The one thing either form takes away by rule is the directory
/// the seat stands in, a project's root, which each runtime would otherwise
/// read freely; it is said as "here" (`./**`), not by its path.
pub fn profile(kind: &str, scratch: &Path) -> Result<Profile, String> {
    let form = crate::agent_commands::of(kind).profile_form().ok_or_else(|| {
        format!(
            "the agent runs on {kind}, which has no way to hold the seat's profile \
             (read and write only its scratch, run only wsp) - `wsp agent enable --kind claude` or `--kind pi`"
        )
    })?;
    let text = match form {
        ProfileForm::ClaudeSettings => claude_settings(scratch),
        ProfileForm::PiExtension => pi_extension(scratch),
    };
    Ok(Profile { form, scratch: scratch.to_path_buf(), text })
}

/// Claude Code's form: permission rules, under `dontAsk` so a tool call they
/// do not allow is refused rather than asked about at a pane nobody watches.
///
/// Measured against Claude Code 2.1.332 on 2026-11-29 (`claude -p --settings`
/// with [`crate::agent_commands::CLAUDE_PROFILE`]), in a directory standing
/// for the project root: a read and a write under the scratch went through,
/// a read and a write anywhere else were refused, `wsp --version` ran, and
/// `cat`, alone or after `wsp … &&`, was refused. Two findings shaped it:
///
/// - **`dontAsk` still reads where it stands.** Without the deny, the
///   directory the session started in read freely. `Read(./**)` and
///   `Edit(./**)` close it, and a deny beats every allow.
/// - **`Write(path)` is never matched**: Claude Code says so at the start and
///   names `Edit(path)`, which covers every tool that writes a file. So the
///   `Edit` rule is what lets `Write` write in the scratch.
fn claude_settings(scratch: &Path) -> String {
    // An absolute path is `//path` in a rule; `/path` is the settings file's.
    let under = format!("/{}/**", scratch.display());
    let rules = json!({
        "permissions": {
            "defaultMode": "dontAsk",
            "disableBypassPermissionsMode": "disable",
            "allow": [format!("Read({under})"), format!("Edit({under})"), "Bash(wsp)", "Bash(wsp *)"],
            "deny": ["Read(./**)", "Edit(./**)"],
        }
    });
    format!("{rules:#}\n")
}

/// pi's form: an extension that blocks every tool call the profile does not
/// allow, since pi asks nothing before a call (its `docs/security.md`). With
/// [`crate::agent_commands::PI_PROFILE`] only `read`, `edit`, `write` and
/// `bash` exist; this lets the first three touch only paths under the scratch
/// (resolved through links, from the directory pi stands in) and the fourth
/// run only `wsp`, with nothing the shell would expand or chain.
///
/// Measured against pi 1.7.0 on 2026-11-29 (`pi -p` with
/// [`crate::agent_commands::PI_PROFILE`] and this file as `-e`, on
/// `mistral/mistral-small-latest`): a read and a write under the scratch went
/// through, `wsp --version` ran, and a read of the directory it stood in, a
/// read elsewhere, `cat`, and `wsp --version; cat …` were each blocked with
/// the reason below. The gate's decisions were also driven directly, through
/// a link out of the scratch, `..`, `~`, an `@` prefix and `$(…)` in quotes.
fn pi_extension(scratch: &Path) -> String {
    let at = serde_json::to_string(&scratch.display().to_string()).unwrap_or_default();
    PI_EXTENSION.replace("__SCRATCH__", &at)
}

/// [`pi_extension`]'s text, with the scratch's path as a JSON string for
/// `__SCRATCH__`.
const PI_EXTENSION: &str = r#"// written by wsp at each start of the agent seat (wsp-1072); edits are lost.
// @ts-nocheck
//
// The agent seat's harness profile: read and write only the scratch, run only
// `wsp`. Every other tool call is blocked.
import { realpathSync } from "node:fs";
import { homedir } from "node:os";
import { basename, dirname, join, resolve, sep } from "node:path";

const SCRATCH = __SCRATCH__;
const FILES = new Set(["read", "edit", "write"]);

// The nearest existing ancestor through its links, with the rest appended.
function real(p) {
  const rest = [];
  let at = p;
  for (;;) {
    try {
      return join(realpathSync(at), ...rest);
    } catch {}
    const up = dirname(at);
    if (up === at) return p;
    rest.unshift(basename(at));
    at = up;
  }
}

function inScratch(path, cwd) {
  let p = String(path).replace(/^@/, "");
  if (p === "~" || p.startsWith("~/")) p = homedir() + p.slice(1);
  const root = real(resolve(SCRATCH));
  const here = real(resolve(cwd, p));
  return here === root || here.startsWith(root + sep);
}

// `wsp` and its words: nothing the shell would chain, redirect, substitute or
// glob outside quotes, and no expansion inside double quotes.
function onlyWsp(command) {
  const c = String(command).trim();
  if (!/^wsp(\s|$)/.test(c) || /[\n\r]/.test(c)) return false;
  let quote = "";
  for (const ch of c) {
    if (quote === "'") {
      if (ch === "'") quote = "";
    } else if (quote === '"') {
      if (ch === '"') quote = "";
      else if (ch === "$" || ch === "`" || ch === "\\") return false;
    } else if (ch === "'" || ch === '"') {
      quote = ch;
    } else if (";&|<>()$`\\*?[]{}".includes(ch)) {
      return false;
    }
  }
  return quote === "";
}

export default function (pi) {
  pi.on("tool_call", async (event, ctx) => {
    const input = event.input || {};
    if (FILES.has(event.toolName)) {
      const path = input.path ?? input.file_path;
      if (typeof path === "string" && inScratch(path, ctx.cwd || process.cwd())) return;
      return { block: true, reason: `the agent seat reads and writes only under ${SCRATCH}` };
    }
    if (event.toolName === "bash") {
      if (onlyWsp(input.command)) return;
      return { block: true, reason: "the agent seat runs only `wsp`, with no pipe, redirection, substitution or glob" };
    }
    return { block: true, reason: `the agent seat has no ${event.toolName} tool: it reads and writes its scratch and runs wsp` };
  });
}
"#;

fn asks_after(s: &Setting) -> String {
    match s.ask_after {
        Some(n) => format!("{n}s"),
        None => format!("{}s (default)", s.ask_bound()),
    }
}

fn runs_on(s: &Setting) -> String {
    match s.agent {
        Some(_) => s.line().to_string(),
        None => format!("{} (default)", s.line()),
    }
}

/// What `status` is told from: the setting, the seat's record, the login and
/// whether the hub connection is on.
struct State {
    setting: Setting,
    seat: Option<AgentSeat>,
    user: Option<String>,
    connected: bool,
    usage: crate::addon::AgentUsage,
}

fn status(store: &Store, json: bool) -> Said {
    let state = State {
        setting: agent_seat::setting(store),
        seat: agent_seat::read(store),
        user: crate::address::logged_in_user(),
        connected: crate::addon::get().active(store),
        usage: crate::cmd_message::usage_today(store),
    };
    match json {
        true => (status_json(&state).to_string(), 0),
        false => (status_text(&state), 0),
    }
}

fn status_json(s: &State) -> serde_json::Value {
    json!({
        "enabled": s.setting.enabled,
        "agent": s.setting.line(),
        "default": s.setting.agent.is_none(),
        "ask_after": s.setting.ask_bound(),
        "user": s.user,
        "connected": s.connected,
        "seat": s.seat.as_ref().map(|seat| json!({ "pane": seat.pane, "since": seat.since, "profile": seat.profile })),
        "hop_limit": crate::cmd_message::HOP_LIMIT,
        "usage": usage_json(&s.usage),
    })
}

/// The day's usage and its caps, as `status --json` says them.
fn usage_json(u: &crate::addon::AgentUsage) -> serde_json::Value {
    let (max_turns, max_spend) = crate::cmd_message::agent_caps(u);
    json!({
        "since": crate::util::iso_at(u.since),
        "turns": u.turns,
        "max_turns": max_turns,
        "spend_micros": u.spend_micros,
        "max_spend_micros": max_spend,
        "capped": crate::cmd_message::over_cap(u).is_some(),
    })
}

/// The safeguards' two lines (wsp-990): the hop limit, and the day's turns
/// and spend against their caps, saying where a cap is reached.
fn safeguard_lines(u: &crate::addon::AgentUsage) -> String {
    let (max_turns, max_spend) = crate::cmd_message::agent_caps(u);
    let capped = match crate::cmd_message::over_cap(u) {
        Some(_) => " — a cap is reached: what it would reply to is queued for you until the day turns (UTC)",
        None => "",
    };
    format!(
        "\nit replies at most {} agent hops in a row, then queues the thread for you\ntoday: {}/{max_turns} turns, {}/{} spend{capped}",
        crate::cmd_message::HOP_LIMIT,
        u.turns,
        crate::cmd_message::dollars(u.spend_micros),
        crate::cmd_message::dollars(max_spend)
    )
}

/// The profile the recorded seat was started under (wsp-1072), in one line.
fn profile_line(seat: &AgentSeat) -> String {
    match &seat.profile {
        Some(p) => format!("\nits harness {p}"),
        None => "\nits harness was started under no profile: it was seated before profiles, and the next seat is".into(),
    }
}

fn status_text(s: &State) -> String {
    let on = if s.setting.enabled { "enabled" } else { "disabled" };
    let seat = match &s.seat {
        Some(seat) => format!(", seat {} since {}", seat.pane, seat.since),
        None if s.setting.enabled => ", no seat".into(),
        None => String::new(),
    };
    let mut out = format!("{on}{seat}\nruns on {}", runs_on(&s.setting));
    if let Some(seat) = &s.seat {
        out.push_str(&profile_line(seat));
    }
    if s.setting.enabled {
        out.push_str(&format!("\nan unanswered ask is queued for you after {}", asks_after(&s.setting)));
        out.push_str(&safeguard_lines(&s.usage));
        match (&s.user, s.connected) {
            (None, _) => out.push_str("\nnot logged in to a hub: no seat is owed until `wsp login`"),
            (Some(_), false) => out.push_str("\nthe hub connection is off: no seat is owed until `wsp hub enable`"),
            (Some(user), true) => out.push_str(&format!("\nspeaks as agent:{user}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::addon::{self, SharedWork};

    struct LoggedIn {
        connected: bool,
    }

    impl SharedWork for LoggedIn {
        fn user(&self) -> Option<String> {
            Some("jesper".into())
        }
        fn active(&self, _: &Store) -> bool {
            self.connected
        }
    }

    /// Seats that record which panes they were asked to end at their next idle.
    #[derive(Default)]
    struct Ended(std::cell::RefCell<Vec<String>>);

    impl crate::cycle::Seats for Ended {
        fn state(&self, _: &str) -> Option<crate::place::State> {
            None
        }
        fn end_when_idle(&self, _: &Store, seat: &str) -> Result<(), String> {
            self.0.borrow_mut().push(seat.to_string());
            Ok(())
        }
    }

    fn login() -> addon::Scoped {
        addon::scoped(Arc::new(LoggedIn { connected: true }))
    }

    fn go(store: &Store, rest: &[&str], flags: &[(&str, &str)]) -> Said {
        answer(store, &Args::synth("agent", rest, flags))
    }

    fn json_status(store: &Store) -> serde_json::Value {
        serde_json::from_str(&go(store, &["status"], &[("json", "true")]).0).expect("json")
    }

    #[test]
    fn enable_with_no_login_is_refused_naming_wsp_login_and_writes_nothing() {
        let store = crate::testkit::store("pa-nologin");
        let (why, code) = go(&store, &["enable"], &[]);
        assert_eq!(code, 1);
        assert!(why.contains("`wsp login`"), "{why}");
        assert!(!store.state_file(agent_seat::SETTING_FILE).exists());
    }

    #[test]
    fn enable_status_and_disable_and_status_names_the_recorded_seat() {
        let store = crate::testkit::store("pa-verbs");
        let _hub = login();
        assert_eq!(go(&store, &["status"], &[]).0, "disabled\nruns on claude (default)");

        let (said, code) = go(&store, &["enable"], &[]);
        assert_eq!((said.as_str(), code), ("agent:jesper enabled on this wsp, runs on claude (default)", 0));
        assert_eq!(
            go(&store, &["status"], &[]).0,
            "enabled, no seat\nruns on claude (default)\nan unanswered ask is queued for you after 3600s (default)\n\
             it replies at most 4 agent hops in a row, then queues the thread for you\ntoday: 0/200 turns, $0.00/$5.00 spend\n\
             speaks as agent:jesper"
        );
        let v = json_status(&store);
        assert_eq!((v["enabled"].as_bool(), v["agent"].as_str(), v["seat"].is_null()), (Some(true), Some("claude"), true));
        assert_eq!((v["user"].as_str(), v["default"].as_bool(), v["connected"].as_bool()), (Some("jesper"), Some(true), Some(true)));

        agent_seat::seat(&store, "cpd-7");
        let said = go(&store, &["status"], &[]).0;
        assert!(said.starts_with("enabled, seat cpd-7 since "), "{said}");
        assert_eq!(json_status(&store)["seat"]["pane"], "cpd-7");

        assert!(said.contains("\nits harness was started under no profile"), "a seat from before profiles says so: {said}");

        agent_seat::seat_under(&store, "cpd-7", Some("reads and writes only /s/agent-jesper, runs only wsp (a Claude Code settings file)"));
        let said = go(&store, &["status"], &[]).0;
        assert!(
            said.contains("\nruns on claude (default)\nits harness reads and writes only /s/agent-jesper, runs only wsp (a Claude Code settings file)\n"),
            "the profile the seat was started under, in one line: {said}"
        );
        assert_eq!(json_status(&store)["seat"]["profile"], "reads and writes only /s/agent-jesper, runs only wsp (a Claude Code settings file)");

        let ended = Ended::default();
        let (said, code) = disable(&store, &ended);
        assert_eq!((said.as_str(), code), ("the agent is disabled on this wsp; its seat cpd-7 ends at its next idle", 0));
        assert!(!agent_seat::setting(&store).enabled);
        assert_eq!(*ended.0.borrow(), vec!["cpd-7".to_string()], "the seat is ended at its next idle");
        assert_eq!(go(&store, &["status"], &[]).0, "disabled\nruns on claude (default)", "and its record cleared");
        assert!(go(&store, &["disable"], &[]).0.contains("already disabled"));
    }

    /// The places the profile must keep the harness out of, laid out the way
    /// a wsp lays them out: the store, the state directory holding the
    /// scratch, and a project root the seat stands in.
    struct Layout {
        store: PathBuf,
        state: PathBuf,
        project: PathBuf,
        scratch: PathBuf,
    }

    fn layout() -> Layout {
        let home = PathBuf::from("/home/p");
        let state = home.join(".local/state/wsp");
        Layout { store: home.join("wsp"), scratch: state.join("scratch/agent-p"), state, project: home.join("src/proj") }
    }

    /// wsp-1072: Claude Code's profile allows reads and writes under the
    /// scratch and `wsp` as its only command, refuses the rest unasked, and
    /// names neither the store, the state directory nor a project root.
    #[test]
    fn the_claude_profile_allows_the_scratch_and_wsp_and_nothing_else() {
        let l = layout();
        let p = profile("claude", &l.scratch).expect("claude holds a profile");
        assert_eq!(p.form, ProfileForm::ClaudeSettings);
        let v: serde_json::Value = serde_json::from_str(&p.text).expect("a settings file is JSON");
        let perms = &v["permissions"];
        assert_eq!(perms["defaultMode"], "dontAsk", "what is not allowed is refused, not asked about");
        let allow: Vec<&str> = perms["allow"].as_array().unwrap().iter().filter_map(|r| r.as_str()).collect();
        let under = format!("/{}/**", l.scratch.display());
        assert_eq!(allow, [format!("Read({under})").as_str(), &format!("Edit({under})"), "Bash(wsp)", "Bash(wsp *)"]);
        for rule in &allow {
            let (tool, arg) = rule.split_once('(').unwrap();
            match tool {
                "Read" | "Edit" => assert!(arg.starts_with(&format!("/{}/", l.scratch.display())), "{rule} is under the scratch"),
                "Bash" => assert!(arg == "wsp)" || arg == "wsp *)", "{rule} runs only wsp"),
                _ => panic!("{rule}: no other tool is allowed"),
            }
        }
        let deny: Vec<&str> = perms["deny"].as_array().unwrap().iter().filter_map(|r| r.as_str()).collect();
        assert_eq!(deny, ["Read(./**)", "Edit(./**)"], "the directory it stands in, said as here and by no path");
        for outside in [&l.store, &l.state, &l.project] {
            let named = outside.display().to_string();
            let rules: Vec<&str> = allow.iter().chain(&deny).copied().filter(|r| r.contains(&format!("{named}/**")) || r.ends_with(&format!("{named})"))).collect();
            assert!(rules.is_empty(), "{named} is outside it by not being allowed, not by a rule: {rules:?}");
        }
        assert!(!p.path(&l.state).starts_with(&l.scratch), "the profile is not where the agent may edit it");
    }

    /// wsp-1072: pi's profile is the same restriction as an extension: the
    /// file tools only under the scratch, `bash` only for `wsp`, every other
    /// tool blocked.
    #[test]
    fn the_pi_profile_allows_the_scratch_and_wsp_and_nothing_else() {
        let l = layout();
        let p = profile("pi", &l.scratch).expect("pi holds a profile");
        assert_eq!(p.form, ProfileForm::PiExtension);
        assert!(p.text.contains(&format!("const SCRATCH = \"{}\";", l.scratch.display())), "{}", p.text);
        assert!(!p.text.contains("__SCRATCH__"));
        assert!(p.text.contains(r#"const FILES = new Set(["read", "edit", "write"]);"#));
        assert!(p.text.contains("if (onlyWsp(input.command)) return;"), "bash runs only wsp");
        assert!(p.text.contains("the agent seat has no ${event.toolName} tool"), "any other tool is blocked");
        for outside in [&l.store, &l.state, &l.project] {
            assert!(!p.text.contains(&format!("\"{}\"", outside.display())), "{} is not named", outside.display());
        }
        assert!(p.path(&l.state).ends_with("agent-profile/pi-extension.ts"));
        assert!(!p.path(&l.state).starts_with(&l.scratch));
    }

    /// A kind with no way to hold the profile cannot run the agent, and says
    /// why.
    #[test]
    fn a_kind_that_cannot_hold_the_profile_is_refused_with_why() {
        let e = profile("codex", &layout().scratch).expect_err("codex has no form for it");
        assert!(e.contains("codex, which has no way to hold the seat's profile"), "{e}");
    }

    #[test]
    fn status_says_why_no_seat_is_owed() {
        let store = crate::testkit::store("pa-why");
        agent_seat::update_setting(&store, |s| s.enabled = true).unwrap();
        assert!(go(&store, &["status"], &[]).0.contains("`wsp login`"));
        let _off = addon::scoped(Arc::new(LoggedIn { connected: false }));
        assert!(go(&store, &["status"], &[]).0.contains("`wsp hub enable`"));
    }

    #[test]
    fn the_flags_choose_what_it_runs_on_and_a_bare_enable_keeps_it() {
        let store = crate::testkit::store("pa-choice");
        let _hub = login();
        assert_eq!(go(&store, &["enable"], &[("model", "opus"), ("effort", "high")]).1, 0);
        assert_eq!(agent_seat::setting(&store).line(), "claude opus high");
        go(&store, &["disable"], &[]);
        go(&store, &["enable"], &[]);
        let s = agent_seat::setting(&store);
        assert_eq!(s.policy().spawn_flags(), ["--kind", "claude", "--model", "opus", "--effort", "high"]);
        go(&store, &["enable"], &[("kind", "pi")]);
        assert_eq!(agent_seat::setting(&store).line(), "pi", "a new kind drops the old model");
    }

    /// wsp-879: the bound on an unanswered ask is this wsp's setting, its
    /// default one constant, and a bare `enable` keeps a bound once set.
    #[test]
    fn ask_after_sets_the_bound_and_a_bare_enable_keeps_it() {
        let store = crate::testkit::store("pa-bound");
        let _hub = login();
        assert_eq!(agent_seat::setting(&store).ask_bound(), agent_seat::DEFAULT_ASK_AFTER);
        assert_eq!(go(&store, &["enable"], &[("ask-after", "900")]).1, 0);
        assert_eq!(agent_seat::setting(&store).ask_bound(), 900);
        go(&store, &["enable"], &[("model", "opus")]);
        assert_eq!(agent_seat::setting(&store).ask_bound(), 900, "kept");
        assert!(go(&store, &["status"], &[]).0.contains("queued for you after 900s"));
        assert_eq!(json_status(&store)["ask_after"], 900);
        for bad in ["0", "-5", "soon"] {
            assert_eq!(go(&store, &["enable"], &[("ask-after", bad)]).1, 2, "{bad}");
        }
        assert_eq!(agent_seat::setting(&store).ask_bound(), 900, "a refused bound writes nothing");
    }

    /// Usage the shared side says for the day, with its caps.
    struct Used(addon::AgentUsage);

    impl SharedWork for Used {
        fn user(&self) -> Option<String> {
            Some("jesper".into())
        }
        fn active(&self, _: &Store) -> bool {
            true
        }
        fn agent_usage(&self, _: &Store, _: u64, _: u64) -> Result<addon::AgentUsage, String> {
            Ok(self.0.clone())
        }
    }

    /// wsp-990: status says the hop limit and the day's turns and spend
    /// against the caps the shared side says, and where one is reached.
    #[test]
    fn status_shows_the_hop_limit_and_the_days_turns_and_spend_against_their_caps() {
        let store = crate::testkit::store("pa-caps");
        agent_seat::update_setting(&store, |s| s.enabled = true).unwrap();
        let usage = |turns, spend| addon::AgentUsage { since: 1_800_057_600, turns, spend_micros: spend, max_turns: Some(50), max_spend: Some(2_000_000) };
        {
            let _hub = addon::scoped(Arc::new(Used(usage(12, 1_250_000))));
            let said = go(&store, &["status"], &[]).0;
            assert!(said.contains("\nit replies at most 4 agent hops in a row, then queues the thread for you\n"), "{said}");
            assert!(said.contains("\ntoday: 12/50 turns, $1.25/$2.00 spend\n"), "{said}");
            assert!(!said.contains("cap is reached"), "{said}");
            let v = json_status(&store);
            assert_eq!(v["hop_limit"], 4);
            let u = &v["usage"];
            assert_eq!((u["turns"].as_u64(), u["max_turns"].as_u64(), u["spend_micros"].as_u64()), (Some(12), Some(50), Some(1_250_000)));
            assert_eq!((u["max_spend_micros"].as_u64(), u["capped"].as_bool()), (Some(2_000_000), Some(false)));
        }
        for (turns, spend) in [(50, 0), (3, 2_000_000)] {
            let _hub = addon::scoped(Arc::new(Used(usage(turns, spend))));
            let said = go(&store, &["status"], &[]).0;
            assert!(said.contains("a cap is reached: what it would reply to is queued for you"), "{said}");
            assert_eq!(json_status(&store)["usage"]["capped"], true);
        }
        // Standalone: this machine's own count, against the defaults.
        let _hub = login();
        addon::local_usage(&store, 3, 400_000);
        assert!(go(&store, &["status"], &[]).0.contains("\ntoday: 3/200 turns, $0.40/$5.00 spend\n"));
    }

    #[test]
    fn a_bad_command_line_is_refused_before_anything_is_written() {
        let store = crate::testkit::store("pa-bad");
        let _hub = login();
        for flags in [
            &[("effort", "huge")][..],
            &[("kind", "codex"), ("effort", "high")],
            &[("kind", "manual")],
            &[("model", "high")],
            &[("model", "two words")],
        ] {
            assert_eq!(go(&store, &["enable"], flags).1, 2, "{flags:?}");
        }
        assert_eq!(go(&store, &["enable", "now"], &[]).1, 2);
        assert_eq!(go(&store, &["status", "x"], &[]).1, 2);
        assert!(!store.state_file(agent_seat::SETTING_FILE).exists());
    }
}
