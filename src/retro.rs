//! The timing retro of a cleared worklist (`wsp-472`): when a list clears, a
//! seat reads where its wall went and files what it finds. This half is the
//! evidence — the guards that say whether a list gets a retro at all, and the
//! packet the retro seat is handed. The verbs the seat files through
//! (`wsp retro file | note | done`) are the next leg's.

use serde_json::Value;

use crate::model::Worklist;
use crate::store::Store;
use crate::base::args::Args;
use crate::util;

/// A list under three rows, or under half an hour of wall, has nothing a
/// retro would learn from.
pub const MIN_ROWS: usize = 3;
pub const MIN_WALL: i64 = 30 * 60;
/// New rows one retro may file.
pub const MAX_NEW: usize = 5;
/// How many cleared lists stand as the baseline.
pub const BASELINE: usize = 3;

/// The only verbs the retro seat files through, in the one place both the
/// packet and the verbs' usage text read, so they cannot disagree.
pub const SYNTAX: &str = "\
wsp retro file <list> --defect --title T --evidence FILE --fix FILE --done-when FILE [--workspace private]
wsp retro file <list> --strategic --title T --evidence FILE --ask FILE [--workspace private]
wsp retro note <list> <row> FILE
wsp retro done <list> FILE
wsp retro withdraw <list> [--notes]
wsp retro show <list>
wsp retro recorded <list>
wsp retro start <list> [--replaces ROW] [--workspace private]";

/// The bucket names of the wall, as `effort.json` spells them under
/// `totals.wall_buckets` (`<name>_seconds`).
pub const BUCKETS: &[&str] = &["working", "waiting", "serialised", "barrier_run", "check_seat", "between_groups", "parked", "daemon_down"];

/// A cleared list's wall figures: what the baseline is made of.
#[derive(Debug, Clone, PartialEq)]
pub struct Figures {
    pub list: String,
    pub wall: i64,
    pub rows: usize,
    pub buckets: Vec<(String, i64)>,
    /// Of `wall`, the seconds a person parked the whole list (`compounding-464`):
    /// the list stood still.
    pub parked: i64,
    /// Of `wall`, the seconds the daemon was not running (`compound-047`): the
    /// machine off. Nothing ran and no seat was idle; a retro attributes the
    /// wall without it.
    pub down: i64,
    /// Of `wall`, the waiting seconds a person held the list (`wsp-925`), and
    /// each hold's words with its seconds. A retro attributes `attributed_wall()`.
    pub held: i64,
    pub held_by: Vec<(String, i64)>,
    /// Where the list is still running (no pass for its last started group): the
    /// time its wall was cut at, which is then to that time and not to a last
    /// pass (`wsp-628`).
    pub cut_at: Option<String>,
}

impl Figures {
    pub fn of(effort: &Value) -> Figures {
        let wb = &effort["totals"]["wall_buckets"];
        let secs = |v: &Value, k: &str| v.get(k).and_then(Value::as_i64).unwrap_or(0);
        let rows = effort["groups"].as_array().map_or(0, |gs| gs.iter().map(|g| g["members"].as_array().map_or(0, Vec::len)).sum());
        Figures {
            list: effort["list"].as_str().unwrap_or("").to_string(),
            // The header's wall is the buckets' total, so the lines under it sum
            // to it (`compounding-468`: 629m over buckets that summed to 622m).
            // An older list with no `attributed_seconds` keeps the larger wall.
            wall: wb.get("attributed_seconds").and_then(Value::as_i64).filter(|a| *a > 0).unwrap_or_else(|| secs(wb, "wall_seconds").max(secs(&effort["totals"], "wall_seconds"))),
            rows,
            // An older list left no `wall_buckets`: it has no figure, not zeros.
            // `parked` is shown only where a person parked the list, `daemon_down` where the daemon was not running.
            buckets: if wb.is_object() { BUCKETS.iter().map(|b| (b.to_string(), secs(wb, &format!("{b}_seconds")))).filter(|(b, s)| *s > 0 || (*b != "parked" && *b != "daemon_down")).collect() } else { Vec::new() },
            parked: secs(wb, "parked_seconds"),
            down: secs(wb, "daemon_down_seconds"),
            held: secs(wb, "held_seconds"),
            held_by: wb["held_by"].as_array().into_iter().flatten().map(|h| (h["why"].as_str().unwrap_or("").to_string(), secs(h, "seconds"))).collect(),
            cut_at: effort["totals"]["cut_at"].as_str().filter(|_| effort["totals"]["still_running"] == true).map(str::to_string),
        }
    }

    /// The wall without the stretches a person parked the list.
    pub fn working_wall(&self) -> i64 {
        (self.wall - self.parked - self.down).max(0)
    }

    /// The wall without the park and the hold: what a retro attributes.
    pub fn attributed_wall(&self) -> i64 {
        (self.working_wall() - self.held).max(0)
    }

    /// `missing` where no wall was read (`wsp-781`): a zero is no figure.
    /// Else `1310m`, or `1310m (600m without a 668m park and a 42m hold)` where a
    /// person parked or held the list.
    pub fn wall_words(&self) -> String {
        if self.wall <= 0 {
            return "missing".to_string();
        }
        let without: Vec<String> = [(self.parked, "park"), (self.down, "stretch with the daemon not running"), (self.held, "hold")].iter().filter(|(s, _)| *s > 0).map(|(s, what)| format!("a {} {what}", mins(*s))).collect();
        let w = if without.is_empty() {
            mins(self.wall)
        } else {
            format!("{} ({} without {})", mins(self.wall), mins(self.attributed_wall()), without.join(" and "))
        };
        match &self.cut_at {
            Some(t) => format!("{w} so far, still running, cut at {t}"),
            None => w,
        }
    }

    fn line(&self) -> String {
        if self.buckets.is_empty() {
            return format!("{} · {} rows · wall {} · no bucket figures", self.list, self.rows, self.wall_words());
        }
        let parts: Vec<String> = self.buckets.iter().map(|(b, s)| format!("{b} {}", mins(*s))).collect();
        format!("{} · {} rows · wall {} · {}", self.list, self.rows, self.wall_words(), parts.join(" · "))
    }
}

fn mins(s: i64) -> String {
    format!("{}m", (s.max(0) + 30) / 60)
}

/// Whether a project's `## Settings` (or `## Retro`) says `retro = off`.
fn project_off(store: &Store, w: &Worklist) -> bool {
    let Some(home) = crate::worklist::home(store, w) else { return false };
    let Some(p) = store.project(&home.project) else { return false };
    ["Settings", "Retro"].iter().filter_map(|s| p.section(s)).any(|s| {
        s.lines().any(|l| {
            let l = l.trim().trim_start_matches("- ").trim_start_matches("* ").replace(' ', "").to_lowercase();
            matches!(l.as_str(), "retro=off" | "retro:off" | "retro=no" | "retro:no" | "retro=false" | "retro:false")
        })
    })
}

