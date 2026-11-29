//! The knowledge formats (wsp-660): a document and a routing card round-trip,
//! an unknown key is kept, and each of the lint's six findings shows by name on
//! a fixture that breaks that one rule.

use wsp_knowledge::{lint, words, Authority, Card, Doc, File, Finding, Layer, Route, Rule, Scope, Source, Status};

const DOC: &str = "\
---
id: branch-naming
title: Branch naming
scope: shared:platform
layer: 2
date: 2026-11-19
version: 3
summary: Branches are named for their row. A branch with no row is deleted.
status: accepted
supersedes: branches
# kl5's provenance, which this crate does not read
origin: seat cpd-40

approved_by: \"Jesper: 2026-11-19\"
---

# Branch naming

A branch is `wsp-<n>`.
";

/// A file that breaks no rule, with `head` lines over the usual ones.
fn file(id: &str, layer: u8, body: &str) -> String {
    format!(
        "---\nid: {id}\ntitle: T\nscope: shared:platform\nlayer: {layer}\ndate: 2026-11-19\nversion: 1\n\
         summary: One sentence. And a second.\nstatus: accepted\n---\n\n{body}"
    )
}

fn premises(n: usize) -> String {
    file("premises", 1, &format!("# What we own\n\n- {}\n", vec!["word"; n - 3].join(" ")))
}

fn card(n: usize) -> Card {
    let row = |i: usize| Route {
        kind: format!("Question {i}"),
        source: format!("doc-{i}"),
        authority: "group".into(),
        trust: "1.0".into(),
    };
    Card { rows: (0..n).map(row).collect() }
}

fn routing(card: &Card) -> String {
    file("routing", 1, &card.render())
}

fn names(found: &[Finding]) -> Vec<&'static str> {
    found.iter().map(Finding::name).collect()
}

fn lint_one(path: &str, text: &str) -> Vec<Finding> {
    lint(&[File { path, text }])
}

#[test]
fn a_document_round_trips_and_reads_its_front_matter() {
    let doc = Doc::parse(DOC);
    assert_eq!(doc.render(), DOC, "the text comes back byte for byte");
    assert_eq!(Doc::parse(&doc.render()), doc);

    assert_eq!(doc.id().as_deref(), Some("branch-naming"));
    assert_eq!(doc.title().as_deref(), Some("Branch naming"));
    assert_eq!(doc.scope(), Some(Scope::Group("platform".into())));
    assert_eq!(doc.layer(), Some(Layer::Two));
    assert_eq!(doc.date().as_deref(), Some("2026-11-19"));
    assert_eq!(doc.version(), Some(3));
    assert_eq!(doc.summary().as_deref(), Some("Branches are named for their row. A branch with no row is deleted."));
    assert_eq!(doc.status(), Some(Status::Accepted));
    assert_eq!(doc.supersedes().as_deref(), Some("branches"));
    assert_eq!(doc.superseded_by(), None);
    assert_eq!(doc.body(), "\n# Branch naming\n\nA branch is `wsp-<n>`.\n");
    assert!(lint_one("branch-naming.md", DOC).is_empty(), "the fixture breaks no rule");
}

#[test]
fn an_unknown_key_is_kept_through_a_change_to_another() {
    let mut doc = Doc::parse(DOC);
    assert_eq!(doc.get("origin").as_deref(), Some("seat cpd-40"));
    assert_eq!(doc.get("approved_by").as_deref(), Some("Jesper: 2026-11-19"), "a quoted value reads unquoted");
    assert!(doc.keys().contains(&"origin".to_string()));

    assert_eq!(doc.bump(), 4, "a version only rises");
    assert!(doc.set("status", "superseded"));
    assert!(doc.set("superseded_by", "shared:platform/branches-2"));
    let text = doc.render();
    let expect = DOC
        .replace("version: 3", "version: 4")
        .replace("status: accepted", "status: superseded")
        .replace("approved_by: \"Jesper: 2026-11-19\"\n", "approved_by: \"Jesper: 2026-11-19\"\nsuperseded_by: shared:platform/branches-2\n");
    assert_eq!(text, expect, "only the lines set change: the unknown key, the comment and the blank line stay");

    let again = Doc::parse(&text);
    assert_eq!(again, doc);
    assert_eq!(again.get("origin").as_deref(), Some("seat cpd-40"));
    assert_eq!(again.status(), Some(Status::Superseded));
}

