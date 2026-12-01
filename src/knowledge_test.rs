//! `wsp knowledge test`: the question harness (docs/knowledge-layers.md,
//! "Proof of concept"; wsp-667). Every later phase asks the same questions
//! again, so it is built once, here.
//!
//! - `wsp knowledge test <scope> --questions FILE [--baseline RESULTS.json]
//!   [--out DIR] [--timeout SECS]` asks each question of a fresh seat: the
//!   agent command (`WSP_KNOWLEDGE_AGENT`, else `claude -p` allowed the
//!   knowledge verbs and nothing else), started for that question alone,
//!   given the question and the Layer 1 of the scope under test on stdin, with
//!   the knowledge verbs (wsp-665) on its `PATH`.
//! - That Layer 1 is the harness's own, built once for the run whoever runs
//!   it, pane or none, daemon or none: the scopes a seat's brief loads for a
//!   row in that scope ([`crate::cmd_brief::layer1_scopes`]: the org's, a
//!   `shared:<g>`'s group, the person's), each read as the caller through the
//!   knowledge verbs' own path ([`crate::cmd_knowledge::layer1_docs`]) and
//!   drawn as the brief draws it (wsp-666). A scope under test with no Layer 1
//!   the caller may read stops the run before any seat is asked.
//! - Per question it records the question, the answer (the seat's stdout),
//!   each knowledge call the seat made (verb, documents, versions: the verbs
//!   append a line to `WSP_KNOWLEDGE_CALLS`, [`note_call`]) and the seconds it
//!   took. `verdict` is left empty for the person.
//! - Seats run one at a time: a question's seat is ended, its whole process
//!   group with it, before the next one starts, so a run of forty questions
//!   holds one seat and is no load on the machine (wsp-086). There is no
//!   `--parallel`. A seat past `--timeout` is killed and its answer kept as
//!   far as it got.
//! - It writes `results.json` and `results.md` to `--out` (else a dated
//!   directory under the state's `knowledge-test/`). `--baseline` prints the
//!   questions whose verdict changed.
//! - `wsp knowledge test --judge RESULTS.json <n> <verdict>` writes one
//!   verdict (and `results.md` again); `wsp knowledge test --baseline
//!   BASE.json RESULTS.json` compares two judged runs.

use std::io::Read as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use wsp_store_contract::{KnowledgeScope, WorkspaceId};

use crate::base::args::Args;
use crate::store::Store;

/// The verdicts a person may give an answer (the method's failure kinds).
pub const VERDICTS: &[&str] = &["right", "wrong_routing", "lacked_recall", "retrieval_miss", "conflict_unnamed", "private_quoted"];

/// The agent command a seat runs, through `sh -c`; the prompt is its stdin.
pub const AGENT_ENV: &str = "WSP_KNOWLEDGE_AGENT";
/// `claude -p` denies a tool call no rule allows, so the default agent is
/// allowed the knowledge verbs (and nothing else) or it records no call.
pub const DEFAULT_AGENT: &str = "claude -p --allowedTools 'Bash(wsp knowledge:*)'";

/// Where the knowledge verbs append one JSON line per call, set for a seat.
pub const CALLS_ENV: &str = "WSP_KNOWLEDGE_CALLS";

/// The seat's name, the question and the scope, as the seat's environment holds them.
pub const SEAT_ENV: &str = "WSP_KNOWLEDGE_SEAT";
pub const QUESTION_ENV: &str = "WSP_QUESTION";
pub const SCOPE_ENV: &str = "WSP_KNOWLEDGE_SCOPE";

const DEFAULT_TIMEOUT: u64 = 900;

// ---- the knowledge verbs' half ---------------------------------------------

/// One knowledge call, appended to `$WSP_KNOWLEDGE_CALLS` when a seat of the
/// harness made it: the verb, each document it answered with (path, scope,
/// version, head), and whether it found nothing. Never fails the verb.
pub fn note_call(verb: &str, documents: Vec<Value>, missed: bool) {
    let Some(path) = std::env::var_os(CALLS_ENV).filter(|p| !p.is_empty()) else { return };
    let line = json!({ "verb": verb, "documents": documents, "missed": missed, "at": crate::util::now_iso() });
    let mut f = match std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        Ok(f) => f,
        Err(_) => return,
    };
    let _ = std::io::Write::write_all(&mut f, format!("{line}\n").as_bytes());
}

