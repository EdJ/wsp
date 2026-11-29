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
//! skeleton.** The skeleton is UTS #39's, from the `unicode-security` crate at exactly **0.1.3** (Unicode 18.0.0
//! data; its NFD from `unicode-normalization` at exactly **0.1.26**), pinned with `=` so that both sides run the same
//! table (wsp-1016). A name's key ([`key`]) is, in order:
//!
//! 1. case fold (every character lower cased, `char::to_lowercase`);
//! 2. NFD (canonical decomposition), so `é` is `e` and a mark;
//! 3. strip every character that is not alphanumeric (`char::is_alphanumeric`): marks, format characters such as a
//!    zero-width space, and punctuation;
//! 4. `unicode_security::skeleton`;
//! 5. case fold again (the skeleton draws some letters as capitals: `0` is `O`).
//!
//! Two names are lookalikes when their keys are equal. Where UTS #39's skeleton gives a different answer from the hand
//! table it replaced (wsp-992), `tests::SHARED` carries the skeleton's answer:
//!
//! - `εd` (Greek `ε`) is no longer `ed`: UTS #39 draws `ε` as `ꞓ` (U+A793), not `e`.
//! - `vvilliarn` is no longer `william`, and `clan` no longer `dan`: the skeleton maps one character to its prototype,
//!   never a sequence of two, so `vv` is not `w` and `cl` is not `d`. `rn` and `m` still meet (`wi11iarn` is
//!   `william`), as `m`'s prototype is `rn`.
//! - `wi|liam` is no longer `william`: `|` is stripped as punctuation in step 3, before the skeleton could draw it as
//!   `l`, so the name is `wiliam`.
//! - `Ian` is no longer `lan`: the fold comes first, so `I` is `i` before the skeleton could draw it as `l`.
//!
//! Greek `Ι`/`ι`, Cyrillic `Е`/`е`/`Ё`/`ԁ`/`І`, the fullwidth forms, `1`/`l` and `0`/`o` give the hand table's answer.
//!
//! The hub's check (wsp-997) carries the same rule, the same pinned versions, and the test list `tests::SHARED` word
//! for word, so that the barrier can check both sides give the same answer for each name.

use unicode_normalization::UnicodeNormalization;
use unicode_security::skeleton;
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

/// The first of `existing` that `name` is a lookalike of (the same [`key`]), other than `name` itself: a name the
/// hub has already is the hub's own refusal.
pub fn lookalike<'a>(name: &str, existing: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let mine = key(name);
    existing.into_iter().find(|other| *other != name && key(other) == mine)
}

/// What a name is compared by: case folded, NFD, every non-alphanumeric character (marks included) stripped, then
/// `unicode_security::skeleton`, then case folded again.
pub fn key(name: &str) -> String {
    let folded: String = name.chars().flat_map(char::to_lowercase).collect();
    let stripped: String = folded.nfd().filter(|c| c.is_alphanumeric()).collect();
    skeleton(&stripped).flat_map(char::to_lowercase).collect()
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

    /// The names both sides are tested on (wsp-992 here, wsp-997 on the hub, word for word): each name, the user
    /// it is refused beside among [`SHARED_HAVE`], or `None` where it is added.
    pub(super) const SHARED_HAVE: [&str; 6] = ["ed", "jesper", "william", "ann", "iris", "dan"];
    pub(super) const SHARED: &[(&str, Option<&str>)] = &[
        ("Ed", Some("ed")),
        ("ED", Some("ed")),
        ("Ed.", Some("ed")),
        ("e-d", Some("ed")),
        ("\u{415}d", Some("ed")),         // Cyrillic Е
        ("\u{435}d", Some("ed")),         // Cyrillic е
        ("\u{401}d", Some("ed")),         // Cyrillic Ё
        ("e\u{501}", Some("ed")),         // Cyrillic ԁ
        ("\u{3b5}d", None),               // Greek ε: UTS #39 draws it ꞓ
        ("e\u{301}d", Some("ed")),        // a combining mark
        ("\u{e9}d", Some("ed")),          // precomposed é, by NFD
        ("e\u{200b}d", Some("ed")),       // a zero-width space
        ("\u{ff45}\u{ff44}", Some("ed")), // fullwidth
        ("j\u{435}sper", Some("jesper")),
        ("wi11iam", Some("william")),
        ("wIlliam", Some("william")),
        ("w\u{399}lliam", Some("william")), // Greek capital Ι
        ("w\u{3b9}lliam", Some("william")), // Greek small ι
        ("w\u{406}lliam", Some("william")), // Cyrillic І
        ("vvilliarn", None), // `vv` is two characters, not `w`
        ("wi11iarn", Some("william")), // `m` is `rn`
        ("wi|liam", None), // `|` is stripped before the skeleton
        ("Ann_", Some("ann")),
        ("\u{3b9}ris", Some("iris")), // Greek small ι
        ("\u{399}ris", Some("iris")), // Greek capital Ι
        ("clan", None), // `cl` is two characters, not `d`
        ("\u{501}an", Some("dan")), // Cyrillic ԁ
        ("jesp3r", None),
        ("anne", None),
        ("bo", None),
        ("ed", None), // the same name is the hub's own refusal, not a lookalike
    ];

    #[test]
    fn the_shared_list_gets_the_same_answer_here() {
        for (name, refused) in SHARED {
            assert_eq!(lookalike(name, SHARED_HAVE), *refused, "{name:?} ({}, key {})", escape(name), escape(&key(name)));
        }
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
        assert_eq!(lookalike("wi11iarn", have), Some("william"));
        assert_eq!(lookalike("vvilliarn", have), None);
        assert_eq!(lookalike("Ann_", have), Some("ann"));
        assert_eq!(lookalike("anne", have), None);
        assert_eq!(lookalike("bo", have), None);
        // The same name is the hub's own refusal (a name is never reused), not a lookalike.
        assert_eq!(lookalike("ed", have), None);
    }

    #[test]
    fn capital_i_meets_i_and_zero_meets_o() {
        assert_eq!(lookalike("Iris", ["iris"]), Some("iris"));
        // The fold comes before the skeleton, so `I` is `i`, not `l`.
        assert_eq!(lookalike("Ian", ["lan"]), None);
        assert_eq!(lookalike("0laf", ["olaf"]), Some("olaf"));
    }
}
