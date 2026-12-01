//! The hub built at its own repository's trunk, for a run that requires a hub
//! and names none (`wsp-1027`): `wsp check` unsets every `WSP_*` variable, so a
//! check line cannot be handed a binary, and one built by hand is stale once
//! the hub's repository lands again.
//!
//! The repository is `git config wsp.hubRepo` (an absolute path), else the
//! directory `wsp-hub` beside this repository's main checkout. Its trunk is its
//! local default branch, as committed. The binary is kept in that repository,
//! `target/trunk/<commit>/wsp-hub`, so it is built once per trunk commit
//! whichever test, tree or seat asks first, and the others wait on a lock.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The `git config` key naming the hub's repository.
pub const REPO_KEY: &str = "wsp.hubRepo";

/// How many commits' binaries are kept: a running test may still restart one.
const KEEP: usize = 3;

/// The hub's binary at its trunk, built if nothing has built that commit yet.
pub fn binary() -> Result<PathBuf, String> {
    let tree = std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_else(|| env!("CARGO_MANIFEST_DIR").into());
    let repo = repo_of(Path::new(&tree))?;
    // cargo names its own binary to the tests it runs. The `cargo` on a seat's
    // PATH is wsp's throttle, which would queue behind the very run asking.
    built(&repo, Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into())))
}

/// `git <args>` in `dir`, whatever repository the caller's environment names.
fn git(dir: &Path, args: &[&str]) -> Command {
    let mut c = Command::new("git");
    c.arg("-C").arg(dir).args(args);
    for var in ["GIT_DIR", "GIT_WORK_TREE", "GIT_COMMON_DIR", "GIT_INDEX_FILE"] {
        c.env_remove(var);
    }
    c
}

/// One line `git` answers, or `None` where it refuses.
fn ask(dir: &Path, args: &[&str]) -> Option<String> {
    let out = git(dir, args).output().ok().filter(|o| o.status.success())?;
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string()).filter(|s| !s.is_empty())
}

/// The hub's repository, as `tree` (a directory of this repository) finds it.
fn repo_of(tree: &Path) -> Result<PathBuf, String> {
    if let Some(named) = ask(tree, &["config", "--path", "--get", REPO_KEY]) {
        return Ok(PathBuf::from(named));
    }
    // The common git directory is the main checkout's `.git`, from a worktree too.
    let common = ask(tree, &["rev-parse", "--path-format=absolute", "--git-common-dir"]);
    common
        .as_deref()
        .and_then(|c| Path::new(c).parent()?.parent())
        .map(|d| d.join("wsp-hub"))
        .filter(|d| d.is_dir())
        .ok_or_else(|| format!("no `wsp-hub` beside this repository's checkout and no `git config {REPO_KEY} <path>`"))
}