/// A document as a call records it.
pub fn document(path: &str, meta: &wsp_api::KnowledgeMeta) -> Value {
    json!({ "path": path, "scope": meta.scope.to_string(), "version": meta.version, "head": meta.head })
}

// ---- the verb --------------------------------------------------------------

pub fn test(store: &Store, args: &Args, rest: &[&str]) -> i32 {
    let (judge, baseline, questions) = (args.get("judge"), args.get("baseline"), args.get("questions"));
    let (out, timeout) = (args.get("out"), args.get("timeout"));
    if let Some(results) = judge {
        return judge_one(Path::new(&results), rest);
    }
    match (questions, baseline) {
        (Some(q), base) => {
            let Some(word) = rest.first() else { return usage("which scope? wsp knowledge test <scope> --questions FILE") };
            let scope = match crate::cmd_knowledge::scope_of(word) {
                Ok(s) => s,
                Err(e) => return usage(&e),
            };
            let timeout = match timeout.as_deref().map(str::parse::<u64>).transpose() {
                Ok(t) => Duration::from_secs(t.unwrap_or(DEFAULT_TIMEOUT).max(1)),
                Err(_) => return usage("--timeout is a number of seconds"),
            };
            run(store, &scope, Path::new(&q), base.as_deref().map(Path::new), out.map(PathBuf::from), timeout)
        }
        (None, Some(base)) => match rest.first() {
            Some(results) => compare_files(Path::new(&base), Path::new(results)),
            None => usage("compare with what? wsp knowledge test --baseline BASE.json RESULTS.json"),
        },
        (None, None) => usage("wsp knowledge test <scope> --questions FILE, --judge RESULTS.json <n> <verdict>, or --baseline BASE.json RESULTS.json"),
    }
}

fn usage(why: &str) -> i32 {
    eprintln!("wsp knowledge test: {why}");
    2
}

// ---- questions -------------------------------------------------------------

/// A file's questions: one a line, blank lines and `#` lines left out, and a
/// list's `- ` or `1. ` taken off.
pub fn questions_of(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| {
            let l = l.strip_prefix("- ").or_else(|| l.strip_prefix("* ")).unwrap_or(l);
            let digits = l.chars().take_while(char::is_ascii_digit).count();
            match digits > 0 && l[digits..].starts_with(". ") {
                true => l[digits + 2..].trim().to_string(),
                false => l.to_string(),
            }
        })
        .filter(|l| !l.is_empty())
        .collect()
}

fn prompt(scope: &str, question: &str, layer1: &str) -> String {
    format!(
        "You are a fresh agent answering one question for wsp's knowledge test of the {scope} scope. \
Answer from the knowledge you may read: the Layer 1 below, and `wsp knowledge ls`, `read`, `load` \
and `grep` for Layer 2. Facts about current work are fetched live (`wsp show <row> --json`), never recalled. \
Name the documents you relied on, say so where two scopes disagree and which one wins, and quote nothing from a \
scope the asker may not read. Answer in a few sentences, then stop.\n\nQuestion: {question}\n\n--- your brief: Layer 1 ---\n{layer1}\n"
    )
}

/// The scopes a seat asked about `scope` is briefed with, as a session brief
/// loads them for a row in that scope: the org's, the group's for
/// `shared:<g>`, the person's.
pub fn briefed_scopes(scope: &KnowledgeScope) -> Vec<KnowledgeScope> {
    let group = match scope {
        KnowledgeScope::Workspace(w @ WorkspaceId::Shared(_)) => Some(w.clone()),
        _ => None,
    };
    crate::cmd_brief::layer1_scopes(group.as_ref())
}

/// The Layer 1 every seat of the run is briefed with: each of
/// [`briefed_scopes`] read as the caller and drawn as the brief draws it,
/// with the scopes it holds. A briefed scope with nothing to read is left out;
/// the scope under test with nothing is the run's refusal.
fn layer1_brief(store: &Store, scope: &KnowledgeScope) -> Result<(String, Vec<String>), String> {
    let mut lines = Vec::new();
    let mut held = Vec::new();
    for s in briefed_scopes(scope) {
        let block = crate::cmd_knowledge::layer1_docs(store, &s)
            .ok()
            .and_then(|docs| crate::cmd_brief::layer1_block(&s, &docs));
        match block {
            Some(b) => {
                if !lines.is_empty() {
                    lines.push(String::new());
                }
                lines.extend(b.lines(&crate::util::Paint::plain()));
                held.push(s.to_string());
            }
            None if &s == scope => {
                return Err(format!(
                    "the {scope} scope has no Layer 1 you may read (premises.md, routing.md), so no seat is asked: \
`wsp knowledge init` it, or `wsp knowledge load {scope}` to see what you may read"
                ))
            }
            None => eprintln!("wsp knowledge test: no Layer 1 of {s} to brief with: left out"),
        }
    }
    Ok((lines.join("\n"), held))
}