#[test]
fn parse_and_render_are_total_and_round_trip_over_any_text() {
    let texts = [
        "",
        "\n",
        "---",
        "---\n",
        "---\n---",
        "---\n---\n",
        "---\nid: x\n",
        "---\nid: x\n---",
        "---\nid: x\n---\nbody with no blank line",
        "---\r\nid: x\r\n---\r\n",
        "---\n---\n---\n---\n",
        "no front matter\n---\nid: x\n---\n",
        "---\n: no key\n  indented: line\n- item\nhttp://not.a/field\nkey:value\n---\n\u{feff}é\n",
        DOC,
    ];
    for t in texts {
        let doc = Doc::parse(t);
        assert_eq!(doc.render(), t, "{t:?}");
        assert_eq!(Doc::parse(&doc.render()), doc, "{t:?}");
        // Reading a text that is not a document gives nothing and breaks nothing.
        let _ = (doc.id(), doc.scope(), doc.layer(), doc.date(), doc.version(), doc.summary(), doc.status(), doc.body());
        let _ = (Card::parse(t).render(), lint_one("x.md", t));
    }
    let odd = Doc::parse(texts[12]);
    assert_eq!(odd.keys(), Vec::<String>::new(), "none of those lines is a field");

    // Every value set reads back as it was, and the document still round-trips.
    let values = ["", " padded ", "\"quoted\"", "'single'", "a: b", "two\nlines\r\n", "back\\slash\\", "\\n", "---", "#x", "é|"];
    for start in ["", "plain body\n", "---\nid: x\n---\nbody\n", "---\nunterminated: yes\n"] {
        let mut doc = Doc::parse(start);
        for (i, v) in values.iter().enumerate() {
            assert!(doc.set(&format!("k{i}"), v));
        }
        for (i, v) in values.iter().enumerate() {
            assert_eq!(doc.get(&format!("k{i}")).as_deref(), Some(*v), "{start:?} {v:?}");
        }
        assert_eq!(Doc::parse(&doc.render()), doc, "{start:?}");
        assert!(doc.render().ends_with(Doc::parse(start).body()), "the body is as it was: {start:?}");
        assert_eq!(doc.get("id"), Doc::parse(start).get("id"), "and so is a key it held: {start:?}");
    }

    let mut doc = Doc::parse("body\n");
    for bad in ["", "-x", "a b", "a:b", "a\nb", "é"] {
        assert!(!doc.set(bad, "v"), "{bad:?} is no key");
    }
    assert_eq!(doc.render(), "body\n", "a refused key writes nothing");
    assert!(doc.set("id", "x") && doc.set("id", "y") && doc.set("date", "2026-11-19"));
    assert_eq!(doc.render(), "---\nid: y\ndate: 2026-11-19\n---\nbody\n");
    assert!(doc.remove("id") && !doc.remove("id"));
    doc.set_body("new\n");
    assert_eq!(doc.render(), "---\ndate: 2026-11-19\n---\nnew\n");
    assert_eq!(doc.body(), "new\n");
    assert_eq!(Doc::parse(&doc.render()), doc);
}

#[test]
fn a_document_reads_only_what_is_a_date_a_version_a_layer_a_status_and_a_scope() {
    let with = |line: &str| Doc::parse(&format!("---\n{line}\n---\n"));
    for ok in ["2026-11-19", "2024-02-29", "2026-11-19T08:30:00Z", "\"2026-11-19\""] {
        assert!(with(&format!("date: {ok}")).date().is_some(), "{ok}");
    }
    for bad in ["", "Nov 19, 2026", "2026-13-01", "2026-02-29", "2026-11-00", "2026-1-9", "----------", "2026-11-19T25:00:00Z", "2026-11-19 08:30"] {
        assert!(with(&format!("date: {bad}")).date().is_none(), "{bad}");
    }
    assert_eq!(with("version: 12").version(), Some(12));
    for bad in ["0", "-1", "1.5", "v2", ""] {
        assert_eq!(with(&format!("version: {bad}")).version(), None, "{bad}");
    }
    assert_eq!(with("layer: 1").layer(), Some(Layer::One));
    assert_eq!(with("layer: 3").layer(), None, "Layer 3 is live: fetched, never stored");
    assert_eq!(with("status: draft").status(), Some(Status::Draft));
    assert_eq!(with("status: done").status(), None);
    for s in [Status::Draft, Status::Accepted, Status::Superseded] {
        assert_eq!(Status::parse(s.as_str()), Some(s));
    }
}

#[test]
fn a_scope_is_a_workspace_as_the_contract_writes_it_or_the_org() {
    for (text, scope) in [
        ("private", Scope::Private),
        ("shared:platform", Scope::Group("platform".into())),
        ("shared:", Scope::Group(String::new())),
        ("org", Scope::Org),
    ] {
        assert_eq!(text.parse::<Scope>().as_ref(), Ok(&scope));
        assert_eq!(scope.to_string(), text);
    }
    for bad in ["", "Private", "group:platform", "private:ed", "org:acme", "shared"] {
        let err = bad.parse::<Scope>().unwrap_err();
        assert!(err.contains("`private`, `shared:<name>` or `org`"), "{err}");
    }
    assert_eq!(Scope::Private.authority(), Authority::Personal);
    assert_eq!(Scope::Group("platform".into()).authority(), Authority::Group);
    assert_eq!(Scope::Org.authority(), Authority::Org);
}

