//! A measure that is collecting holds its reader row (`wsp-778`).
//!
//! `wsp measure add … --reads <row>` names the row that reads the result. While
//! the measure's ledger covers less than its span the row is **held as an
//! `after:` edge holds it**, with no edge written: [`crate::after::open_on`]
//! and [`crate::after::waiting`] name the measure beside what the row rests on,
//! so the run starts no leg, piece or member of it and says why. When coverage
//! reaches the span the hold is gone on the next read and the row is seated as
//! any row is. Nothing here is a clock: the ledger is read, so a gap that
//! counts nothing leaves the row held.
//!
//! A list whose every unfinished member is held this way is **standing on a
//! measure**: it holds no `alone` against another list ([`crate::waits`]) and
//! no governor seat ([`crate::stand_down`], [`crate::repair`]).

use wsp_store::measure as m;

use crate::model::{Status, Worklist};
use crate::store::Store;

/// The measures reading `row` whose ledgers have not yet covered their span.
pub fn collecting_for(store: &Store, row: &str) -> Vec<String> {
    let dir = m::dir_of(&store.root);
    m::names(&dir)
        .into_iter()
        .filter_map(|n| m::load(&dir, &n).ok())
        .filter(|x| x.reader == row)
        .filter(|x| !m::is_met(x, &m::read_ledger(&dir, &x.name)))
        .map(|x| x.name)
        .collect()
}

/// What moves when a hold may have: each declaration and ledger, by name, size
/// and mtime. No record is written when a ledger covers its span, so a surface
/// that re-reads on [`Store::fingerprint`] reads this beside it (`wsp-1206`).
/// `0` where there is no measure.
pub fn stamp(store: &Store) -> u64 {
    use std::hash::{Hash, Hasher};
    let Ok(entries) = std::fs::read_dir(m::dir_of(&store.root)) else { return 0 };
    entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            // The cursors move with the ledger and hold nothing a hold reads.
            if name.ends_with(".cursors.json") || !(name.ends_with(".json") || name.ends_with(".jsonl")) {
                return None;
            }
            let meta = e.metadata().ok()?;
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (name, meta.len(), meta.modified().ok()).hash(&mut h);
            Some(h.finish())
        })
        .fold(0, u64::wrapping_add)
}

/// Every collecting measure with the row that reads it: (name, row).
pub fn collecting(store: &Store) -> Vec<(String, String)> {
    let dir = m::dir_of(&store.root);
    m::names(&dir)
        .into_iter()
        .filter_map(|n| m::load(&dir, &n).ok())
        .filter(|x| !m::is_met(x, &m::read_ledger(&dir, &x.name)))
        .map(|x| (x.name, x.reader))
        .collect()
}

/// One line per collecting measure: `name collecting 6.2d of 14d · reads wsp-611`.
pub fn census(store: &Store) -> Vec<String> {
    let dir = m::dir_of(&store.root);
    m::names(&dir)
        .into_iter()
        .filter_map(|n| m::load(&dir, &n).ok())
        .filter_map(|x| {
            let s = m::summarize(&x, &m::read_ledger(&dir, &x.name));
            let reads = if x.reader.is_empty() { String::new() } else { format!(" · reads {}", x.reader) };
            (!s.met).then(|| format!("{} collecting {} of {}{reads}", x.name, short(s.covered), short(x.total_secs())))
        })
        .collect()
}

fn short(secs: i64) -> String {
    match secs {
        s if s >= 86_400 => format!("{:.1}d", s as f64 / 86_400.0),
        s if s >= 3_600 => format!("{:.1}h", s as f64 / 3_600.0),
        s => format!("{}m", s / 60),
    }
}

/// Whether the list is standing on measures: it has an unfinished member, and
/// every one is an unstarted row held by a collecting measure.
pub fn standing_on(store: &Store, w: &Worklist) -> bool {
    let held = collecting(store);
    if held.is_empty() {
        return false;
    }
    let claims = store.claims();
    let mut repos = None;
    let mut any = false;
    for id in w.groups().iter().flat_map(|g| g.members.iter()) {
        if crate::after::landed(store, &mut repos, id) {
            continue;
        }
        let Some(t) = store.find_task(id) else { continue };
        let resting = held.iter().any(|(_, r)| r == id);
        if !resting || t.status() != Status::Todo || claims.contains_key(id) {
            return false;
        }
        any = true;
    }
    any
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn decl(store: &Store, name: &str, reader: &str, span: &str) {
        let v = json!({"name": name, "for": span, "reader": reader, "from": reader, "metrics": [{"name": "c", "source": "cycle", "contains": "x"}]});
        let x = m::Measure::from_json(&v, 0).expect("declares");
        m::save(&m::dir_of(&store.root), &x, &v["metrics"]).unwrap();
    }

    fn sample(store: &Store, name: &str, secs: i64) {
        let line = json!({"k": "sample", "from": 0, "to": secs, "secs": secs});
        let path = m::ledger_path(&m::dir_of(&store.root), name);
        let mut text = std::fs::read_to_string(&path).unwrap_or_default();
        text.push_str(&format!("{line}\n"));
        std::fs::write(path, text).unwrap();
    }

    fn store(tag: &str) -> Store {
        let root = std::env::temp_dir().join(format!("wsp-measuring-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = Store::at(root.clone(), root.join("state"));
        store.ensure_dirs().unwrap();
        store
    }

    #[test]
    fn a_measure_holds_its_reader_until_the_ledger_covers_the_span() {
        let s = store("hold");
        decl(&s, "m1", "r-1", "1h");
        assert_eq!(collecting_for(&s, "r-1"), vec!["m1".to_string()]);
        assert!(collecting_for(&s, "r-2").is_empty());
        sample(&s, "m1", 1800);
        assert_eq!(collecting_for(&s, "r-1").len(), 1, "half the span: held");
        sample(&s, "m1", 1800);
        assert!(collecting_for(&s, "r-1").is_empty(), "covered: released");
    }
}