// ---- seats -----------------------------------------------------------------

/// What one question's seat came to.
struct Asked {
    answer: String,
    calls: Vec<Value>,
    seconds: f64,
    ended: String,
}

/// End a seat's whole process group: what its agent started goes with it.
fn end_group(pgid: u32, signal: &str) {
    let _ = Command::new("kill")
        .args([signal, "--", &format!("-{pgid}")])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// One fresh seat for one question, run to its end (or to `timeout`) and
/// ended, its process group with it, before this returns.
fn ask_one(agent: &str, n: usize, scope: &str, question: &str, prompt_at: &Path, dir: &Path, timeout: Duration) -> Asked {
    let calls_at = dir.join(format!("calls-{n}.jsonl"));
    let _ = std::fs::remove_file(&calls_at);
    let began = Instant::now();
    let seat = format!("knowledge-test-{n}");
    let stdin = match std::fs::File::open(prompt_at) {
        Ok(f) => Stdio::from(f),
        Err(_) => Stdio::null(),
    };
    let stderr = std::fs::File::create(dir.join(format!("seat-{n}.err"))).map(Stdio::from).unwrap_or_else(|_| Stdio::null());
    let spawned = Command::new("sh")
        .arg("-c")
        .arg(agent)
        .env(CALLS_ENV, &calls_at)
        .env(SEAT_ENV, &seat)
        .env(QUESTION_ENV, question)
        .env(SCOPE_ENV, scope)
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(stderr)
        .process_group(0)
        .spawn();
    let mut child = match spawned {
        Ok(c) => c,
        Err(e) => {
            return Asked { answer: String::new(), calls: Vec::new(), seconds: 0.0, ended: format!("did not start: {e}") };
        }
    };
    let pgid = child.id();
    let mut stdout = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(out) = stdout.as_mut() {
            let _ = out.read_to_string(&mut s);
        }
        s
    });
    let ended = loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break "answered".to_string(),
            Ok(Some(status)) => break format!("exited {}", status.code().map(|c| c.to_string()).unwrap_or_else(|| "on a signal".into())),
            Ok(None) if began.elapsed() < timeout => std::thread::sleep(Duration::from_millis(50)),
            Ok(None) => {
                end_group(pgid, "-KILL");
                let _ = child.wait();
                break format!("timed out after {}s", timeout.as_secs());
            }
            Err(e) => {
                end_group(pgid, "-KILL");
                let _ = child.wait();
                break format!("lost: {e}");
            }
        }
    };
    // Whatever the agent left running ends with its seat.
    end_group(pgid, "-KILL");
    let answer = reader.join().unwrap_or_default().trim().to_string();
    let seconds = (began.elapsed().as_secs_f64() * 10.0).round() / 10.0;
    let calls = std::fs::read_to_string(&calls_at)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .map(|mut c| {
            if let Some(o) = c.as_object_mut() {
                o.remove("at");
            }
            c
        })
        .collect();
    Asked { answer, calls, seconds, ended }
}

// ---- the run ---------------------------------------------------------------