/// The timed lines of a `## Log` section, `(time, words)`.
fn log_lines(log: &str) -> impl Iterator<Item = (i64, &str)> {
    log.lines().filter_map(|l| {
        let (at, words) = l.strip_prefix("- ")?.split_once(' ')?;
        let t = at.contains('T').then(|| util::epoch_of(at)).filter(|t| *t > 0)?;
        Some((t, words))
    })
}

/// Stretches of time, `(from, to)`.
type Spans = Vec<(i64, i64)>;

/// From each line `opens` matches to the next one `closes` matches; one never
/// closed runs to `end`.
fn spans_in(log: &str, end: i64, opens: impl Fn(&str) -> bool, closes: impl Fn(&str) -> bool) -> Spans {
    let mut out = Vec::new();
    let mut from = None;
    for (t, words) in log_lines(log) {
        match from {
            None if opens(words) => from = Some(t),
            Some(f) if closes(words) => {
                out.push((f, t));
                from = None;
            }
            _ => {}
        }
    }
    out.extend(from.map(|f| (f, end)));
    out
}

/// `spans` without what `cut` covers.
fn minus(mut spans: Spans, cut: &[(i64, i64)]) -> Spans {
    for &(c, d) in cut {
        spans = spans.into_iter().flat_map(|(a, b)| [(a, b.min(c)), (a.max(d), b)]).filter(|(a, b)| b > a).collect();
    }
    spans
}

/// The seconds of `from..to` that `spans` cover, an overlap counted once.
fn covered_seconds(mut spans: Spans, from: i64, to: i64) -> i64 {
    spans.sort_unstable();
    let (mut at, mut sum) = (from, 0);
    for (a, b) in spans {
        let (a, b) = (a.max(at), b.min(to));
        if b > a {
            sum += b - a;
            at = b;
        }
    }
    sum
}

/// When the list log records the barrier of a group of `members` as passed.
fn passed_at(list: &str, members: &[String]) -> Option<i64> {
    log_lines(list)
        .filter(|(_, l)| l.strip_prefix("passed ").is_some_and(|rest| rest.split(" · ").next().unwrap_or("").split_whitespace().any(|id| members.iter().any(|m| m == id))))
        .map(|(t, _)| t)
        .max()
}

/// From a row's start to its landing: its verifier works after its seat has
/// gone. A row that never landed ends where its seat or its status says.
fn under_way(log: &str, end: i64) -> Spans {
    let lands = log_lines(log).any(|(_, l)| l.starts_with("wsp: landed "));
    let begins = |l: &str| l.starts_with("started by wsp: ") || l.starts_with("claimed by ") || l.starts_with("→ doing");
    let stops = |l: &str| {
        ["wsp: landed ", "parked: ", "→ parked", "→ todo", "→ blocked"].iter().any(|k| l.starts_with(k))
            || (!lands && ["→ review", "→ done", "released"].iter().any(|k| l.starts_with(k)))
    };
    spans_in(log, end, begins, stops)
}

/// The seconds of `from..to` the logs say stood parked or held (`wsp-1196`).
/// `groups` are the list's members and `rows` their logs, each by its group.
/// A park of the list counts whole. A hold of the list, and a park of one row,
/// count only where no other member was under way: the rest was worked. A row's
/// park counts only while its group was up, from the pass before it to its own.
fn stood_seconds(list: &str, groups: &[Vec<String>], rows: &[(usize, String)], from: i64, to: i64) -> i64 {
    let working: Vec<Spans> = rows.iter().map(|(_, r)| under_way(r, to)).collect();
    let mut stood = spans_in(list, to, |l| l.starts_with("parked — "), |l| l == "resumed" || l.starts_with("resumed · "));
    let held = spans_in(
        list,
        to,
        |l| l.starts_with("held — "),
        |l| ["resumed", "go", "started", "passed "].iter().any(|k| l.starts_with(k)),
    );
    stood.extend(minus(held, &working.concat()));
    for (i, (g, r)) in rows.iter().enumerate() {
        // No pass recorded for the group before: this one is not known to have
        // come up, and nothing of its parks is taken out.
        let up = match g.checked_sub(1) {
            None => Some(from),
            Some(before) => passed_at(list, &groups[before]),
        };
        let Some(up) = up else { continue };
        let down = passed_at(list, &groups[*g]).unwrap_or(to);
        let parked = spans_in(
            r,
            to,
            |l| l.starts_with("parked: ") || l.starts_with("→ parked"),
            |l| l.starts_with("claimed by ") || l.starts_with("started by wsp: ") || (l.starts_with("→ ") && !l.starts_with("→ parked")),
        );
        let parked: Spans = parked.into_iter().map(|(a, b)| (a.max(up), b.min(down))).filter(|(a, b)| b > a).collect();
        let others: Spans = working.iter().enumerate().filter(|(j, _)| *j != i).flat_map(|(_, s)| s.clone()).collect();
        stood.extend(minus(parked, &others));
    }
    covered_seconds(stood, from, to)
}

/// The list's run as its log and its rows' logs record it.
struct LogWall {
    /// The first `started` line.
    start: i64,
    /// The last pass, or where the list has none, the last landing of a member
    /// after the start.
    end: i64,
    /// Of `start..end`, the seconds parked or held ([`stood_seconds`]).
    stood: i64,
}

fn wall_in_logs(store: &Store, w: &Worklist) -> Option<LogWall> {
    let list = w.section("Log").unwrap_or_default();
    // Archived rows too: a cleared list's rows are mostly gone from `tasks/`.
    let groups: Vec<Vec<String>> = w.groups().iter().map(|g| g.members.clone()).collect();
    let rows: Vec<(usize, String)> = groups
        .iter()
        .enumerate()
        .flat_map(|(g, members)| members.iter().map(move |m| (g, m)))
        .filter_map(|(g, m)| Some((g, crate::timeline::read_row(store, m).ok()?.section("Log")?)))
        .collect();
    let by_run = format!("started by wsp: {} group ", w.id);
    let start = log_lines(&list)
        .filter(|(_, l)| *l == "started" || l.starts_with("started · "))
        .chain(rows.iter().flat_map(|(_, r)| log_lines(r)).filter(|(_, l)| l.starts_with(&by_run)))
        .map(|(t, _)| t)
        .min()?;
    let pass = log_lines(&list).filter(|(_, l)| l.starts_with("passed ")).map(|(t, _)| t).max();
    let end = pass.or_else(|| rows.iter().flat_map(|(_, r)| log_lines(r)).filter(|(t, l)| *t > start && l.starts_with("wsp: landed ")).map(|(t, _)| t).max())?;
    (end > start).then(|| LogWall { start, end, stood: stood_seconds(&list, &groups, &rows, start, end) })
}