#[test]
fn a_routing_card_round_trips() {
    const CARD: &str = "\
| Kind of question | Source | Authority | Trust |
| --- | --- | --- | --- |
| Policy, security, spend | policy | org | 1.0 |
| How this group works | conventions | group | 0.9 |
| How I like to work | premises | personal | 0.8 |
| Is a row done | `wsp show <row> --json` | live | 1.0 |
| A \\| in a cell |  | nobody | high |
";
    let card = Card::parse(CARD);
    assert_eq!(card.render(), CARD);
    assert_eq!(Card::parse(&card.render()), card);
    assert_eq!(card.rows.len(), 5);

    let row = &card.rows[0];
    assert_eq!((row.kind.as_str(), row.source.as_str()), ("Policy, security, spend", "policy"));
    assert_eq!(row.source(), Source::Doc("policy".into()));
    assert_eq!(row.authority(), Some(Authority::Org));
    assert_eq!(row.trust(), Some(1.0));
    assert!(!row.is_live());
    assert_eq!(card.rows[1].trust(), Some(0.9));
    assert_eq!(card.rows[2].authority(), Some(Authority::Personal));

    let live = &card.rows[3];
    assert_eq!(live.source(), Source::Live("wsp show <row> --json".into()));
    assert_eq!(live.authority(), Some(Authority::Live));
    assert!(live.is_live());

    let odd = &card.rows[4];
    assert_eq!(odd.kind, "A | in a cell");
    assert_eq!((odd.source(), odd.authority(), odd.trust()), (Source::Doc(String::new()), None, None));
    for a in [Authority::Org, Authority::Group, Authority::Personal, Authority::Live] {
        assert_eq!(Authority::parse(a.as_str()), Some(a));
    }

    // The card is the table in a routing.md's body, under its front matter and beside any prose.
    let text = file("routing", 1, &format!("Who answers what.\n\n{CARD}\nA note under it.\n"));
    assert_eq!(Card::parse(Doc::parse(&text).body()), card);
    assert_eq!(Card::parse(&text), card, "front matter is no table");

    // A hand-written table: no outer pipes kept tidy, a short row, a long one.
    let loose = "|Kind|Source|Authority|Trust|\n|:--|--:|---|---|\n| a | b\n| a | b | live | 1 | extra |\n";
    let read = Card::parse(loose);
    assert_eq!(read.rows[0], Route { kind: "a".into(), source: "b".into(), ..Route::default() });
    assert_eq!(read.rows[1].trust, "1");
    assert_eq!(Card::parse(&read.render()), read);
    for none in ["", "prose\n", "| a | b |\n", "| a |\n| b |\n"] {
        assert_eq!(Card::parse(none), Card::default(), "{none:?}");
    }
    assert_eq!(Card::parse(&Card::default().render()), Card::default());
}