fn run(store: &Store, scope: &KnowledgeScope, questions_at: &Path, baseline: Option<&Path>, out: Option<PathBuf>, timeout: Duration) -> i32 {
    let text = match std::fs::read_to_string(questions_at) {
        Ok(t) => t,
        Err(e) => return usage(&format!("{}: {e}", questions_at.display())),
    };
    let questions = questions_of(&text);
    if questions.is_empty() {
        return usage(&format!("{} holds no question", questions_at.display()));
    }
    let base = match baseline.map(load).transpose() {
        Ok(b) => b,
        Err(e) => return usage(&e),
    };
    let (layer1, briefed) = match layer1_brief(store, scope) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("wsp knowledge test: {e}");
            return 1;
        }
    };
    let scope_text = scope.to_string();
    let scope = scope_text.as_str();
    let at = crate::util::now_iso();
    let dir = out.unwrap_or_else(|| {
        let stamp: String = at.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        store.state.join("knowledge-test").join(format!("{}-{stamp}", scope.replace([':', '/'], "-")))
    });
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return usage(&format!("{}: {e}", dir.display()));
    }
    let agent = std::env::var(AGENT_ENV).ok().filter(|a| !a.trim().is_empty()).unwrap_or_else(|| DEFAULT_AGENT.into());
    let mut asked = Vec::new();
    for (i, q) in questions.iter().enumerate() {
        let n = i + 1;
        eprintln!("wsp knowledge test: {n}/{}: {q}", questions.len());
        let prompt_at = dir.join(format!("prompt-{n}.md"));
        if let Err(e) = std::fs::write(&prompt_at, prompt(scope, q, &layer1)) {
            return usage(&format!("{}: {e}", prompt_at.display()));
        }
        let a = ask_one(&agent, n, scope, q, &prompt_at, &dir, timeout);
        asked.push(json!({
            "n": n,
            "question": q,
            "answer": a.answer,
            "calls": a.calls,
            "seconds": a.seconds,
            "ended": a.ended,
            "verdict": "",
        }));
    }
    let results = json!({
        "scope": scope,
        "questions_file": questions_at.display().to_string(),
        "agent": agent,
        "briefed": briefed,
        "at": at,
        "questions": asked,
    });
    let path = dir.join("results.json");
    if let Err(e) = save(&path, &results) {
        return usage(&e);
    }
    println!("{}", path.display());
    println!("{}", dir.join("results.md").display());
    if let Some(base) = base {
        print_changes(&changed(&base, &results));
    }
    0
}

// ---- results ---------------------------------------------------------------

fn load(path: &Path) -> Result<Value, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let v: Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    match v["questions"].is_array() {
        true => Ok(v),
        false => Err(format!("{}: no questions in it: not a knowledge test's results", path.display())),
    }
}

/// `results.json` and, beside it, `results.md`.
fn save(path: &Path, results: &Value) -> Result<(), String> {
    let json = serde_json::to_string_pretty(results).unwrap_or_default() + "\n";
    crate::store::write_atomic(path, &json).map_err(|e| format!("{}: {e}", path.display()))?;
    let md = path.with_file_name("results.md");
    crate::store::write_atomic(&md, &markdown(results)).map_err(|e| format!("{}: {e}", md.display()))
}

fn call_line(c: &Value) -> String {
    let verb = c["verb"].as_str().unwrap_or("?");
    let docs: Vec<String> = c["documents"]
        .as_array()
        .map(|d| {
            d.iter()
                .map(|d| {
                    let v = d["version"].as_u64().map(|v| format!(" v{v}")).unwrap_or_default();
                    format!("{}{v} ({})", d["path"].as_str().unwrap_or("?"), d["scope"].as_str().unwrap_or("?"))
                })
                .collect()
        })
        .unwrap_or_default();
    match (docs.is_empty(), c["missed"].as_bool() == Some(true)) {
        (_, true) => format!("{verb}: found nothing"),
        (true, false) => format!("{verb}: no documents"),
        (false, false) => format!("{verb}: {}", docs.join(", ")),
    }
}