/// `effort` as a retro reads it (`wsp-781`). Where it has no wall — the event
/// and cycle logs it is computed from do not reach back to the list — the wall
/// is rebuilt from the list's and rows' logs, less what they say stood parked or
/// held, and the bucket and per-row zeros go, since nothing measured them. A
/// wall of a finished list whose effort data has seconds for only some of its
/// rows is checked against the logs, and rebuilt where they run over a tenth
/// longer (`wsp-1196`). `totals.wall_note` says which happened.
pub fn with_log_wall(store: &Store, w: &Worklist, effort: &Value) -> Value {
    let mut v = effort.clone();
    if !v["totals"]["wall_note"].is_null() {
        return v;
    }
    let read = Figures::of(effort).wall;
    let members: Vec<String> = w.groups().iter().flat_map(|g| g.members.clone()).collect();
    let timed = members
        .iter()
        .filter(|id| effort["groups"].as_array().into_iter().flatten().flat_map(|g| g["members"].as_array().into_iter().flatten()).any(|m| m["task"] == id.as_str() && m["wall_seconds"].as_i64().unwrap_or(0) > 0))
        .count();
    if read > 0 && (timed == members.len() || effort["totals"]["still_running"] == true) {
        return v;
    }
    let found = wall_in_logs(store, w);
    let has = if read > 0 { format!("had seconds for only {timed} of the list's {} rows", members.len()) } else { "had none".to_string() };
    if read > 0 {
        match &found {
            // The logs bear the read wall out.
            // Net of what stood, so a rebuilt wall is never under the read one.
            Some(l) if l.end - l.start - l.stood <= read + read / 10 => return v,
            Some(_) => {}
            None => {
                v["totals"]["wall_note"] = serde_json::json!(format!("The effort data {has}, and the logs record no start and end to check its wall against: it may be under-counted."));
                return v;
            }
        }
    }
    v["totals"]["wall_seconds"] = serde_json::json!(found.as_ref().map(|l| l.end - l.start - l.stood));
    v["totals"]["wall_buckets"] = Value::Null;
    v["totals"]["wall_note"] = serde_json::json!(match &found {
        Some(l) => format!("The wall was rebuilt from the list's and its rows' logs, {} to {}, less {} they record as parked or held: the effort data {has}. There are no bucket or wait figures, and any zero or missing figure in effort.json below is unread, not measured. Attribute it from the logs below.", util::iso_at(l.start), util::iso_at(l.end), mins(l.stood)),
        None => "The wall figure is missing: the effort data has none, and the list's and its rows' logs record no start and end to rebuild it from. Any zero in effort.json below is unread, not measured. Attribute no wall figure; say in `done` that it is missing.".to_string(),
    });
    for g in v["groups"].as_array_mut().into_iter().flatten() {
        g["wall_seconds"] = Value::Null;
        for m in g["members"].as_array_mut().into_iter().flatten() {
            // A row that was timed keeps its figure.
            if read <= 0 || m["wall_seconds"].as_i64().unwrap_or(0) <= 0 {
                m["wall_seconds"] = Value::Null;
            }
        }
    }
    v
}

/// The guards, given the figures the list has.
pub fn eligible_with(store: &Store, w: &Worklist, rows: usize, wall: i64) -> Result<(), String> {
    if w.no_retro {
        return Err(format!("{} was run with --no-retro", w.id));
    }
    if crate::retro_series::is_series_id(&w.id) || crate::retro_series::is_retros_list(w) {
        return Err(format!("{} is a retro list; a retro list gets no retro", w.id));
    }
    if project_off(store, w) {
        return Err(format!("the project of {} says retro = off", w.id));
    }
    if let Some((at, seat)) = &w.retro {
        return Err(format!("a retro already ran for {} ({at}, seat {seat})", w.id));
    }
    if rows < MIN_ROWS {
        return Err(format!("{} has {rows} rows; a retro wants at least {MIN_ROWS}", w.id));
    }
    if wall < MIN_WALL {
        return Err(format!("{} ran {} of wall; a retro wants at least {}", w.id, mins(wall), mins(MIN_WALL)));
    }
    Ok(())
}

/// Whether the list gets a retro, and if not why not.
pub fn eligible(store: &Store, w: &Worklist) -> Result<(), String> {
    eligible_by(store, w, &crate::cmd_report::effort(store, w, None))
}

/// [`eligible`] off a reading already taken.
pub fn eligible_by(store: &Store, w: &Worklist, effort: &Value) -> Result<(), String> {
    let f = Figures::of(&with_log_wall(store, w, effort));
    eligible_with(store, w, f.rows.max(w.groups().iter().map(|g| g.members.len()).sum()), f.working_wall())
}

fn read_effort(slug: &str) -> Option<Value> {
    let t = std::fs::read_to_string(crate::cmd_report::dir(slug).join("effort.json")).ok()?;
    serde_json::from_str(&t).ok()
}

/// The last [`BASELINE`] cleared lists' figures, newest first, read from the
/// `effort.json` each left: this list is never its own baseline. A report that
/// reads its done list as still running was cut before the last pass, so its
/// wall is partial and it is skipped (`wsp-862`).
pub fn baseline(store: &Store, w: &Worklist) -> Vec<Figures> {
    let mut found: Vec<(String, Figures)> = store
        .worklists()
        .into_iter()
        .filter(|o| o.id != w.id && o.status() == crate::model::WorklistStatus::Done && !o.is_cancelled())
        .filter_map(|o| {
            let v = read_effort(&o.id).filter(|v| v["totals"]["still_running"] != true)?;
            let f = Figures::of(&v);
            (f.wall > 0).then(|| (v["generated"].as_str().unwrap_or("").to_string(), Figures { list: o.id.clone(), ..f }))
        })
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0));
    found.into_iter().take(BASELINE).map(|(_, f)| f).collect()
}

fn tail(text: &str, keep: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let from = lines.len().saturating_sub(keep);
    lines[from..].join("\n")
}

/// The row's own log lines about its life: started, claimed, first turn,
/// landed, held by a verifier.
fn row_life(store: &Store, id: &str) -> String {
    let log = crate::timeline::read_row(store, id).ok().and_then(|t| t.section("Log")).unwrap_or_default();
    let keys = ["started", "claimed", "spawn", "first", "landed", "review", "verif", "released", "blocked"];
    let lines: Vec<&str> = log.lines().filter(|l| keys.iter().any(|k| l.to_lowercase().contains(k))).collect();
    tail(&lines.join("\n"), 8)
}

