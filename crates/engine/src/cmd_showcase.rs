//! `wsp initiative showcase` (init-3 C5): what an increment can be shown with.
//!
//! Items live in the initiative's artefacts folder, out of the repo, under
//! `showcase-I<n>/` as `index.json` plus the files it names. A leg or a row
//! nominates an item with `add`; the person marks it `seen`.
//!
//! ```text
//! wsp initiative showcase <id> [I<n>] [--json]
//! wsp initiative showcase add <id> I<n> --kind K --criterion C<n> --row <id> --minutes N --file F
//! wsp initiative showcase seen <id> <item> [--clear]
//! wsp initiative showcase run <id> <item> [--confirm]
//! ```
//!
//! The pure functions take the folder explicitly, so a test never touches the
//! real artefacts root.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};

use crate::base::args::Args;
use crate::store::Store;

pub const KINDS: [&str; 5] = ["screenshot", "recording", "walkthrough", "script", "summary"];
const USAGE: &str = "wsp initiative showcase <id> [I<n>] [--json] | add <id> I<n> --kind screenshot|recording|walkthrough|script|summary --criterion C<n> --row <id> --minutes N --file showcase-<name> | seen <id> <item> [--clear] | run <id> <item> [--confirm]";

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub id: String,
    pub increment: String,
    pub kind: String,
    pub criterion: String,
    pub row: String,
    pub minutes: u64,
    /// Relative to the initiative's artefacts folder.
    pub file: String,
    pub seen: bool,
    /// Who ran a script item in a pane, and when (empty until it has been run).
    pub ran_by: String,
    pub ran_at: String,
}

impl Item {
    fn json(&self) -> Value {
        json!({ "id": self.id, "increment": self.increment, "kind": self.kind, "criterion": self.criterion,
                "row": self.row, "minutes": self.minutes, "file": self.file, "seen": self.seen,
                "ran_by": self.ran_by, "ran_at": self.ran_at })
    }
    fn from_json(inc: &str, v: &Value) -> Item {
        let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
        Item {
            id: s("id"),
            increment: inc.to_string(),
            kind: s("kind"),
            criterion: s("criterion"),
            row: s("row"),
            minutes: v["minutes"].as_u64().unwrap_or(0),
            file: s("file"),
            seen: v["seen"].as_bool().unwrap_or(false),
            ran_by: s("ran_by"),
            ran_at: s("ran_at"),
        }
    }
}

fn norm_inc(s: &str) -> Option<String> {
    let t = s.trim().to_uppercase();
    let n = t.strip_prefix('I')?;
    (!n.is_empty() && n.chars().all(|c| c.is_ascii_digit())).then_some(t)
}

fn inc_dir(dir: &Path, inc: &str) -> PathBuf {
    dir.join(format!("showcase-{inc}"))
}

fn read_index(dir: &Path, inc: &str) -> Vec<Item> {
    let Ok(t) = std::fs::read_to_string(inc_dir(dir, inc).join("index.json")) else { return vec![] };
    let v: Value = serde_json::from_str(&t).unwrap_or(Value::Null);
    v["items"].as_array().map(|a| a.iter().map(|x| Item::from_json(inc, x)).collect()).unwrap_or_default()
}

fn write_index(dir: &Path, inc: &str, items: &[Item]) -> Result<(), String> {
    let d = inc_dir(dir, inc);
    std::fs::create_dir_all(&d).map_err(|e| format!("wsp: {}: {e}", d.display()))?;
    let v = json!({ "items": items.iter().map(|i| {
        let mut j = i.json();
        j.as_object_mut().map(|o| o.remove("increment"));
        j
    }).collect::<Vec<_>>() });
    let body = serde_json::to_string_pretty(&v).unwrap_or_default() + "\n";
    crate::store::write_atomic(&d.join("index.json"), &body).map_err(|e| format!("wsp: write failed: {e}"))
}

/// The increments that have a showcase folder, in order.
fn incs_on_disk(dir: &Path) -> Vec<String> {
    let mut v: Vec<(u64, String)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().to_string();
            let inc = norm_inc(n.strip_prefix("showcase-")?)?;
            Some((inc[1..].parse().ok()?, inc))
        })
        .collect();
    v.sort();
    v.into_iter().map(|(_, s)| s).collect()
}

