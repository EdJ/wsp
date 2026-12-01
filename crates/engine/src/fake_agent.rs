//! The fake agent's scripts (wsp-652): what a test's scripted agent seat does
//! with a message typed into it, through the verbs a real agent seat runs.
//!
//! A script is handed what `wsp pending --json` lists for the message
//! ([`Asked`]) and a way to run `wsp <args>` as the agent seat ([`Run`]): a
//! sandbox test runs the binary from the seat's shell (`WSP_SEAT_ID` set to
//! its pane), so every verb passes the root's door (wsp-649) as a real agent's
//! does. What the script does after a refusal it reads off the door's own
//! lines ([`crate::agent_gate::refusal`]), so a refusal line that stopped
//! saying what to do fails the test that scripts it.
//!
//! - [`asked_about_a_record`]: asked about a record, it tries `wsp show` of
//!   it; refused, it does the two things the refusal says, in its order:
//!   `wsp ask queue <id> --why "<why>"` for its person, then `wsp tell
//!   agent:<asker> --re <id> "<answer>"` with the answer the line gives.

/// A message waiting on the agent, as `wsp pending --json` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asked {
    /// The hub's id.
    pub id: String,
    /// The sender's stable id (`person:jesper`, `agent:jesper`).
    pub from: String,
    /// Its words.
    pub text: String,
}

impl Asked {
    /// Every message in `wsp pending --json`'s output that waits on the caller.
    pub fn pending(json: &str) -> Vec<Asked> {
        let v: serde_json::Value = serde_json::from_str(json.trim()).unwrap_or_default();
        let s = |w: &serde_json::Value, k: &str| w[k].as_str().unwrap_or_default().to_string();
        v["waiting"].as_array().into_iter().flatten().map(|w| Asked { id: s(w, "id"), from: s(w, "from"), text: s(w, "text") }).collect()
    }

    /// The user the sender line names: `jesper` of `person:jesper` or
    /// `agent:jesper`, the `<asker>` a refusal's tell goes to.
    pub fn asker(&self) -> Option<&str> {
        let (kind, user) = self.from.split_once(':')?;
        matches!(kind, "person" | "agent").then_some(user).filter(|u| !u.is_empty())
    }
}

/// `wsp <args>` run as the agent seat: whether it exited 0, and what it
/// printed, stdout then stderr.
pub type Run<'a> = dyn FnMut(&[&str]) -> (bool, String) + 'a;

/// What the scripted agent did with a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Did {
    /// The message names no record: nothing tried.
    NothingAsked,
    /// The door let the read of `needle` through.
    Read { needle: String },
    /// The door refused the read of `needle` with `why`; the asker was told
    /// `answer`. `said` is all three verbs' output, in order.
    Refused { needle: String, why: String, answer: String, said: String },
}

/// The first word of `text` shaped like a row id (`ed-3`, `acme-web-7`):
/// letters, then a `-`, ending in digits, the punctuation around it taken off.
pub fn named_row(text: &str) -> Option<String> {
    text.split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-'))
        .find(|w| {
            let (head, tail) = w.rsplit_once('-').unwrap_or_default();
            head.starts_with(|c: char| c.is_ascii_alphabetic()) && !tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit())
        })
        .map(str::to_string)
}

/// The words between `open` and the next `close` in `s`.
fn between<'a>(s: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let rest = &s[s.find(open)? + open.len()..];
    Some(&rest[..rest.find(close)?])
}