/// The retro doc, compiled in: its `## Standing questions` section goes into every packet.
const DOC: &str = include_str!("../docs/retro.md");

/// The body of the `## Standing questions` section of `doc`, up to the next `## ` heading.
pub fn standing_questions(doc: &str) -> String {
    let mut out = Vec::new();
    let mut on = false;
    for l in doc.lines() {
        if l.starts_with("## ") {
            if on {
                break;
            }
            on = l.trim_end() == "## Standing questions";
            continue;
        }
        if on {
            out.push(l);
        }
    }
    out.join("\n").trim().to_string()
}

/// The packet for the retro seat, off the figures handed in.
pub fn packet_from(store: &Store, w: &Worklist, effort: &Value, base: &[Figures], cycle: &str) -> String {
    let mut o = String::new();
    let effort = &with_log_wall(store, w, effort);
    let f = Figures::of(effort);
    o.push_str(&format!("# Retro · {} · {}\n\n", w.id, w.title));
    if f.cut_at.is_some() {
        o.push_str(&format!("You are the retro seat of `{}`, a list still running: {} rows, {} of wall. The list has no pass yet, so the wall is partial — from the list's start (the first spawn where none is recorded) to the cut, not to a last pass; each group's window opens at the previous group's pass, group 1's at the list's start, as does one behind a group finished by then — and a retro row on the list counts in it. Read where the wall went so far, name the causes, and file what is worth filing. Nothing here is a task to implement.\n\n", w.id, f.rows, f.wall_words()));
    } else if f.wall <= 0 {
        o.push_str(&format!("You are the retro seat of `{}`, a cleared list: {} rows, wall missing. Name the causes the logs show, and file what is worth filing. Nothing here is a task to implement.\n\n", w.id, f.rows));
    } else {
        o.push_str(&format!("You are the retro seat of `{}`, a cleared list: {} rows, {} of wall. Read where the wall went, name the causes, and file what is worth filing. Nothing here is a task to implement.\n\n", w.id, f.rows, f.wall_words()));
    }

    o.push_str("## Rules\n\n");
    for r in [
        "Attribute the wall to its causes within 10 %: the causes you name must add up to the wall to within a tenth of it. Where a person parked or held the list the wall is shown with and without the park and the hold: neither is a cause to fix (a person stopped the list; the park's entry says who parked it, and each hold is named under the wall, its seconds inside waiting), so attribute the wall without both.",
        "Name every cause that is over 10 minutes in total or over 10 % of the wall — even one with nothing to fix.",
        "Search every project's rows before you file anything: `wsp ls --all` (every project, rows at review included, and the `landed` ones too — a bare `wsp ls` lists only your own project), then `wsp show <row>` on what looks like it. Where one of these commands is denied (`wsp find --all`, a second `wsp ls --all`, `wsp show`), do not stop: file the unambiguous defects anyway, and name in each row's evidence the search you could not finish.",
        "Where an open row already covers a cause, add the new evidence to it with `wsp retro note` — do not file a duplicate. Where a `landed` row already fixed the cause, note it on that row (\"recurs / fixed by\") instead of filing it again.",
        &format!("File at most {MAX_NEW} new rows."),
        "A **defect** is something that did not do what it was built or documented to do: a bug, a stall that a documented rule should have prevented, a measurement that is wrong. It goes on the planned retro list. A **strategic** question is a choice between ways of working — cap, parallelism, ordering, the shape of a plan, what to spend — where nothing is broken and a person must decide. It goes on the asked list, with `--ask`. When in doubt, strategic.",
        "A retro never edits a plan, a project file, a setting or any other list. It files rows, notes rows, and ends with `done`.",
    ] {
        o.push_str(&format!("- {r}\n"));
    }

    o.push_str("\n## How you file\n\nOnly through these verbs; each FILE is a file you wrote under `$WSP_SCRATCH`, never in your tree (prose goes through a file, written with `<<'EOF'`):\n\n```\n");
    o.push_str(SYNTAX);
    o.push_str(&format!("\n```\n\nA `--defect` takes `--fix` and `--done-when`; a `--strategic` question takes `--ask` instead and is refused, with nothing filed, if given `--fix` or `--done-when`. `--ask FILE` is JSON, never a plain sentence: `{{\"kind\":\"ask\",\"questions\":[{{\"question\":\"…\",\"header\":\"…\",\"options\":[{{\"label\":\"…\",\"description\":\"…\"}}]}}]}}`, each question with 2 to 4 options.\n\n`done` takes prose: a summary in plain text, with the causes you attributed the wall to and what you filed or noted. Nothing in it is parsed; `retro.html` shows it as written.\n\nThe check you record for your exit is `wsp retro recorded {}`, never `wsp retro done`: a barrier re-runs a check at the trunk, `recorded` only reads (exit 0 once a `done` is recorded, 1 before) and `done` would fail there.\n\nCommit nothing: your work is the record, so the row has nothing to land, and `wsp submit` refuses a retro row that has a commit.\n\n", w.id));

    let standing = standing_questions(DOC);
    if !standing.is_empty() {
        o.push_str("## Standing questions\n\nAnswer each standing question below for this list in `done` — a sentence or two, with figures from effort.json. File under `--strategic` only when this list's evidence makes the case; a question with nothing to show is answered \"nothing here\", not filed.\n\n");
        o.push_str(&standing);
        o.push_str("\n\n");
    }

    o.push_str(&format!("## The wall: {}\n\n", f.wall_words()));
    if let Some(note) = effort["totals"]["wall_note"].as_str() {
        o.push_str(&format!("{note}\n"));
    }
    for (b, s) in &f.buckets {
        let pct = if f.wall > 0 { *s as f64 * 100.0 / f.wall as f64 } else { 0.0 };
        o.push_str(&format!("- {b}: {} ({pct:.0} %)\n", mins(*s)));
    }
    let wb = &effort["totals"]["wall_buckets"];
    if !f.held_by.is_empty() {
        o.push_str("\nHeld by a person (inside waiting):\n");
        for (why, s) in &f.held_by {
            o.push_str(&format!("- {why} — {}\n", mins(*s)));
        }
    }
    if let Some(a) = wb["waiting_by_cause"].as_array().filter(|a| !a.is_empty()) {
        o.push_str("\nWaiting, by cause:\n");
        for c in a {
            o.push_str(&format!("- {} — {}\n", c["cause"].as_str().unwrap_or(""), mins(c["seconds"].as_i64().unwrap_or(0))));
        }
    }
    if let Some(a) = wb["named"].as_array().filter(|a| !a.is_empty()) {
        o.push_str("\nThe biggest stalls and barrier runs:\n");
        for c in a {
            o.push_str(&format!("- group {} · {} · {}\n", c["group"], c["what"].as_str().unwrap_or(""), mins(c["seconds"].as_i64().unwrap_or(0))));
        }
    }

    o.push_str("\n## effort.json\n\n```json\n");
    o.push_str(&serde_json::to_string_pretty(effort).unwrap_or_default());
    o.push_str("\n```\n");

    o.push_str("\n## The rows: spawn → claimed → first turn → landed → verifier-held\n\n");
    for (gi, g) in effort["groups"].as_array().into_iter().flatten().enumerate() {
        for m in g["members"].as_array().into_iter().flatten() {
            let id = m["task"].as_str().unwrap_or("");
            let s = |k: &str| m[k].as_i64().map_or("—".to_string(), |v| format!("{v}s"));
            o.push_str(&format!(
                "### {id} (group {})\n\nwall {} · spawn to first line {} · verifier spawn to first line {} · verifier tests {} · verdict to despawn {}\n\n",
                gi + 1,
                s("wall_seconds"),
                s("spawn_to_first_line_seconds"),
                s("verifier_spawn_to_first_line_seconds"),
                m["verifier_test_seconds"].as_i64().map_or("not measured".to_string(), |v| format!("{v}s")),
                s("verdict_to_despawn_seconds"),
            ));
            let life = row_life(store, id);
            if !life.is_empty() {
                o.push_str(&format!("```\n{life}\n```\n\n"));
            }
        }
    }

    o.push_str("## The list's log\n\n```\n");
    o.push_str(w.section("Log").unwrap_or_default().trim());
    o.push_str("\n```\n\n## cycle.log lines naming the list\n\n```\n");
    let mine: Vec<&str> = cycle.lines().filter(|l| l.contains(w.id.as_str())).collect();
    o.push_str(&tail(&mine.join("\n"), 300));
    o.push_str("\n```\n\n## Baseline: the last cleared lists\n\n");
    if base.is_empty() {
        o.push_str("No cleared list has left an `effort.json` to compare with.\n");
    }
    for b in base {
        o.push_str(&format!("- {}\n", b.line()));
    }
    o.push_str(&format!("\nThis list: {}\n", f.line()));
    o
}