/// Resolve `file` to a path inside `dir`; anything that lands outside is refused.
fn inside(dir: &Path, base: &Path, file: &str) -> Result<String, String> {
    let p = Path::new(file);
    let joined = if p.is_absolute() {
        p.to_path_buf()
    } else if base.join(p).exists() {
        base.join(p)
    } else {
        dir.join(p)
    };
    let root = dir.canonicalize().map_err(|e| format!("wsp: {}: {e}", dir.display()))?;
    let real = joined.canonicalize().map_err(|_| format!("wsp: no file `{file}`"))?;
    if !real.starts_with(&root) || !real.is_file() {
        return Err(format!("wsp: `{file}` is not a file inside {}", dir.display()));
    }
    Ok(real.strip_prefix(&root).unwrap_or(&real).display().to_string())
}

pub fn add(dir: &Path, criteria: &[String], inc: &str, kind: &str, criterion: &str, row: &str, minutes: u64, file: &str) -> Result<Item, String> {
    let inc = norm_inc(inc).ok_or_else(|| format!("wsp: `{inc}` is not an increment (I<n>)"))?;
    if !KINDS.contains(&kind) {
        return Err(format!("wsp: kind `{kind}` is not one of {}", KINDS.join("|")));
    }
    let criterion = criterion.to_uppercase();
    if !criteria.contains(&criterion) {
        return Err(format!("wsp: no criterion `{criterion}` — it has {}", if criteria.is_empty() { "none".into() } else { criteria.join(" ") }));
    }
    if row.is_empty() {
        return Err("wsp: --row <id> is needed".into());
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("wsp: {}: {e}", dir.display()))?;
    let asked = file;
    let file = inside(dir, &inc_dir(dir, &inc), file)?;
    // Evidence not named `showcase-…` would start a replan of the initiative it shows
    // when it was put (see `cmd_initiative::artefact_put`), so it is refused here.
    let base = file.rsplit('/').next().unwrap_or(&file);
    if !file.starts_with("showcase-") && !base.starts_with("showcase-") {
        return Err(format!("wsp: `{asked}` is not named `showcase-…`: put the evidence as `showcase-<name>` (wsp artefact put), or a file in showcase-I<n>/, so it starts no replan"));
    }
    let mut items = read_index(dir, &inc);
    let n = items.iter().filter_map(|i| i.id.strip_prefix('s').and_then(|x| x.parse::<u64>().ok())).max().unwrap_or(0) + 1;
    let item = Item { id: format!("s{n}"), increment: inc.clone(), kind: kind.into(), criterion, row: row.into(), minutes, file, seen: false, ran_by: String::new(), ran_at: String::new() };
    items.push(item.clone());
    write_index(dir, &inc, &items)?;
    Ok(item)
}

/// Mark an item seen (or clear it). `item` is `s<n>` or `<n>`; with several
/// increments holding the same id, `I<n>/s<m>` names one.
pub fn mark(dir: &Path, item: &str, seen: bool) -> Result<Item, String> {
    let (only, want) = match item.split_once('/') {
        Some((i, w)) => (norm_inc(i), w),
        None => (None, item),
    };
    let want = if want.starts_with('s') { want.to_string() } else { format!("s{want}") };
    let incs = match only {
        Some(i) => vec![i],
        None => incs_on_disk(dir),
    };
    let hits: Vec<(String, Vec<Item>)> = incs.into_iter().map(|i| (i.clone(), read_index(dir, &i))).filter(|(_, v)| v.iter().any(|x| x.id == want)).collect();
    match hits.len() {
        0 => Err(format!("wsp: no showcase item `{item}`")),
        1 => {
            let (inc, mut items) = hits.into_iter().next().unwrap();
            let it = items.iter_mut().find(|x| x.id == want).unwrap();
            it.seen = seen;
            let out = it.clone();
            write_index(dir, &inc, &items)?;
            Ok(out)
        }
        _ => Err(format!("wsp: `{item}` is in more than one increment — say I<n>/{want}")),
    }
}

/// A script item and its text. Only a `script` item runs; any other kind is refused.
pub fn script_of(dir: &Path, item: &str) -> Result<(Item, PathBuf, String), String> {
    let want = item.rsplit('/').next().unwrap_or(item);
    let want = if want.starts_with('s') { want.to_string() } else { format!("s{want}") };
    let only = item.split_once('/').and_then(|(i, _)| norm_inc(i));
    let incs = match only {
        Some(i) => vec![i],
        None => incs_on_disk(dir),
    };
    let mut hits: Vec<Item> = incs.iter().flat_map(|i| read_index(dir, i)).filter(|x| x.id == want).collect();
    if hits.len() > 1 {
        return Err(format!("wsp: `{item}` is in more than one increment — say I<n>/{want}"));
    }
    let it = hits.pop().ok_or_else(|| format!("wsp: no showcase item `{item}`"))?;
    if it.kind != "script" {
        return Err(format!("wsp: {}/{} is a {}, not a script — only a script runs", it.increment, it.id, it.kind));
    }
    let path = dir.join(&it.file);
    let body = std::fs::read_to_string(&path).map_err(|e| format!("wsp: {}: {e}", path.display()))?;
    Ok((it, path, body))
}