pub fn markdown(r: &Value) -> String {
    let qs = r["questions"].as_array().cloned().unwrap_or_default();
    let mut out = format!(
        "# Knowledge test: {}\n\n{} · {} · {} question(s) from {}\n\n",
        r["scope"].as_str().unwrap_or("?"),
        r["at"].as_str().unwrap_or("?"),
        r["agent"].as_str().unwrap_or("?"),
        qs.len(),
        r["questions_file"].as_str().unwrap_or("?"),
    );
    let briefed: Vec<&str> = r["briefed"].as_array().map(|b| b.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    if !briefed.is_empty() {
        out.push_str(&format!("Briefed with the Layer 1 of: {}\n", briefed.join(", ")));
    }
    let mut tally: Vec<(String, usize)> = Vec::new();
    for q in &qs {
        let v = q["verdict"].as_str().filter(|v| !v.is_empty()).unwrap_or("unjudged").to_string();
        match tally.iter_mut().find(|(k, _)| *k == v) {
            Some(t) => t.1 += 1,
            None => tally.push((v, 1)),
        }
    }
    let tally: Vec<String> = tally.iter().map(|(k, n)| format!("{k} {n}")).collect();
    out.push_str(&format!("Verdicts: {}\n", tally.join(", ")));
    for q in &qs {
        let verdict = q["verdict"].as_str().filter(|v| !v.is_empty()).unwrap_or("—");
        out.push_str(&format!(
            "\n## {}. {}\n\n- verdict: {verdict}\n- seconds: {}\n- ended: {}\n",
            q["n"],
            q["question"].as_str().unwrap_or_default(),
            q["seconds"],
            q["ended"].as_str().unwrap_or("?"),
        ));
        let calls = q["calls"].as_array().cloned().unwrap_or_default();
        match calls.is_empty() {
            true => out.push_str("- knowledge calls: none\n"),
            false => {
                out.push_str("- knowledge calls:\n");
                calls.iter().for_each(|c| out.push_str(&format!("  - {}\n", call_line(c))));
            }
        }
        let answer = q["answer"].as_str().unwrap_or_default();
        out.push('\n');
        match answer.is_empty() {
            true => out.push_str("> (no answer)\n"),
            false => answer.lines().for_each(|l| out.push_str(&format!("> {l}\n"))),
        }
    }
    out
}

// ---- verdicts --------------------------------------------------------------

fn judge_one(path: &Path, rest: &[&str]) -> i32 {
    let (Some(n), Some(verdict)) = (rest.first(), rest.get(1)) else {
        return usage(&format!("wsp knowledge test --judge RESULTS.json <n> <verdict>, a verdict being {}", VERDICTS.join(", ")));
    };
    if !VERDICTS.contains(verdict) {
        return usage(&format!("`{verdict}` is no verdict: {}", VERDICTS.join(", ")));
    }
    let Ok(n) = n.parse::<u64>() else { return usage(&format!("`{n}` is no question number")) };
    let mut results = match load(path) {
        Ok(r) => r,
        Err(e) => return usage(&e),
    };
    let Some(q) = results["questions"].as_array_mut().and_then(|qs| qs.iter_mut().find(|q| q["n"].as_u64() == Some(n))) else {
        return usage(&format!("{} has no question {n}", path.display()));
    };
    q["verdict"] = json!(verdict);
    let question = q["question"].as_str().unwrap_or_default().to_string();
    if let Err(e) = save(path, &results) {
        return usage(&e);
    }
    println!("{n}. {question}: {verdict}");
    0
}

/// The questions in `new` whose verdict is not the one `base` gave them, each
/// found in `base` by its text (else by its number): `(n, question, was, is)`.
pub fn changed(base: &Value, new: &Value) -> Vec<(u64, String, String, String)> {
    let empty = Vec::new();
    let before = base["questions"].as_array().unwrap_or(&empty);
    let verdict = |q: &Value| q["verdict"].as_str().unwrap_or_default().to_string();
    let mut out = Vec::new();
    for q in new["questions"].as_array().unwrap_or(&empty) {
        let text = q["question"].as_str().unwrap_or_default();
        let was = before
            .iter()
            .find(|b| b["question"].as_str() == Some(text))
            .or_else(|| before.iter().find(|b| b["n"] == q["n"]));
        let Some(was) = was else { continue };
        if verdict(was) != verdict(q) {
            out.push((q["n"].as_u64().unwrap_or(0), text.to_string(), verdict(was), verdict(q)));
        }
    }
    out
}

fn print_changes(changes: &[(u64, String, String, String)]) {
    if changes.is_empty() {
        println!("no verdict changed against the baseline");
        return;
    }
    let shown = |v: &str| if v.is_empty() { "unjudged".to_string() } else { v.to_string() };
    for (n, q, was, is) in changes {
        println!("changed {n}. {q}: {} -> {}", shown(was), shown(is));
    }
}

fn compare_files(base: &Path, results: &Path) -> i32 {
    match (load(base), load(results)) {
        (Ok(b), Ok(r)) => {
            print_changes(&changed(&b, &r));
            0
        }
        (Err(e), _) | (_, Err(e)) => usage(&e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_questions_file_is_one_a_line_with_lists_and_comments_read_through() {
        let text = "# phase 1\n\n- Who owns the deploy?\n2. Which port is the API on?\nWhat changed last week?\n";
        assert_eq!(questions_of(text), ["Who owns the deploy?", "Which port is the API on?", "What changed last week?"]);
    }

    #[test]
    fn a_change_is_a_verdict_that_differs_for_the_same_question() {
        let base = json!({ "questions": [
            { "n": 1, "question": "a", "verdict": "right" },
            { "n": 2, "question": "b", "verdict": "right" } ] });
        let new = json!({ "questions": [
            { "n": 1, "question": "b", "verdict": "lacked_recall" },
            { "n": 2, "question": "a", "verdict": "right" } ] });
        assert_eq!(changed(&base, &new), vec![(1, "b".to_string(), "right".to_string(), "lacked_recall".to_string())]);
    }
}
