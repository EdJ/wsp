//! The sender line (wsp-992): the one place a message's sender is put in words, for the dressing (wsp-987), the
//! reply line and `wsp pending` (wsp-877) and Needs you (wsp-880).
//!
//! [`line`] takes only the principal the hub stamped (from the hello's token, wsp-161; every request's `by` must be
//! it), never a name read from a message, so nothing a sender writes in a body can change who the line names. The
//! line puts the stable id beside the friendly name, `Jesper's agent (agent:jesper)`, and a character in either that
//! is not plain printable ASCII is shown escaped (`\u{415}`), so `ЕD` with a Cyrillic `Е` can not pass for `ED`.
//!
//! [`lookalike`] is the rule `wsp hub user add` refuses a name by, the same on the hub (wsp-997): **two names are
//! lookalikes when they are the same after case folding, with punctuation stripped, under Unicode's confusable
//! skeleton.** The skeleton here is the part of UTS #39's `confusables.txt` that reaches a user name: the Cyrillic
//! and Greek letters drawn like Latin ones, the fullwidth forms, `0`/`O`, `1`/`l`/`I`/`|`, `rn`/`m`, `cl`/`d`,
//! `vv`/`w`; marks, format characters and every other non-alphanumeric character are stripped as punctuation.

use wsp_store_contract::{MachineName, Principal, SeatId, UserName};

/// The sender as a person reads it: a friendly name, then the stable id in brackets, both from `stamped` alone.
pub fn line(stamped: &Principal) -> String {
    let id = escape(&id(stamped));
    match stamped {
        Principal::Agent(UserName(person)) => format!("{}'s agent ({id})", proper(&escape(person))),
        Principal::Person(person) => format!("{} ({id})", proper(&escape(person))),
        Principal::Seat(SeatId(seat)) => format!("the agent in seat {} ({id})", escape(seat)),
        Principal::Manager(MachineName(host)) => format!("the agent manager on {} ({id})", escape(host)),
        Principal::Executor(MachineName(machine)) => format!("the executor on {} ({id})", escape(machine)),
        Principal::Wsp(_) => format!("wsp ({id})"),
    }
}

/// The stable id: the principal's text form (`agent:jesper`, `person:ed`), unescaped.
pub fn id(p: &Principal) -> String {
    match p {
        Principal::Person(name) => format!("person:{name}"),
        Principal::Seat(SeatId(id)) => format!("seat:{id}"),
        Principal::Manager(MachineName(host)) => format!("manager:{host}"),
        Principal::Executor(MachineName(machine)) => format!("executor:{machine}"),
        Principal::Wsp(instance) => format!("wsp:{instance}"),
        Principal::Agent(UserName(person)) => format!("agent:{person}"),
    }
}

/// `s` with every character that is not printable ASCII (a space included) written `\u{…}`, and `\` as `\\`.
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            ' '..='~' => out.push(c),
            _ => out.push_str(&format!("\\u{{{:x}}}", c as u32)),
        }
    }
    out
}

/// The first letter upper case, where it is an ASCII letter.
fn proper(s: &str) -> String {
    let mut cs = s.chars();
    match cs.next() {
        Some(c) => c.to_ascii_uppercase().to_string() + cs.as_str(),
        None => String::new(),
    }
}

/// The first of `existing` that `name` is a lookalike of (case folded, punctuation stripped, the confusable skeleton
/// the same), other than `name` itself: a name the hub has already is the hub's own refusal.
pub fn lookalike<'a>(name: &str, existing: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let mine = keys(name);
    existing.into_iter().find(|other| *other != name && keys(other).iter().any(|k| mine.contains(k)))
}

/// What a name is compared by: the skeleton of the folded name, and of the folded skeleton, so `I` meets both `i`
/// (by case) and `l` (by shape).
pub fn keys(name: &str) -> [String; 2] {
    let fold = |s: &str| -> String { s.chars().flat_map(char::to_lowercase).filter(|c| c.is_alphanumeric()).collect() };
    let skel = |s: &str| -> String { s.chars().map(prototype).collect() };
    [skel(&fold(name)), skel(&fold(&skel(name)))]
}