/// The whole script and what it says it touches (`# touches: …` lines).
pub fn show_script(it: &Item, path: &Path, body: &str) -> String {
    let touches: Vec<&str> = body.lines().filter_map(|l| l.trim().strip_prefix("# touches:")).map(|t| t.trim()).collect();
    let mut o = format!("script {}/{} ({}) — {}\n----\n{}", it.increment, it.id, it.file, path.display(), body);
    if !body.ends_with('\n') {
        o.push('\n');
    }
    o.push_str("----\n");
    if touches.is_empty() {
        o.push_str("touches: it says nothing about what it touches\n");
    } else {
        o.push_str(&format!("touches: {}\n", touches.join("; ")));
    }
    o
}

/// Open one new terminal pane through `place`, run the script in it, and record who and when on the item.
pub fn run_script(dir: &Path, item: &str, place: &dyn crate::place::Place, who: &str) -> Result<Item, String> {
    let (it, path, _) = script_of(dir, item)?;
    let order = crate::place::Order {
        label: format!("showcase {}/{}", it.increment, it.id),
        cwd: Some(dir.display().to_string()),
        show: true,
        ..Default::default()
    };
    let seat = place.open(&order).map_err(|e| format!("wsp: no pane: {e:?}"))?;
    let q = path.display().to_string().replace('\'', "'\\''");
    place.tell(&seat, &format!("sh '{q}'")).map_err(|e| format!("wsp: the pane would not take the script: {e:?}"))?;
    let mut items = read_index(dir, &it.increment);
    let mut out = it.clone();
    if let Some(x) = items.iter_mut().find(|x| x.id == it.id) {
        x.ran_by = who.to_string();
        x.ran_at = crate::util::now_iso();
        out = x.clone();
    }
    write_index(dir, &it.increment, &items)?;
    Ok(out)
}

pub fn summary(dir: &Path, criteria: &[String], inc: Option<&str>) -> Value {
    let incs = match inc {
        Some(i) => vec![i.to_string()],
        None => incs_on_disk(dir),
    };
    let items: Vec<Item> = incs.iter().flat_map(|i| read_index(dir, i)).collect();
    let seen = items.iter().filter(|i| i.seen).count();
    let mut by: serde_json::Map<String, Value> = criteria.iter().map(|c| (c.clone(), json!(0))).collect();
    for i in &items {
        let n = by.get(&i.criterion).and_then(|v| v.as_u64()).unwrap_or(0);
        by.insert(i.criterion.clone(), json!(n + 1));
    }
    json!({
        "increment": inc,
        "items": items.iter().map(|i| i.json()).collect::<Vec<_>>(),
        "count": items.len(),
        "total_minutes": items.iter().map(|i| i.minutes).sum::<u64>(),
        "seen": format!("{seen} of {} seen", items.len()),
        "seen_count": seen,
        "by_criterion": by,
    })
}

fn text(v: &Value) -> String {
    let mut o = String::new();
    for i in v["items"].as_array().into_iter().flatten() {
        o.push_str(&format!(
            "{} {}/{} {} {} {} {}m {}\n",
            if i["seen"].as_bool() == Some(true) { "[x]" } else { "[ ]" },
            i["increment"].as_str().unwrap_or(""), i["id"].as_str().unwrap_or(""), i["kind"].as_str().unwrap_or(""),
            i["criterion"].as_str().unwrap_or(""), i["row"].as_str().unwrap_or(""), i["minutes"], i["file"].as_str().unwrap_or("")
        ));
    }
    let by: Vec<String> = v["by_criterion"].as_object().into_iter().flatten().map(|(k, n)| format!("{k}:{n}")).collect();
    o.push_str(&format!("{} · {} min · {}\n", v["count"], v["total_minutes"], v["seen"].as_str().unwrap_or("")));
    if !by.is_empty() {
        o.push_str(&format!("by criterion {}\n", by.join(" ")));
    }
    o
}