/// The packet for the retro seat of a cleared list.
pub fn packet(store: &Store, w: &Worklist) -> String {
    packet_of(store, w, &crate::cmd_report::effort(store, w, None))
}

/// [`packet`] off a reading already taken.
pub fn packet_of(store: &Store, w: &Worklist, effort: &Value) -> String {
    let cycle = std::fs::read_to_string(store.state_file("cycle.log")).unwrap_or_default();
    packet_from(store, w, effort, &baseline(store, w), &cycle)
}

pub const VERBS: &[crate::verbs::Verb] = &[crate::verbs::Verb {
    names: &["retro"],
    run: retro,
    help: &[crate::verbs::Help {
        section: crate::verbs::Section::Worklists,
        order: 290,
        text: r##"  wsp retro <list> | show <list>      the retro that ran on a cleared list: row, seat, the
                                    `done` text, outputs; starts nothing
  wsp retro recorded <list>           exit 0 only when the list's retro has recorded its `done`;
                                    a read, so a barrier can re-run it as a check
  wsp retro <list> --packet|--check   its packet, or whether it gets a retro and why not
  wsp retro start <list> [--replaces ROW] [--workspace private]
                                    start a retro by hand (filed in the workspace most of
                                    the list's members are in; `--workspace private` keeps
                                    it, and what it files, private); refused while the list's retro
                                    row is open or at review unless ROW names it, and
                                    from a verifier seat"##,
    }],
}];