/// The commit at the tip of the repository's trunk.
fn trunk(repo: &Path) -> Result<String, String> {
    let default = ask(repo, &["symbolic-ref", "--quiet", "--short", "refs/remotes/origin/HEAD"]);
    let default = default.as_deref().and_then(|r| r.strip_prefix("origin/"));
    let found = default
        .into_iter()
        .chain(["main", "master"])
        .find_map(|b| ask(repo, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{b}^{{commit}}")]));
    found.ok_or_else(|| format!("{} has no trunk branch to build", repo.display()))
}

/// The home of the account running the test, which a test may have pointed
/// elsewhere in `HOME`: cargo and rustup keep their toolchains and registry there.
fn account_home() -> Option<OsString> {
    let out = Command::new("sh").args(["-c", r#"eval "echo ~$(id -un)""#]).output().ok()?;
    let home = String::from_utf8(out.stdout).ok()?.trim().to_string();
    Path::new(&home).is_dir().then(|| home.into())
}

/// The binary of `repo`'s trunk commit, built with `cargo` unless it is there.
fn built(repo: &Path, mut cargo: Command) -> Result<PathBuf, String> {
    let commit = trunk(repo)?;
    let root = repo.join("target/trunk");
    let bin = root.join(&commit).join("wsp-hub");
    if bin.is_file() {
        return Ok(bin);
    }
    let io = |what: &str, e: std::io::Error| format!("{what}: {e}");
    fs::create_dir_all(&root).map_err(|e| io("making the build directory", e))?;
    let lock = fs::File::options().create(true).append(true).open(root.join("lock")).map_err(|e| io("opening the build lock", e))?;
    lock.lock().map_err(|e| io("taking the build lock", e))?;
    if bin.is_file() {
        return Ok(bin);
    }

    let src = root.join("src");
    let _ = fs::remove_dir_all(&src);
    fs::create_dir_all(&src).map_err(|e| io("making the source directory", e))?;
    let mut archive = git(repo, &["archive", "--format=tar", &commit]).stdout(Stdio::piped()).spawn().map_err(|e| io("git archive", e))?;
    // `-m`: every file is dated now, not at its commit, so cargo sees that what
    // it built from the commit before is out of date.
    let tar = Command::new("tar")
        .args([OsStr::new("-x"), OsStr::new("-m"), OsStr::new("-C"), src.as_os_str()])
        .stdin(archive.stdout.take().expect("a piped stdout"))
        .status()
        .map_err(|e| io("tar", e))?;
    if !archive.wait().map_err(|e| io("git archive", e))?.success() || !tar.success() {
        return Err(format!("the sources of {commit} could not be unpacked from {}", repo.display()));
    }

    let target = root.join("build");
    cargo
        .args(["build", "--release", "--locked", "-p", "wsp-ledger-hub", "--bin", "wsp-hub", "--manifest-path"])
        .arg(src.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(&target)
        .current_dir(&src);
    // This repository's `.cargo/config.toml` names its own C compiler wrapper by
    // the asking tree's path, and a changed `CC` rebuilds what C was built.
    if std::env::var_os("CC").is_some_and(|cc| Path::new(&cc).ends_with(".cargo/cc-wrap")) {
        cargo.env_remove("CC");
    }
    if let Some(home) = account_home() {
        cargo.env("HOME", home);
    }
    let out = cargo.output().map_err(|e| io("running cargo", e))?;
    if !out.status.success() {
        let said = String::from_utf8_lossy(&out.stderr);
        let lines: Vec<&str> = said.lines().collect();
        let tail = lines[lines.len().saturating_sub(20)..].join("\n");
        return Err(format!("wsp-hub did not build at {commit}:\n{tail}"));
    }

    // Copied beside and renamed: a binary that is there is whole.
    let kept = root.join(&commit);
    fs::create_dir_all(&kept).map_err(|e| io("making the binary's directory", e))?;
    let new = kept.join("wsp-hub.new");
    fs::copy(target.join("release/wsp-hub"), &new).map_err(|e| io("copying the built wsp-hub", e))?;
    fs::rename(&new, &bin).map_err(|e| io("keeping the built wsp-hub", e))?;
    prune(&root);
    Ok(bin)
}

/// Remove all but the [`KEEP`] newest commits' binaries.
fn prune(root: &Path) {
    let Ok(entries) = fs::read_dir(root) else { return };
    let mut commits: Vec<_> = entries
        .flatten()
        .filter(|e| e.file_name().to_str().is_some_and(|n| n.len() >= 40 && n.bytes().all(|b| b.is_ascii_hexdigit())))
        .filter_map(|e| Some((fs::metadata(e.path().join("wsp-hub")).ok()?.modified().ok()?, e.path())))
        .collect();
    commits.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, old) in commits.into_iter().skip(KEEP) {
        let _ = fs::remove_dir_all(old);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wsp_testkit::{git as run, repo_at};

    /// A hub's repository and a stand-in for cargo, which "builds" the binary
    /// out of the sources it is pointed at and says each time it ran.
    struct Rig {
        dir: PathBuf,
        repo: PathBuf,
    }

    impl Rig {
        fn new(name: &str) -> Rig {
            let dir = std::env::temp_dir().join(format!("wsp-testhub-trunk-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            let repo = dir.join("wsp-hub");
            repo_at(&repo, &[("version", "one\n"), (".gitignore", "target/\n")], "one");
            run(&repo, &["branch", "-M", "main"]);
            // $9 is the manifest, ${11} the target directory.
            let script = "echo ran >> \"$LOG\"\nmkdir -p \"${11}/release\"\ncp \"$(dirname \"$9\")/version\" \"${11}/release/wsp-hub\"\n";
            fs::write(dir.join("cargo.sh"), script).unwrap();
            Rig { dir, repo }
        }

        fn build(&self) -> Result<PathBuf, String> {
            let mut cargo = Command::new("sh");
            cargo.arg(self.dir.join("cargo.sh")).env("LOG", self.dir.join("log"));
            built(&self.repo, cargo)
        }

        fn runs(&self) -> usize {
            fs::read_to_string(self.dir.join("log")).unwrap_or_default().lines().count()
        }

        fn commit(&self, text: &str) {
            fs::write(self.repo.join("version"), text).unwrap();
            run(&self.repo, &["commit", "--quiet", "-am", text]);
        }
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn the_trunk_is_built_once_and_again_when_it_moves() {
        let rig = Rig::new("moves");
        // Neither another branch checked out nor an edit not yet committed is the trunk.
        run(&rig.repo, &["checkout", "--quiet", "-b", "wip"]);
        rig.commit("wip\n");
        fs::write(rig.repo.join("version"), "dirty\n").unwrap();
        let first = rig.build().unwrap();
        assert_eq!(fs::read_to_string(&first).unwrap(), "one\n");
        assert_eq!((rig.build().unwrap(), rig.runs()), (first.clone(), 1));

        run(&rig.repo, &["checkout", "--quiet", "--force", "main"]);
        rig.commit("two\n");
        let second = rig.build().unwrap();
        assert_ne!(first, second);
        assert_eq!((fs::read_to_string(&second).unwrap().as_str(), rig.runs()), ("two\n", 2));
    }

    #[test]
    fn only_the_newest_binaries_are_kept() {
        let rig = Rig::new("pruned");
        let mut bins = vec![rig.build().unwrap()];
        for n in 0..KEEP {
            // Past the filesystem's timestamp grain, so the order is the build order.
            std::thread::sleep(std::time::Duration::from_millis(20));
            rig.commit(&format!("{n}\n"));
            bins.push(rig.build().unwrap());
        }
        assert!(!bins[0].exists(), "the oldest is removed");
        assert!(bins[1..].iter().all(|b| b.is_file()), "{bins:?}");
    }

    #[test]
    fn a_build_that_fails_says_why_and_leaves_no_binary() {
        let rig = Rig::new("fails");
        fs::write(rig.dir.join("cargo.sh"), "echo 'error: no such crate' >&2\nexit 101\n").unwrap();
        let why = rig.build().unwrap_err();
        assert!(why.contains("no such crate"), "{why}");
        assert!(!rig.repo.join("target/trunk").join(trunk(&rig.repo).unwrap()).exists());
    }

    #[test]
    fn the_repository_is_the_one_configured_else_the_one_beside_the_checkout() {
        let rig = Rig::new("found");
        let checkout = rig.dir.join("wsp");
        repo_at(&checkout, &[("a", "a\n")], "a");
        let tree = checkout.join(".worktrees/row");
        run(&checkout, &["worktree", "add", "--quiet", "--detach", tree.to_str().unwrap()]);
        // From a worktree, beside the main checkout rather than beside the tree.
        assert_eq!(repo_of(&tree).unwrap().canonicalize().unwrap(), rig.repo.canonicalize().unwrap());
        run(&checkout, &["config", REPO_KEY, "/elsewhere/hub"]);
        assert_eq!(repo_of(&tree).unwrap(), PathBuf::from("/elsewhere/hub"));
        run(&checkout, &["config", "--unset", REPO_KEY]);
        fs::remove_dir_all(&rig.repo).unwrap();
        assert!(repo_of(&tree).unwrap_err().contains(REPO_KEY));
    }
}
