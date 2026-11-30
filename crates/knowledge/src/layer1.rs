//! A scope's Layer 1, what an agent always loads: `premises.md` and
//! `routing.md` at the scope's root. Each is a document ([`crate::Doc`]), dated
//! and versioned as any other; the premises are the body's prose and the
//! routing card is the table in the body.
//!
//! An agent loads three scopes' Layer 1 at once, so each keeps a budget:
//! [`PREMISES_WORDS`] words of premises and [`CARD_ROWS`] routing rows.
//!
//! ```text
//! | Kind of question | Source | Authority | Trust |
//! | --- | --- | --- | --- |
//! | Policy, security, spend | policy | org | 1.0 |
//! | Is a row done | `wsp show <row> --json` | live | 1.0 |
//! ```

/// The premises file's name.
pub const PREMISES: &str = "premises.md";
/// The routing card's file name.
pub const ROUTING: &str = "routing.md";
/// The most words a scope's premises hold.
pub const PREMISES_WORDS: usize = 600;
/// The most rows a routing card holds.
pub const CARD_ROWS: usize = 15;

const HEADER: [&str; 4] = ["Kind of question", "Source", "Authority", "Trust"];

/// The words in `text`: its whitespace-separated pieces that hold a letter or a
/// digit, so Markdown's own marks (`#`, `-`, `|`, `---`) count as none.
pub fn words(text: &str) -> usize {
    text.split_whitespace().filter(|w| w.chars().any(char::is_alphanumeric)).count()
}

/// Who answers a kind of question: a scope, or live data.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Authority {
    Org,
    Group,
    Personal,
    /// Layer 3: the answer is fetched when asked, never read from a document.
    Live,
}

impl Authority {
    pub fn as_str(self) -> &'static str {
        match self {
            Authority::Org => "org",
            Authority::Group => "group",
            Authority::Personal => "personal",
            Authority::Live => "live",
        }
    }

    pub fn parse(s: &str) -> Option<Authority> {
        match s.trim() {
            "org" => Some(Authority::Org),
            "group" => Some(Authority::Group),
            "personal" => Some(Authority::Personal),
            "live" => Some(Authority::Live),
            _ => None,
        }
    }
}

/// Where a row sends a question.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// A document, by its id as the card writes it.
    Doc(String),
    /// A live read: a `wsp` command.
    Live(String),
}

/// One row of a routing card, each cell as written, trimmed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Route {
    pub kind: String,
    pub source: String,
    pub authority: String,
    pub trust: String,
}

impl Route {
    /// The source cell read: a live read where it is a `wsp` command, a
    /// document otherwise. Backticks around the cell are dropped.
    pub fn source(&self) -> Source {
        let s = self.source.trim().trim_matches('`').trim();
        match s == "wsp" || s.starts_with("wsp ") {
            true => Source::Live(s.to_string()),
            false => Source::Doc(s.to_string()),
        }
    }

    /// The authority, where the cell is one of the four words.
    pub fn authority(&self) -> Option<Authority> {
        Authority::parse(&self.authority)
    }

    /// The trust, where the cell is a number from 0 to 1.
    pub fn trust(&self) -> Option<f64> {
        self.trust.trim().parse::<f64>().ok().filter(|t| (0.0..=1.0).contains(t))
    }

    /// True for a row whose answer is live data: its authority is `live`, or
    /// its source is a live read.
    pub fn is_live(&self) -> bool {
        self.authority() == Some(Authority::Live) || matches!(self.source(), Source::Live(_))
    }
}

/// A routing card: its rows, in order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Card {
    pub rows: Vec<Route>,
}

impl Card {
    /// Reads the card out of any text: the first table in it (a run of lines
    /// starting with `|` whose second is the `| --- |` line), each line after
    /// those two a row. It never fails: text with no table is an empty card, a
    /// row short of four cells has the rest empty, and cells past the fourth
    /// are dropped. `\|` in a cell is a `|`.
    pub fn parse(text: &str) -> Card {
        let lines: Vec<&str> = text.lines().map(str::trim).collect();
        let is_row = |l: &&str| l.starts_with('|');
        let mut at = 0;
        while at < lines.len() {
            if !is_row(&lines[at]) {
                at += 1;
                continue;
            }
            let run: Vec<&str> = lines[at..].iter().copied().take_while(|l| is_row(l)).collect();
            if run.len() >= 2 && is_rule(&cells(run[1])) {
                let rows = run[2..].iter().map(|l| {
                    let mut c = cells(l).into_iter();
                    let mut next = || c.next().unwrap_or_default();
                    Route { kind: next(), source: next(), authority: next(), trust: next() }
                });
                return Card { rows: rows.collect() };
            }
            at += run.len();
        }
        Card::default()
    }

    /// The card as a table, ending in a newline. `Card::parse(&c.render()) == c`
    /// for every card `parse` gave, and for any whose cells are each one
    /// trimmed line; a newline inside a cell is written as a space.
    pub fn render(&self) -> String {
        let line = |cells: [&str; 4]| {
            let cell = |c: &str| c.replace(['\n', '\r'], " ").trim().replace('|', "\\|");
            format!("| {} |\n", cells.map(cell).join(" | "))
        };
        let mut out = line(HEADER);
        out.push_str(&line(["---"; 4]));
        for r in &self.rows {
            out.push_str(&line([&r.kind, &r.source, &r.authority, &r.trust]));
        }
        out
    }
}

/// A table line's cells, trimmed: split at each `|` not written `\|`, without
/// the empty piece before the first and after the last.
fn cells(line: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut chars = line.trim().chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'|') => {
                chars.next();
                out.last_mut().unwrap().push('|');
            }
            '|' => out.push(String::new()),
            c => out.last_mut().unwrap().push(c),
        }
    }
    let last = out.len() - 1;
    let ends = |i: usize, c: &String| (i == 0 || (i == last && last > 0)) && c.trim().is_empty();
    out.iter().enumerate().filter(|(i, c)| !ends(*i, c)).map(|(_, c)| c.trim().to_string()).collect()
}

/// True for the cells of a table's `| --- | --- |` line.
fn is_rule(cells: &[String]) -> bool {
    !cells.is_empty() && cells.iter().all(|c| c.contains('-') && c.chars().all(|c| c == '-' || c == ':'))
}
