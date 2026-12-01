//! The packages a `cargo test --doc` after `cargo nextest run` is given:
//! nextest runs no doctests (wsp-527), so a check step (`wsp-engine`'s
//! `check::runner_script`) and `wsp verify` (wsp-826) both follow it with one.

/// What a `cargo test --doc` following nextest has to carry.
#[derive(Debug, Default, PartialEq)]
pub struct Doc {
    pub workspace: bool,
    pub packages: Vec<String>,
    pub exclude: Vec<String>,
    /// The features, profile, filter and arguments after `--`, as written.
    pub rest: Vec<String>,
}

/// The packages `doc` selects whose library has doctests on, read from what
/// `cargo metadata` said: an explicit `--doc` runs the blocks of a
/// `doctest = false` library and fails where there is no library, so only
/// these are named to it. `None` where that cannot be told.
pub fn doctested(metadata: &str, doc: &Doc) -> Option<Vec<String>> {
    let meta: serde_json::Value = serde_json::from_str(metadata).ok()?;
    let packages = meta["packages"].as_array()?;
    let ids = meta[if doc.workspace { "workspace_members" } else { "workspace_default_members" }].as_array()?;
    let name_of = |p: &serde_json::Value| p["name"].as_str().map(String::from);
    // A spec that is no member's name (`name@version`) is not read here.
    let named = |n: &String| packages.iter().find(|p| p["name"].as_str() == Some(n));
    if !doc.exclude.iter().all(|n| named(n).is_some()) {
        return None;
    }
    let selected: Vec<&serde_json::Value> = if doc.packages.is_empty() {
        packages.iter().filter(|p| ids.contains(&p["id"])).collect()
    } else {
        doc.packages.iter().map(named).collect::<Option<_>>()?
    };
    Some(
        selected
            .into_iter()
            .filter(|p| p["targets"].as_array().is_some_and(|t| t.iter().any(|t| t["doctest"].as_bool() == Some(true))))
            .filter_map(name_of)
            .filter(|n| !doc.exclude.contains(n))
            .collect(),
    )
}