#[test]
fn each_finding_shows_by_name_on_a_fixture_that_breaks_that_one_rule() {
    let good = file("ports", 2, "The ports.\n");
    assert_eq!(lint_one("ports.md", &good), vec![], "the fixture breaks no rule before one is broken");

    // undated: no date, and a date that is none.
    for text in [good.replace("date: 2026-11-19\n", ""), good.replace("2026-11-19", "last Tuesday")] {
        assert_eq!(names(&lint_one("ports.md", &text)), ["undated"]);
    }
    assert_eq!(lint_one("ports.md", &good.replace("2026-11-19", "last Tuesday"))[0].detail, "`date: last Tuesday` is not a date (2026-11-19)");

    // unversioned: no version, and one that is no whole number from 1 up.
    for text in [good.replace("version: 1\n", ""), good.replace("version: 1", "version: 0"), good.replace("version: 1", "version: 1.2")] {
        assert_eq!(names(&lint_one("ports.md", &text)), ["unversioned"]);
    }

    // no_summary: none, an empty one, and one past two sentences.
    let summary = "summary: One sentence. And a second.";
    for text in [
        good.replace(&format!("{summary}\n"), ""),
        good.replace(summary, "summary:"),
        good.replace(summary, "summary: One. Two. Three."),
    ] {
        assert_eq!(names(&lint_one("ports.md", &text)), ["no_summary"]);
    }
    let two = good.replace(summary, "summary: Use 8000 to 8010, e.g. for dev, at 1.5s apart. Ask first!");
    assert_eq!(lint_one("ports.md", &two), vec![], "an abbreviation and a decimal end no sentence");

    // duplicate_id: a second document on one topic of one scope, named on the second.
    let other = file("Ports", 2, "The ports again.\n");
    let found = lint(&[File { path: "ports.md", text: &good }, File { path: "notes/ports-2.md", text: &other }]);
    assert_eq!(names(&found), ["duplicate_id"]);
    assert_eq!(found[0].path, "notes/ports-2.md");
    assert_eq!(found[0].detail, "id `ports` is ports.md's: one document per topic");
    let elsewhere = good.replace("scope: shared:platform", "scope: private");
    let found = lint(&[File { path: "ports.md", text: &good }, File { path: "mine/ports.md", text: &elsewhere }]);
    assert_eq!(found, vec![], "an id is unique in its scope, not across scopes");

    // over_budget: see the next test for the edges.
    assert_eq!(names(&lint_one("premises.md", &premises(700))), ["over_budget"]);
    assert_eq!(names(&lint_one("routing.md", &routing(&card(20)))), ["over_budget"]);

    // live_stored: a Layer 2 document on a topic the scope's card routes to live data.
    let mut live = card(3);
    live.rows[1] = Route { kind: "Is a row done".into(), source: "`wsp show <row> --json`".into(), authority: "live".into(), trust: "1.0".into() };
    live.rows[2] = Route { kind: "Who holds which port".into(), source: "ports".into(), authority: "live".into(), trust: "1.0".into() };
    let routing_md = routing(&live);
    let by_kind = file("is-a-row-done", 2, "wsp-153 is done.\n");
    let files = [
        File { path: "routing.md", text: &routing_md },
        File { path: "ports.md", text: &good },
        File { path: "board.md", text: &by_kind },
    ];
    let found = lint(&files);
    assert_eq!(names(&found), ["live_stored", "live_stored"]);
    assert_eq!((found[0].path.as_str(), found[1].path.as_str()), ("ports.md", "board.md"));
    assert_eq!(found[0].detail, "`ports` is a topic the routing card sends to live data: live data is fetched, never stored");
    // The same documents under a card with no live row for them, or in another scope, are fine.
    let calm = routing(&card(3));
    assert_eq!(lint(&[File { path: "routing.md", text: &calm }, files[1], files[2]]), vec![]);
    let private_card = routing_md.replace("scope: shared:platform", "scope: private");
    assert_eq!(lint(&[File { path: "mine/routing.md", text: &private_card }, files[1], files[2]]), vec![]);

    // Every rule has shown, and each has its own name.
    let all: Vec<&str> = Rule::ALL.iter().map(|r| r.name()).collect();
    assert_eq!(all, ["undated", "unversioned", "no_summary", "duplicate_id", "over_budget", "live_stored"]);

    // A file that breaks several is told each, in that order, and a finding is JSON for a verb.
    let found = lint_one("x/premises.md", &format!("# Bare\n\n{}\n", vec!["w"; 610].join(" ")));
    assert_eq!(names(&found), ["undated", "unversioned", "no_summary", "over_budget"]);
    assert_eq!(
        found[3].json(),
        serde_json::json!({ "rule": "over_budget", "path": "x/premises.md", "over": 11,
            "detail": "611 words, 11 over the 600 a scope's premises.md holds" })
    );
    assert_eq!(found[0].json(), serde_json::json!({ "rule": "undated", "path": "x/premises.md", "detail": "no `date`" }));
}

#[test]
fn premises_of_601_words_and_a_card_of_16_rows_are_over_budget_and_600_and_15_pass() {
    let (at, over) = (premises(600), premises(601));
    assert_eq!(words(Doc::parse(&at).body()), 600, "the heading's `#` and the list's `-` are no words");
    assert_eq!(words(Doc::parse(&over).body()), 601);
    assert_eq!(lint_one("premises.md", &at), vec![]);
    let found = lint_one("premises.md", &over);
    assert_eq!(names(&found), ["over_budget"]);
    assert_eq!(found[0].over, Some(1));
    assert_eq!(found[0].detail, "601 words, 1 over the 600 a scope's premises.md holds");

    assert_eq!(lint_one("routing.md", &routing(&card(15))), vec![]);
    let found = lint_one("scopes/platform/routing.md", &routing(&card(16)));
    assert_eq!(names(&found), ["over_budget"]);
    assert_eq!(found[0].over, Some(1));
    assert_eq!(found[0].detail, "16 rows, 1 over the 15 a scope's routing.md holds");

    // The budget is Layer 1's: a document of any length is not over it.
    assert_eq!(lint_one("long.md", &file("long", 2, &vec!["word"; 5000].join(" "))), vec![]);
}