/// Dispatch from `wsp initiative showcase …` (`args.rest[0]` is `showcase`).
pub fn showcase(store: &Store, args: &Args) -> i32 {
    let word = args.rest.get(1).map(|s| s.as_str());
    let (verb, at) = match word {
        Some("add") => ("add", 2),
        Some("seen") => ("seen", 2),
        Some("run") => ("run", 2),
        _ => ("show", 1),
    };
    let Some(needle) = args.rest.get(at) else {
        eprintln!("usage: {USAGE}");
        return 2;
    };
    let Some(i) = crate::cmd_initiative::find(store, needle) else {
        eprintln!("wsp: no initiative `{needle}`");
        return 1;
    };
    let dir = i.artefacts();
    let criteria: Vec<String> = i.criteria().into_iter().map(|r| r.id).collect();
    let fail = |e: String| {
        eprintln!("{e}");
        1
    };
    match verb {
        "add" => {
            let Some(inc) = args.rest.get(3) else {
                eprintln!("usage: {USAGE}");
                return 2;
            };
            let get = |k: &str| args.get(k).filter(|v| v != "true").unwrap_or_default();
            let Ok(minutes) = get("minutes").parse::<u64>() else {
                eprintln!("wsp: --minutes N (whole minutes) is needed");
                return 2;
            };
            match add(&dir, &criteria, inc, &get("kind"), &get("criterion"), &get("row"), minutes, &get("file")) {
                Ok(it) => {
                    if args.json() {
                        println!("{}", it.json());
                    } else {
                        println!("{}/{} added", it.increment, it.id);
                    }
                    0
                }
                Err(e) => fail(e),
            }
        }
        "run" => {
            let Some(item) = args.rest.get(3) else {
                eprintln!("usage: {USAGE}");
                return 2;
            };
            let (it, path, body) = match script_of(&dir, item) {
                Ok(t) => t,
                Err(e) => return fail(e),
            };
            print!("{}", show_script(&it, &path, &body));
            if !args.has("confirm") {
                eprintln!("wsp: nothing was run — read the script above, then add --confirm to run it in a new pane");
                return 1;
            }
            let [place] = crate::place::local_backends();
            match run_script(&dir, item, place.as_ref(), &crate::cmd_whoami::person()) {
                Ok(it) => {
                    println!("{}/{} run in a new pane by {} at {}", it.increment, it.id, it.ran_by, it.ran_at);
                    0
                }
                Err(e) => fail(e),
            }
        }
        "seen" => {
            let Some(item) = args.rest.get(3) else {
                eprintln!("usage: {USAGE}");
                return 2;
            };
            match mark(&dir, item, !args.has("clear")) {
                Ok(it) => {
                    if args.json() {
                        println!("{}", it.json());
                    } else {
                        println!("{}/{} {}", it.increment, it.id, if it.seen { "seen" } else { "not seen" });
                    }
                    0
                }
                Err(e) => fail(e),
            }
        }
        _ => {
            let inc = match args.rest.get(2) {
                Some(s) => match norm_inc(s) {
                    Some(n) => Some(n),
                    None => return fail(format!("wsp: `{s}` is not an increment (I<n>)")),
                },
                None => None,
            };
            let v = summary(&dir, &criteria, inc.as_deref());
            if args.json() {
                println!("{v}");
            } else {
                print!("{}", text(&v));
            }
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("wsp-showcase-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn showcase_items_are_added_summed_marked_seen_and_kept_inside_the_folder() {
        let dir = tmp("a");
        let crit: Vec<String> = vec!["C1".into(), "C2".into()];
        std::fs::create_dir_all(dir.join("showcase-I1")).unwrap();
        std::fs::write(dir.join("showcase-I1/a.png"), "x").unwrap();
        std::fs::write(dir.join("showcase-notes.md"), "y").unwrap();
        std::fs::write(dir.join("notes.md"), "y").unwrap();
        let outside = tmp("out");
        std::fs::write(outside.join("evil.txt"), "z").unwrap();

        let a = add(&dir, &crit, "i1", "screenshot", "c1", "wsp-1", 3, "a.png").unwrap();
        assert_eq!((a.id.as_str(), a.criterion.as_str(), a.file.as_str()), ("s1", "C1", "showcase-I1/a.png"));
        add(&dir, &crit, "I1", "summary", "C1", "wsp-2", 4, "showcase-notes.md").unwrap();
        let e = add(&dir, &crit, "I1", "summary", "C1", "wsp-2", 4, "notes.md").unwrap_err();
        assert!(e.contains("showcase-"), "{e}");

        let v = summary(&dir, &crit, Some("I1"));
        assert_eq!(v["count"], 2);
        assert_eq!(v["total_minutes"], 7);
        assert_eq!(v["seen"], "0 of 2 seen");
        assert_eq!(v["by_criterion"]["C1"], 2);
        assert_eq!(v["by_criterion"]["C2"], 0, "a criterion with no item counts 0");
        for k in ["kind", "criterion", "row", "minutes", "seen"] {
            assert!(v["items"][0].get(k).is_some(), "{k}");
        }

        mark(&dir, "s1", true).unwrap();
        assert_eq!(summary(&dir, &crit, Some("I1"))["seen"], "1 of 2 seen");
        mark(&dir, "1", false).unwrap();
        assert_eq!(summary(&dir, &crit, None)["seen"], "0 of 2 seen");
        assert!(mark(&dir, "s9", true).is_err());

        for bad in [
            outside.join("evil.txt").display().to_string(),
            format!("../{}/evil.txt", outside.file_name().unwrap().to_string_lossy()),
            "/etc/hosts".into(),
            "missing.txt".into(),
        ] {
            assert!(add(&dir, &crit, "I1", "script", "C1", "wsp-3", 1, &bad).is_err(), "{bad}");
        }
        assert!(add(&dir, &crit, "I1", "gif", "C1", "wsp-3", 1, "a.png").is_err());
        assert!(add(&dir, &crit, "I1", "script", "C9", "wsp-3", 1, "a.png").is_err());
        assert_eq!(summary(&dir, &crit, Some("I1"))["count"], 2);
        assert_eq!(summary(&dir, &crit, Some("I2"))["count"], 0);
    }

    struct Pane {
        opened: std::cell::RefCell<Vec<String>>,
        told: std::cell::RefCell<Vec<String>>,
    }
    impl crate::place::Place for Pane {
        fn open(&self, o: &crate::place::Order) -> crate::place::Result<crate::place::Seat> {
            self.opened.borrow_mut().push(o.label.clone());
            Ok(crate::place::Seat::new("p1"))
        }
        fn here(&self) -> Option<crate::place::Seat> {
            None
        }
        fn start(&self, _: &crate::place::Seat, _: &crate::place::Agent) -> crate::place::Result<()> {
            unreachable!()
        }
        fn tell(&self, _: &crate::place::Seat, t: &str) -> crate::place::Result<crate::place::Delivery> {
            self.told.borrow_mut().push(t.to_string());
            Ok(crate::place::Delivery::Unconfirmed)
        }
        fn stop(&self, _: &crate::place::Seat) -> crate::place::Result<()> {
            unreachable!()
        }
        fn state(&self, _: &crate::place::Seat) -> crate::place::Result<crate::place::State> {
            unreachable!()
        }
        fn census(&self) -> crate::place::Result<crate::place::Census> {
            unreachable!()
        }
        fn watch(&self, _: &mut dyn FnMut(crate::place::Event) -> bool) -> crate::place::Result<()> {
            unreachable!()
        }
    }

    #[test]
    fn a_script_item_is_shown_in_full_and_runs_in_one_pane_only_once_confirmed() {
        let dir = tmp("run");
        let crit: Vec<String> = vec!["C1".into()];
        std::fs::create_dir_all(dir.join("showcase-I1")).unwrap();
        std::fs::write(dir.join("showcase-I1/go.sh"), "# touches: /tmp/x\necho hi\n").unwrap();
        std::fs::write(dir.join("showcase-I1/a.png"), "x").unwrap();
        add(&dir, &crit, "I1", "script", "C1", "wsp-1", 1, "go.sh").unwrap();
        add(&dir, &crit, "I1", "screenshot", "C1", "wsp-1", 1, "a.png").unwrap();

        let (it, path, body) = script_of(&dir, "s1").unwrap();
        let shown = show_script(&it, &path, &body);
        assert!(shown.contains("echo hi") && shown.contains("touches: /tmp/x"), "{shown}");

        assert!(script_of(&dir, "s2").unwrap_err().contains("not a script"));
        let pane = Pane { opened: Default::default(), told: Default::default() };
        assert!(run_script(&dir, "s2", &pane, "person").is_err());
        assert!(pane.opened.borrow().is_empty(), "a non-script starts nothing");

        let ran = run_script(&dir, "s1", &pane, "person:ed").unwrap();
        assert_eq!(pane.opened.borrow().len(), 1);
        assert_eq!(pane.told.borrow().len(), 1);
        assert_eq!(ran.ran_by, "person:ed");
        assert!(!ran.ran_at.is_empty());
        assert_eq!(read_index(&dir, "I1")[0].ran_by, "person:ed");
        assert!(read_index(&dir, "I1")[1].ran_by.is_empty());
    }
}