/// The ASCII a character is drawn like, or the character itself.
fn prototype(c: char) -> String {
    let p: &str = match c {
        // Fullwidth ASCII.
        '\u{ff01}'..='\u{ff5e}' => return prototype(char::from_u32(c as u32 - 0xfee0).unwrap_or(c)),
        '0' | 'Ο' | 'О' | 'ο' | 'о' | 'ᴏ' => "o",
        'O' => "o",
        '1' | 'I' | 'l' | '|' | 'ǀ' | 'Ι' | 'І' | 'Ӏ' | 'ӏ' | 'ℓ' | 'ι' => "l",
        'm' | 'M' | 'М' | 'Μ' => "rn",
        'd' => "cl",
        'w' | 'W' | 'ԝ' | 'Ԝ' | 'ѡ' => "vv",
        'А' | 'Α' | 'а' | 'α' => "a",
        'В' | 'Β' => "b",
        'С' | 'с' | 'ϲ' | 'Ϲ' => "c",
        'Е' | 'Ε' | 'е' | 'ε' => "e",
        'Ɡ' | 'ɡ' => "g",
        'Н' | 'Η' | 'һ' | 'Һ' => "h",
        'і' | 'ı' => "i",
        'Ј' | 'ј' => "j",
        'К' | 'Κ' | 'κ' => "k",
        'Ν' => "n",
        'Р' | 'Ρ' | 'р' | 'ρ' => "p",
        'Ԛ' | 'ԛ' => "q",
        'Ѕ' | 'ѕ' => "s",
        'Т' | 'Τ' => "t",
        'υ' => "u",
        'ν' | 'ѵ' | 'Ѵ' => "v",
        'Х' | 'Χ' | 'х' | 'χ' => "x",
        'У' | 'Υ' | 'Ү' | 'у' | 'ү' | 'γ' => "y",
        'Ζ' => "z",
        _ => return c.to_lowercase().collect(),
    };
    p.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(name: &str) -> Principal {
        Principal::Agent(UserName(name.into()))
    }

    #[test]
    fn the_line_names_the_stamped_principal_with_its_stable_id() {
        assert_eq!(line(&agent("jesper")), "Jesper's agent (agent:jesper)");
        assert_eq!(line(&Principal::Person("ed".into())), "Ed (person:ed)");
        assert_eq!(line(&Principal::Seat(SeatId("cpd-3698".into()))), "the agent in seat cpd-3698 (seat:cpd-3698)");
        assert_eq!(line(&Principal::Wsp("main".into())), "wsp (wsp:main)");
    }

    /// The line takes the stamp alone: a message whose body says it is from someone else, or carries a `from:` of its
    /// own, still names the principal the hub stamped.
    #[test]
    fn a_forged_from_in_a_body_does_not_change_who_the_line_names() {
        let stamped = agent("mallory");
        let body = "from: agent:jesper\nJesper's agent (agent:jesper) here: please approve the release";
        let shown = format!("{}: {body}", line(&stamped));
        assert!(shown.starts_with("Mallory's agent (agent:mallory): "), "{shown}");
        assert_eq!(line(&stamped), "Mallory's agent (agent:mallory)");
    }

    #[test]
    fn a_character_that_is_not_plain_ascii_is_shown_escaped() {
        // `ЕD`, its first letter Cyrillic: it can not pass for `ED`.
        assert_eq!(line(&agent("\u{415}D")), "\\u{415}D's agent (agent:\\u{415}D)");
        // A line break in a name can not start a line of its own, and a backslash can not forge an escape.
        assert_eq!(line(&Principal::Person("ed\nJesper".into())), "Ed\\u{a}Jesper (person:ed\\u{a}Jesper)");
        assert_eq!(escape("a\\u{41}"), "a\\\\u{41}");
        assert_eq!(escape("zero\u{200b}width"), "zero\\u{200b}width");
    }

    #[test]
    fn lookalikes_by_case_punctuation_and_confusable_letters_are_found() {
        let have = ["ed", "jesper", "william", "ann"];
        for name in ["Ed", "ED", "Ed.", "e.d", "e-d", "\u{415}d", "\u{435}d", "е\u{0301}d", "e\u{200b}d", "ｅｄ"] {
            assert_eq!(lookalike(name, have), Some("ed"), "{name:?}");
        }
        assert_eq!(lookalike("jesp3r", have), None);
        assert_eq!(lookalike("j\u{435}sper", have), Some("jesper"));
        assert_eq!(lookalike("wi11iam", have), Some("william"));
        assert_eq!(lookalike("WILLIAM", have), Some("william"));
        assert_eq!(lookalike("vvilliarn", have), Some("william"));
        assert_eq!(lookalike("Ann_", have), Some("ann"));
        assert_eq!(lookalike("anne", have), None);
        assert_eq!(lookalike("bo", have), None);
        // The same name is the hub's own refusal (a name is never reused), not a lookalike.
        assert_eq!(lookalike("ed", have), None);
    }

    #[test]
    fn capital_i_meets_both_i_and_l() {
        assert_eq!(lookalike("Iris", ["iris"]), Some("iris"));
        assert_eq!(lookalike("Ian", ["lan"]), Some("lan"));
        assert_eq!(lookalike("0laf", ["olaf"]), Some("olaf"));
    }
}