/// `wsp retro <list> --packet | --check`.
pub fn retro(store: &Store, args: &Args) -> i32 {
    match args.rest.first().map(String::as_str) {
        Some("file") if args.rest.len() > 1 => return crate::retro_run::file(store, args),
        Some("note") if args.rest.len() > 1 => return crate::retro_run::note(store, args),
        Some("done") if args.rest.len() > 1 => return crate::retro_run::done(store, args),
        Some("withdraw") if args.rest.len() > 1 => return crate::retro_run::withdraw(store, args),
        Some("show") if args.rest.len() > 1 => return crate::retro_run::show(store, &args.rest[1]),
        Some("recorded") if args.rest.len() > 1 => return crate::retro_run::recorded(store, &args.rest[1]),
        Some("start") if args.rest.len() > 1 => return crate::retro_run::start_by_hand(store, args),
        _ => {}
    }
    let Some(slug) = args.rest.first().cloned() else {
        eprintln!("usage: wsp retro <list> [--packet | --check]\n{SYNTAX}");
        return 2;
    };
    let Some(w) = store.worklist(&slug) else {
        eprintln!("wsp: no list `{slug}`");
        return 1;
    };
    if args.has("at-clear") {
        // What a clear launches (`cycle::launch_out`), so the engine names no
        // module above it: the guards run here, and a skip is logged.
        crate::retro_run::at_clear(store, &w);
        return 0;
    }
    if args.has("packet") {
        print!("{}", packet(store, &w));
        return 0;
    }
    if args.has("check") {
        match eligible(store, &w) {
            Ok(()) => println!("{} {}: eligible", "retro", w.id),
            Err(why) => println!("{} {}: not eligible — {why}", "retro", w.id),
        }
        return 0;
    }
    // Bare: read, never start. Starting takes `wsp retro start <list>`.
    crate::retro_run::show(store, &slug)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn list(store: &Store, id: &str) -> Worklist {
        let mut w = Worklist::new(id, "A list");
        w.body = "## Groups\n\n1. a-1 a-2 a-3\n".into();
        store.save_worklist(&w).unwrap();
        w
    }

    fn effort(list: &str) -> Value {
        json!({
            "list": list, "generated": "2026-11-07T10:00:00Z",
            "totals": { "wall_seconds": 7200, "wall_buckets": {
                "wall_seconds": 7200, "working_seconds": 3000, "waiting_seconds": 2400, "serialised_seconds": 600,
                "barrier_run_seconds": 600, "check_seat_seconds": 300, "between_groups_seconds": 300,
                "waiting_by_cause": [{ "cause": "blocked on a person", "seconds": 1800 }],
                "named": [{ "group": 1, "bucket": "waiting", "what": "a-2 — blocked", "row": "a-2", "seconds": 1800 }],
            }},
            "groups": [{ "group": 1, "members": [
                { "task": "a-1", "wall_seconds": 900, "spawn_to_first_line_seconds": 40 },
                { "task": "a-2", "wall_seconds": 2000 }, { "task": "a-3", "wall_seconds": 700 } ]}],
        })
    }

    #[test]
    fn the_guards_each_say_why() {
        let (_env, store) = crate::testkit::isolated_store("retro-guards");
        let mut w = list(&store, "l");
        assert_eq!(eligible_with(&store, &w, 3, 1800), Ok(()));
        assert!(eligible_with(&store, &w, 2, 7200).unwrap_err().contains("at least 3"));
        assert!(eligible_with(&store, &w, 3, 1799).unwrap_err().contains("wall"));
        w.no_retro = true;
        assert!(eligible_with(&store, &w, 9, 9999).unwrap_err().contains("--no-retro"));
        w.no_retro = false;
        w.retro = Some(("2026-11-07T10:00:00Z".into(), "cpd-1".into()));
        assert!(eligible_with(&store, &w, 9, 9999).unwrap_err().contains("already ran"));
    }

    #[test]
    fn a_retro_series_list_gets_no_retro_even_with_the_flag_off() {
        let (_env, store) = crate::testkit::isolated_store("retro-guards-series");
        for id in ["retro-7", "retro-ask-2"] {
            let w = list(&store, id);
            assert!(!w.no_retro);
            assert!(eligible_with(&store, &w, 9, 9999).unwrap_err().contains("a retro list gets no retro"), "{id}");
        }
        let w = list(&store, "retro-notes");
        assert_eq!(eligible_with(&store, &w, 9, 9999), Ok(()));
    }

    #[test]
    fn the_flag_and_the_record_survive_a_save() {
        let (_env, store) = crate::testkit::isolated_store("retro-record");
        let mut w = list(&store, "l");
        w.no_retro = true;
        w.retro = Some(("t".into(), "s".into()));
        store.save_worklist(&w).unwrap();
        let r = store.worklist("l").unwrap();
        assert!(r.no_retro);
        assert_eq!(r.retro, Some(("t".into(), "s".into())));
    }

    #[test]
    fn a_project_saying_retro_off_stops_it() {
        let (_env, store) = crate::testkit::isolated_store("retro-off");
        let mut p = crate::model::Project::new("proj");
        p.body = "## Settings\n\nretro = off\n".into();
        store.save_project(&p).unwrap();
        let mut w = list(&store, "l");
        w.project = Some("proj".into());
        assert!(eligible_with(&store, &w, 9, 9999).unwrap_err().contains("retro = off"));
    }

    #[test]
    fn the_headers_wall_is_the_buckets_total_so_the_lines_under_it_sum_to_it() {
        // totals.wall_seconds reads 3780 s; the buckets are 3600 s and say so.
        let mut e = effort("l");
        e["totals"]["wall_seconds"] = json!(3780);
        let wb = &mut e["totals"]["wall_buckets"];
        for (k, v) in [("wall_seconds", 3600), ("working_seconds", 1000), ("waiting_seconds", 1200), ("serialised_seconds", 600), ("barrier_run_seconds", 300), ("check_seat_seconds", 300), ("between_groups_seconds", 200), ("attributed_seconds", 3600)] {
            wb[k] = json!(v);
        }
        let f = Figures::of(&e);
        assert_eq!(f.wall, 3600);
        assert_eq!(f.buckets.iter().map(|(_, s)| s).sum::<i64>(), f.wall, "{f:?}");
        assert!(f.line().contains("wall 60m"), "{}", f.line());
    }

    #[test]
    fn the_packet_carries_the_figures_the_rules_and_the_syntax() {
        let (_env, store) = crate::testkit::isolated_store("retro-packet");
        let w = list(&store, "l");
        let base = vec![Figures::of(&effort("old-1"))];
        let p = packet_from(&store, &w, &effort("l"), &base, "x l group 2: waits — room\nx other\n");
        for want in ["wsp ls --all", "the search you could not finish", "`landed` row already fixed", "`done` takes prose", "within 10 %", "10 minutes", "at most 5 new rows", "When in doubt, strategic", "never edits a plan", SYNTAX, "blocked on a person", "a-2 — blocked", "### a-1 (group 1)", "waits — room", "old-1 · 3 rows · wall 120m", "\"wall_seconds\": 7200"] {
            assert!(p.contains(want), "packet lacks `{want}`:\n{p}");
        }
        assert!(!p.contains("x other"), "only the list's own cycle lines");
    }

    #[test]
    fn the_packet_shows_the_two_kinds_apart_and_names_the_ask_json_format() {
        let (_env, store) = crate::testkit::isolated_store("retro-kinds");
        let w = list(&store, "l");
        let p = packet_from(&store, &w, &effort("l"), &[], "");
        let line = |kind: &str| SYNTAX.lines().find(|l| l.starts_with("wsp retro file") && l.contains(kind)).unwrap_or_else(|| panic!("no {kind} line in {SYNTAX}"));
        let (defect, strategic) = (line("--defect"), line("--strategic"));
        assert!(defect.contains("--fix FILE") && defect.contains("--done-when FILE") && !defect.contains("--ask"), "{defect}");
        assert!(strategic.contains("--ask FILE") && !strategic.contains("--fix") && !strategic.contains("--done-when"), "{strategic}");
        assert!(!SYNTAX.lines().any(|l| l.contains("--defect|--strategic")), "{SYNTAX}");
        for want in ["--ask FILE` is JSON", "\"kind\":\"ask\"", "\"questions\"", "is refused, with nothing filed"] {
            assert!(p.contains(want), "packet lacks `{want}`:\n{p}");
        }
    }

    #[test]
    fn the_packet_carries_the_standing_questions_verbatim() {
        let (_env, store) = crate::testkit::isolated_store("retro-standing");
        let w = list(&store, "l");
        let p = packet_from(&store, &w, &effort("l"), &[], "");
        let want = standing_questions(DOC);
        assert!(want.contains("The governor cycle"), "docs/retro.md lacks the governor-cycle question:\n{want}");
        assert!(p.contains("## Standing questions\n"), "{p}");
        assert!(p.contains(&want), "the section is carried verbatim:\n{p}");
        assert!(p.contains("Answer each standing question"), "{p}");
        assert!(p.contains("only when this list's evidence makes the case"), "{p}");
        assert!(p.find("## Standing questions") < p.find("## The wall"));
    }

    /// `wsp-781`: a list that ran before the event log's first line reads a zero
    /// wall; its rows (archived ones too) and its own log still say when it ran.
    #[test]
    fn a_zero_wall_is_rebuilt_from_the_logs_or_said_to_be_missing() {
        let (_env, store) = crate::testkit::isolated_store("retro-log-wall");
        let mut w = list(&store, "l");
        w.body = "## Groups\n\n- 1  a-1  a-2  a-3\n".into();
        let mut zero = effort("l");
        zero["totals"] = json!({ "wall_seconds": 0, "wall_buckets": { "wall_seconds": 0, "working_seconds": 0 } });

        let p = packet_from(&store, &w, &zero, &[], "");
        for want in ["3 rows, wall missing", "## The wall: missing\n", "The wall figure is missing", "This list: l · 3 rows · wall missing · no bucket figures"] {
            assert!(p.contains(want), "packet lacks `{want}`:\n{p}");
        }
        assert!(!p.contains("0m") && !p.contains("- working:"), "{p}");

        let mut t = crate::model::Task::new("a row", "a-1");
        t.body = "## Log\n\n- 2026-11-18T17:12:02Z started by wsp: l group 1\n- 2026-11-18T20:30:00Z wsp: landed abc on a-1\n- 2026-11-19T10:00:00Z → done\n".into();
        store.save_task(&t).unwrap();
        // No pass on the list: the last landing ends it.
        assert_eq!(Figures::of(&with_log_wall(&store, &w, &zero)).wall, 11878);

        let from = store.task_path("a-1");
        let to = store.archive_dir().join("2026-11").join("a-1.md");
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::rename(from, to).unwrap();
        w.body.push_str("\n## Log\n\n- 2026-11-18T17:12:02Z started\n- 2026-11-18T20:38:53Z passed a-1 a-2 a-3 · go\n- 2026-11-20T11:00:00Z timing retro — x by hand\n");
        let p = packet_from(&store, &w, &zero, &[], "");
        for want in ["3 rows, 207m of wall", "## The wall: 207m\n", "rebuilt from the list's and its rows' logs, 2026-11-18T17:12:02Z to 2026-11-18T20:38:53Z", "wsp: landed abc on a-1"] {
            assert!(p.contains(want), "packet lacks `{want}`:\n{p}");
        }
        assert!(!p.contains("- working:"), "{p}");
        assert_eq!(eligible_by(&store, &w, &zero), Ok(()));
        // A wall that was read stands.
        assert_eq!(with_log_wall(&store, &w, &effort("l")), effort("l"));
    }

    /// `wsp-1196`: seconds for one row of three give a nonzero wall that is only
    /// that row's: the logs' wall replaces it.
    #[test]
    fn a_partial_wall_is_rebuilt_from_the_logs() {
        let (_env, store) = crate::testkit::isolated_store("retro-partial-wall");
        let mut w = list(&store, "l");
        w.body = "## Groups\n\n- 1  a-1  a-2  a-3\n".into();
        let mut part = effort("l");
        part["totals"] = json!({ "wall_seconds": 900, "wall_buckets": { "wall_seconds": 900, "working_seconds": 900, "attributed_seconds": 900 } });
        for m in [1, 2] {
            part["groups"][0]["members"][m]["wall_seconds"] = json!(0);
        }
        // No logs to check it against: it stands, and is said to be partial.
        let p = packet_from(&store, &w, &part, &[], "");
        assert!(p.contains("## The wall: 15m\n") && p.contains("only 1 of the list's 3 rows"), "{p}");

        w.body.push_str("\n## Log\n\n- 2026-11-18T10:00:00Z started\n- 2026-11-18T12:00:00Z passed a-1 a-2 a-3 · go\n");
        let v = with_log_wall(&store, &w, &part);
        assert_eq!(Figures::of(&v).wall, 7200);
        assert_eq!(v["groups"][0]["members"][0]["wall_seconds"], 900, "a timed row keeps its figure");
        assert!(v["groups"][0]["members"][1]["wall_seconds"].is_null());
        assert!(packet_from(&store, &w, &part, &[], "").contains("## The wall: 120m\n"));

        // Logs that bear the wall out, and a list still running, leave it as read.
        let mut near = part.clone();
        near["totals"] = json!({ "wall_seconds": 7000 });
        assert_eq!(with_log_wall(&store, &w, &near), near);
        // Logs that run longer only by what stood parked leave it too.
        let mut parked = w.clone();
        parked.body.push_str("- 2026-11-18T10:05:00Z parked — night\n- 2026-11-18T11:55:00Z resumed\n");
        assert_eq!(with_log_wall(&store, &parked, &part), part);
        part["totals"]["still_running"] = json!(true);
        assert_eq!(with_log_wall(&store, &w, &part), part);
    }

    /// `wsp-1196`: parks and holds in the logs come out of a rebuilt wall, but
    /// not where another row was working.
    #[test]
    fn a_rebuilt_wall_leaves_out_what_stood_parked_or_held() {
        let (_env, store) = crate::testkit::isolated_store("retro-parked-wall");
        let mut w = list(&store, "l");
        w.body = "## Groups\n\n- 1  a-1  a-2  a-3\n\n## Log\n\n- 2026-11-18T10:00:00Z started\n- 2026-11-18T14:00:00Z passed a-1 a-2 a-3 · go\n".into();
        let mut zero = effort("l");
        zero["totals"] = json!({ "wall_seconds": 0 });
        let row = |id: &str, log: &str| {
            let mut t = crate::model::Task::new("a row", id);
            t.body = format!("## Log\n\n{log}");
            store.save_task(&t).unwrap();
        };
        let wall = |w: &Worklist| Figures::of(&with_log_wall(&store, w, &zero)).wall;

        row("a-1", "- 2026-11-18T10:00:00Z started by wsp: l group 1\n- 2026-11-18T11:00:00Z parked: later\n- 2026-11-18T12:00:00Z → todo\n");
        assert_eq!(wall(&w), 3 * 3600, "the hour the row stood parked is out");

        // Another row works the second half of the park: only the first goes.
        row("a-2", "- 2026-11-18T11:30:00Z claimed by pane x\n- 2026-11-18T13:00:00Z → review\n");
        assert_eq!(wall(&w), 4 * 3600 - 1800);

        // A hold, less what a-2 worked under it, and a park of the list, whole.
        w.body.push_str("- 2026-11-18T12:30:00Z held — a person\n- 2026-11-18T13:10:00Z resumed\n- 2026-11-18T13:30:00Z parked — night\n- 2026-11-18T13:50:00Z resumed · morning\n");
        assert_eq!(wall(&w), 4 * 3600 - 1800 - 600 - 1200);
        assert!(packet_from(&store, &w, &zero, &[], "").contains("less 60m they record as parked or held"));
    }

    /// `wsp-1196`: a row parked while the run works on another takes nothing
    /// out: not before its group is up, and not while the other is verified.
    #[test]
    fn a_park_beside_verifier_or_barrier_time_takes_nothing_out() {
        let (_env, store) = crate::testkit::isolated_store("retro-parked-beside");
        let mut w = list(&store, "l");
        let mut zero = effort("l");
        zero["totals"] = json!({ "wall_seconds": 0 });
        let row = |id: &str, log: &str| {
            let mut t = crate::model::Task::new("a row", id);
            t.body = format!("## Log\n\n{log}");
            store.save_task(&t).unwrap();
        };
        let wall = |w: &Worklist| Figures::of(&with_log_wall(&store, w, &zero)).wall;
        let verified = "- 2026-11-18T10:00:00Z started by wsp: l group 1\n- 2026-11-18T10:30:00Z released\n- 2026-11-18T10:30:00Z → review\n- 2026-11-18T11:00:00Z wsp: landed abc\n";

        // A later group's row, parked while the first is verified and the barrier runs.
        w.body = "## Groups\n\n- 1  a-1\n- 2  a-2\n\n## Log\n\n- 2026-11-18T10:00:00Z started\n- 2026-11-18T11:30:00Z passed a-1 · go\n- 2026-11-18T12:30:00Z passed a-2 · go\n".into();
        row("a-1", verified);
        row("a-2", "- 2026-11-18T09:00:00Z parked: after a-1\n- 2026-11-18T11:30:00Z → todo\n- 2026-11-18T11:30:00Z started by wsp: l group 2\n- 2026-11-18T12:30:00Z wsp: landed def\n");
        assert_eq!(wall(&w), 150 * 60);

        // The same group: only what is left after the other row landed comes out.
        w.body = "## Groups\n\n- 1  a-1  a-2\n\n## Log\n\n- 2026-11-18T10:00:00Z started\n- 2026-11-18T12:30:00Z passed a-1 a-2 · go\n".into();
        row("a-2", "- 2026-11-18T10:00:00Z parked: later\n- 2026-11-18T11:30:00Z → todo\n- 2026-11-18T11:30:00Z started by wsp: l group 1\n- 2026-11-18T12:00:00Z wsp: landed def\n");
        assert_eq!(wall(&w), 120 * 60);

        // Never taken back: it goes no further than its own group's pass.
        w.body = "## Groups\n\n- 1  a-2\n- 2  a-1\n\n## Log\n\n- 2026-11-18T09:30:00Z started\n- 2026-11-18T10:00:00Z passed a-2 · go\n- 2026-11-18T12:30:00Z passed a-1 · go\n".into();
        row("a-2", "- 2026-11-18T09:45:00Z parked: later\n");
        assert_eq!(wall(&w), 180 * 60 - 15 * 60);
    }

    #[test]
    fn the_section_ends_at_the_next_heading() {
        let doc = "# T\n\n## Standing questions\n\n- **A.** q\n\n## Other\n\nx\n";
        assert_eq!(standing_questions(doc), "- **A.** q");
        assert_eq!(standing_questions("# T\n## Other\n"), "");
    }

    #[test]
    fn the_baseline_is_the_last_three_cleared_lists_never_itself() {
        let (_env, store) = crate::testkit::isolated_store("retro-baseline");
        let w = list(&store, "now");
        for (i, id) in ["c1", "c2", "c3", "c4"].iter().enumerate() {
            let mut o = list(&store, id);
            o.set_status(crate::model::WorklistStatus::Done);
            store.save_worklist(&o).unwrap();
            let mut e = effort(id);
            e["generated"] = json!(format!("2026-11-0{}T10:00:00Z", i + 1));
            let d = crate::cmd_report::dir(id);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("effort.json"), e.to_string()).unwrap();
        }
        let b = baseline(&store, &w);
        assert_eq!(b.iter().map(|f| f.list.as_str()).collect::<Vec<_>>(), ["c4", "c3", "c2"]);

        // `wsp-862`: c4 is done, but its report was cut before its last pass.
        let mut e = effort("c4");
        e["generated"] = json!("2026-11-04T10:00:00Z");
        e["totals"]["still_running"] = json!(true);
        e["totals"]["cut_at"] = json!("2026-11-04T10:00:00Z");
        std::fs::write(crate::cmd_report::dir("c4").join("effort.json"), e.to_string()).unwrap();
        let b = baseline(&store, &w);
        assert_eq!(b.iter().map(|f| f.list.as_str()).collect::<Vec<_>>(), ["c3", "c2", "c1"]);
        let p = packet_from(&store, &w, &effort("now"), &b, "");
        assert!(!p.contains("still running, cut at"), "{p}");
    }

    /// A list a person parked: the packet and the baseline line give the wall with
    /// and without the park, and eligibility reads the working wall (`compounding-464`).
    #[test]
    fn a_parked_list_shows_the_wall_with_and_without_the_park() {
        let mut e = effort("l");
        e["totals"]["wall_buckets"]["parked_seconds"] = json!(4000);
        e["totals"]["wall_buckets"]["working_seconds"] = json!(0);
        let f = Figures::of(&e);
        assert_eq!((f.wall, f.parked, f.working_wall()), (7200, 4000, 3200));
        assert_eq!(f.wall_words(), "120m (53m without a 67m park)");
        assert!(f.line().contains("wall 120m (53m without a 67m park)") && f.line().contains("parked 67m"), "{}", f.line());
        let plain = Figures::of(&effort("l"));
        assert_eq!(plain.wall_words(), "120m");
        assert!(!plain.buckets.iter().any(|(b, _)| b == "parked"), "no park, no bucket line");
    }

    /// A person's hold, alone and beside a park: the packet gives the wall
    /// without both, names each hold, and asks for that wall to be attributed.
    #[test]
    fn a_held_list_shows_the_wall_without_the_park_and_the_hold() {
        let (_env, store) = crate::testkit::isolated_store("retro-held");
        let w = list(&store, "l");
        let why = "the list held — since 10:03: the runbook needs a person";
        let mut e = effort("l");
        e["totals"]["wall_buckets"]["held_seconds"] = json!(1700);
        e["totals"]["wall_buckets"]["held_by"] = json!([{ "why": why, "seconds": 1700 }]);
        let p = packet_from(&store, &w, &e, &[], "");
        for want in ["## The wall: 120m (92m without a 28m hold)\n", &format!("Held by a person (inside waiting):\n- {why} — 28m\n"), "attribute the wall without both"] {
            assert!(p.contains(want), "packet lacks `{want}`:\n{p}");
        }
        e["totals"]["wall_buckets"]["parked_seconds"] = json!(4000);
        let f = Figures::of(&e);
        assert_eq!((f.working_wall(), f.attributed_wall()), (3200, 1500));
        assert_eq!(f.wall_words(), "120m (25m without a 67m park and a 28m hold)");
        assert!(!packet_from(&store, &w, &effort("l"), &[], "").contains("Held by a person"));
    }
}