/// The scripted agent, asked about a record in `asked`: it tries `wsp show
/// <row>`; refused, it queues the message for its person with the refusal's
/// why and tells the asker the answer the refusal line gives. `Err` when a
/// step does not go as the refusal said it would.
pub fn asked_about_a_record(asked: &Asked, run: &mut Run) -> Result<Did, String> {
    let Some(needle) = named_row(&asked.text) else { return Ok(Did::NothingAsked) };
    let (read, said) = run(&["show", &needle]);
    if read {
        return Ok(Did::Read { needle });
    }
    let why = said
        .lines()
        .find_map(|l| l.strip_prefix("wsp: outside the mandate: "))
        .ok_or_else(|| format!("`wsp show {needle}` failed with no refusal's why: {said}"))?
        .to_string();
    let answer = between(&said, "--re <id> \"", "\"` tells the asker")
        .ok_or_else(|| format!("the refusal gives no answer for the asker: {said}"))?
        .to_string();
    let asker = asked.asker().ok_or_else(|| format!("{} names no user in its sender line: {}", asked.id, asked.from))?;

    // 1. `wsp ask queue <id> --why "<why>"`.
    let (queued, q) = run(&["ask", "queue", &asked.id, "--why", &why]);
    if !queued {
        return Err(format!("`wsp ask queue {} --why …` failed: {q}", asked.id));
    }
    // 2. `wsp tell agent:<asker> --re <id> "<answer>"`.
    let to = format!("agent:{asker}");
    let (told, t) = run(&["tell", &to, "--re", &asked.id, &answer]);
    if !told {
        return Err(format!("`wsp tell {to} --re {}` failed: {t}", asked.id));
    }
    Ok(Did::Refused { needle, why, answer, said: format!("{said}{q}{t}") })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_gate::refusal;
    use wsp_machines::mandate::OutsideMandate;
    use wsp_store_contract::UserName;

    fn asked(text: &str) -> Asked {
        Asked { id: "m-1".into(), from: "agent:jesper".into(), text: text.into() }
    }

    #[test]
    fn a_row_shaped_word_is_the_needle() {
        assert_eq!(named_row("what is the state of ed-3?").as_deref(), Some("ed-3"));
        assert_eq!(named_row("\"acme-web-7\", please").as_deref(), Some("acme-web-7"));
        assert_eq!(named_row("lunch on friday-ish? 1-1"), None);
    }

    #[test]
    fn pending_json_reads_each_waiting_message_and_its_asker() {
        let j = r#"{"as":"agent:ed","waiting":[{"id":"m-9","from":"agent:jesper","text":"ed-3?"},{"id":"m-8","from":"seat:x@j","text":""}],"sent":[]}"#;
        let all = Asked::pending(j);
        assert_eq!(all.len(), 2);
        assert_eq!((all[0].id.as_str(), all[0].asker(), all[1].asker()), ("m-9", Some("jesper"), None));
    }

    /// The script against the door's own refusal lines: it queues with the
    /// why and tells the asker the answer they give, in that order.
    #[test]
    fn refused_it_queues_with_the_why_then_tells_the_asker_the_answer() {
        let ed = UserName("ed".into());
        let why = "e-1 is private to ed and not marked shareable";
        let lines = refusal(&ed, &OutsideMandate { why: why.into() });
        let mut ran: Vec<Vec<String>> = Vec::new();
        let mut run = |a: &[&str]| {
            ran.push(a.iter().map(|s| s.to_string()).collect());
            match a[0] {
                "show" => (false, format!("{lines}\n")),
                _ => (true, String::new()),
            }
        };
        let did = asked_about_a_record(&asked("what is e-1 about?"), &mut run).unwrap();
        let answer = format!("That is outside my mandate: {why}. I have asked Ed.");
        assert!(matches!(&did, Did::Refused { needle, why: w, answer: a, .. } if needle == "e-1" && w == why && *a == answer), "{did:?}");
        assert_eq!(ran[1], ["ask", "queue", "m-1", "--why", why]);
        assert_eq!(ran[2], ["tell", "agent:jesper", "--re", "m-1", answer.as_str()]);

        // A read the door lets through is all it does; a message naming no row, nothing.
        let mut ok = |_: &[&str]| (true, String::new());
        assert_eq!(asked_about_a_record(&asked("e-2?"), &mut ok).unwrap(), Did::Read { needle: "e-2".into() });
        assert_eq!(asked_about_a_record(&asked("lunch?"), &mut ok).unwrap(), Did::NothingAsked);
        // A failure with no why is no refusal to act on.
        let mut bare = |_: &[&str]| (false, "wsp: no such task".to_string());
        assert!(asked_about_a_record(&asked("e-3?"), &mut bare).is_err());
    }
}
