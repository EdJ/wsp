//! A tree's own teardown (`wsp-370`): the project's `at_stop:` command, run
//! once with the tree's root as its cwd, just before wsp removes the tree.
//!
//! A seat, a leg or a check can start servers and watchers of its own in its
//! tree (compounding's `spikes/web-chrome/probe/dev.sh` starts Vite and a
//! watcher and writes their pids under `.dev/`), and when the tree is taken
//! away nothing stops them. The one thing that knows how to stop them is the
//! project, so the project says: an optional `at_stop:` key in its front
//! matter, a shell command. A project without the key runs nothing, and there
//! is no default — wsp does not guess that a script it has not been told about
//! is a teardown.
//!
//! # Where it runs
//!
//! [`before`] is called from [`crate::cmd_checkout::remove`], which is the one
//! place a seat's tree and a barrier check's tree are destroyed, and from
//! [`crate::leg_tree`]'s own take (a leg's branch is judged against the row's
//! and not the trunk's, so it cannot go through `remove`). It runs while the
//! tree is still there, because the command is *in* it.
//!
//! `at_review:` (`wsp-592`) is the same command under another key, run in the
//! member's tree by [`after_review`] when `wsp review` records the review, so a
//! project can stop what its member started once the work is handed over.
//!
//! # What it may not do
//!
//! It is bounded by [`LIMIT`], and one still running at the limit has its whole
//! process group killed. It runs as a job (wsp-057): `sh -c` its command on
//! `wsp-host`'s runner in this process, the tree its own place
//! ([`crate::job_place::own_root`]), so wsp spawns no shell in a tree itself. It never blocks the teardown: a failure, a timeout or
//! a command that will not start is said — to `cycle.log`, to the row's log
//! when the tree is a row's, and to stderr — and the tree goes regardless. It
//! kills nothing by pattern; ending its own processes by pid is the command's
//! business (`dev.sh stop` does).

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::store::Store;
use crate::util;

/// How long the command has before its process group is killed.
pub const LIMIT: Duration = Duration::from_secs(30);

/// How much of the end of the command's output is kept in what is said.
const TAIL_LINES: usize = 5;
const TAIL_CHARS: usize = 400;

/// How a teardown command ended.
#[derive(Debug, PartialEq)]
pub enum Ended {
    Exited(i32),
    /// Killed by a signal that was not ours.
    Signalled,
    /// Still running at the limit, and killed.
    TimedOut,
    /// The job could not be started.
    NotStarted(String),
}

/// What running the command came to: how it ended and the tail of its output.
#[derive(Debug)]
pub struct Ran {
    pub ended: Ended,
    pub tail: String,
}

/// Run `command` under `sh -c` in `dir` as one job on `wsp-host`'s runner in
/// this process, bounded by `limit` (in whole seconds, one at least), and read
/// its log back for its tail. The runner writes the output to a file and not
/// a pipe, so a command that leaves a daemon running does not hold the read
/// open, and it kills the job's whole group at its end, so `sh -c`'s children
/// do not outlive a cut-off.
pub fn run_command(dir: &Path, command: &str, limit: Duration) -> Ran {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let not_started = |why: String| Ran { ended: Ended::NotStarted(why), tail: String::new() };
    let (root, place) = crate::job_place::own_root(dir);
    let host = crate::host::InProcess::new().with_jobs(&exec_dir(), &root);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let run = crate::host::JobRun {
        key: crate::host::job_key(&place.row, 0, &format!("at-stop:{n}@{}.{nanos}", std::process::id())),
        class: crate::host::JobClass::Check,
        argv: vec!["sh".into(), "-c".into(), command.into()],
        at: place.at,
        timeout_secs: limit.as_secs().max(1),
        hung_after_secs: None,
        detach: false,
    };
    let end = match crate::host::Host::run_job(&host, &run, &mut |_| {}) {
        Ok(end) => end,
        Err(e) => return not_started(format!("{e:?}")),
    };
    let text = std::fs::read_to_string(&end.log.path).unwrap_or_default();
    let ended = match (end.timed_out || end.hung, end.exit) {
        (true, _) => Ended::TimedOut,
        (false, Some(code)) => Ended::Exited(code),
        (false, None) => Ended::Signalled,
    };
    Ran { ended, tail: tail_of(&text) }
}

/// Where the runner keeps these jobs' files: `<state>/inproc`, as the
/// in-process host's other jobs.
fn exec_dir() -> PathBuf {
    std::env::var_os("WSP_STATE").map(PathBuf::from).unwrap_or_else(Store::default_state).join("inproc")
}

/// The last few lines of `text`, and no more than a few hundred characters.
fn tail_of(text: &str) -> String {
    let lines: Vec<&str> = text.lines().map(str::trim_end).filter(|l| !l.trim().is_empty()).collect();
    let from = lines.len().saturating_sub(TAIL_LINES);
    let joined = lines[from..].join(" | ");
    let skip = joined.chars().count().saturating_sub(TAIL_CHARS);
    joined.chars().skip(skip).collect()
}

fn said_of(key: &str, path: &str, ran: &Ran) -> String {
    let how = match &ran.ended {
        Ended::Exited(0) => "exit 0".to_string(),
        Ended::Exited(n) => format!("FAILED, exit {n}"),
        Ended::Signalled => "FAILED, killed by a signal".to_string(),
        Ended::TimedOut => format!("FAILED, cut off after {}s", LIMIT.as_secs()),
        Ended::NotStarted(why) => format!("FAILED, did not start: {why}"),
    };
    match ran.tail.is_empty() {
        true => format!("{key} in {path}: {how}"),
        false => format!("{key} in {path}: {how}; output ends: {}", ran.tail),
    }
}

/// The command a project keeps under `pick` (`at_stop` or `at_review`), for the
/// project whose repository `repo` is (or is a tree of).
fn command_of(store: &Store, repo: &Path, pick: fn(&crate::model::Project) -> &String) -> Option<String> {
    let trunk = crate::cmd_checkout::trunk(repo).unwrap_or_else(|| repo.to_path_buf());
    let trunk = util::real(&trunk.display().to_string());
    store
        .projects()
        .into_iter()
        .filter(|p| !pick(p).trim().is_empty())
        .find(|p| {
            p.roots
                .iter()
                .filter_map(|r| crate::check_tree::repo_of(r))
                .any(|r| util::real(&r.display().to_string()) == trunk)
        })
        .map(|p| pick(&p).clone())
}

/// Whether the project of `t` declares an `at_stop:`, and so its seat may have
/// servers of its own that only the teardown stops (`wsp-430`).
pub fn declared(store: &Store, t: &crate::model::Task) -> bool {
    let mut at = crate::model::project_of(t);
    while let Some(id) = at.take() {
        let Some(p) = store.project(&id) else { return false };
        if !p.at_stop.trim().is_empty() {
            return true;
        }
        at = p.parent.clone();
    }
    false
}

/// Run the project's teardown for the tree at `dir`, of the repository `repo`,
/// then say what it came to. Does nothing when the tree is not there, when
/// nothing in the store says `repo` is a project's, or when that project has no
/// `at_stop:`.
pub fn run_for(store: &Store, repo: &Path, dir: &Path, limit: Duration) -> Option<Ran> {
    run_key(store, repo, dir, limit, "at_stop", |p| &p.at_stop)
}

/// The project's `at_review:` (`wsp-592`), run in the member's tree when
/// `wsp review` records the review: so a project can stop the servers and
/// watchers its member started once the work is handed over. Same runner as
/// `at_stop:` — bounded, said in `cycle.log` and the row, never blocking.
pub fn after_review(store: &Store, row: &str) -> Option<Ran> {
    let dir = crate::cmd_checkout::member_tree(store, row)?;
    run_key(store, &dir.clone(), &dir, limit(), "at_review", |p| &p.at_review)
}

fn run_key(
    store: &Store,
    repo: &Path,
    dir: &Path,
    limit: Duration,
    key: &str,
    pick: fn(&crate::model::Project) -> &String,
) -> Option<Ran> {
    if !dir.join(".git").exists() {
        return None;
    }
    let command = command_of(store, repo, pick)?;
    let ran = run_command(dir, &command, limit);
    let path = util::contract(dir);
    let line = said_of(key, &path, &ran);
    crate::store::log_line(store, &line);
    // A seat's tree is named for its row; a check's or a leg's is not, and has
    // no row of its own to write to.
    let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if let Some(mut task) = store.task(&name) {
        let _ = crate::log::note(store, &mut task, &line);
    }
    if ran.ended != Ended::Exited(0) {
        eprintln!("wsp: {line}");
    }
    Some(ran)
}

/// The call every tree's removal makes first. Opens the store itself, because
/// the removal does not carry one.
pub fn before(repo: &Path, dir: &Path) {
    // A test that is not about this has no store of its own to open, and
    // opening the live one is refused (see [`Store::open`]).
    if cfg!(test) && (std::env::var_os("WSP_HOME").is_none() || std::env::var_os("WSP_STATE").is_none()) {
        return;
    }
    let store = Store::open();
    run_for(&store, repo, dir, limit());
}

#[cfg(test)]
thread_local! {
    pub static TEST_LIMIT: std::cell::Cell<Option<Duration>> = const { std::cell::Cell::new(None) };
}

fn limit() -> Duration {
    #[cfg(test)]
    if let Some(l) = TEST_LIMIT.with(|l| l.get()) {
        return l;
    }
    LIMIT
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Project;
    use std::time::Instant;

    fn git(dir: &Path, args: &[&str]) {
        let out = wsp_base::calls::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    /// A scratch repository with a project rooted at it, carrying `at_stop`,
    /// and a linked tree of it called `name`.
    fn scratch(name: &str, at_stop: &str) -> (util::Isolated, Store, PathBuf, PathBuf) {
        let env = util::isolated(&format!("at-stop-{name}"));
        let repo = env.path("repo");
        std::fs::create_dir_all(&repo).unwrap();
        wsp_testkit::repo(&repo);
        std::fs::write(repo.join(".gitignore"), "target/\n.worktrees/\n").unwrap();
        git(&repo, &["add", ".gitignore"]);
        git(&repo, &["commit", "--quiet", "-m", "first"]);
        let store = Store::open();
        let mut p = Project::new("p");
        p.roots = vec![repo.display().to_string()];
        p.at_stop = at_stop.to_string();
        store.save_project(&p).unwrap();
        let dir = repo.join(".worktrees").join("p-001");
        git(&repo, &["worktree", "add", "--quiet", "-b", "p-001", &dir.display().to_string(), "master"]);
        (env, store, repo, dir)
    }

    #[test]
    fn the_key_survives_a_round_trip_and_is_absent_when_unset() {
        let mut p = Project::new("x");
        assert!(!p.render().contains("at_stop"), "an empty key was written");
        p.at_stop = "[ -x a ] && a stop".into();
        let back = Project::from_doc(&wsp_base::fm::parse(&p.render()), "x");
        assert_eq!(back.at_stop, "[ -x a ] && a stop");
    }

    /// The seat's end: removing a row's tree runs the project's command in it,
    /// with the tree's root as cwd, while the tree is still there.
    #[test]
    fn a_seats_tree_gets_its_marker_before_it_goes() {
        let (env, store, repo, dir) = scratch("seat", "pwd > \"$MARKER_DIR/marker\"; ls .git > /dev/null && echo here >> \"$MARKER_DIR/marker\"");
        std::env::set_var("MARKER_DIR", env.path(""));
        let mut t = crate::model::Task::new("a row", "p-001");
        t.project = Some("p".into());
        store.save_task(&t).unwrap();

        crate::cmd_checkout::remove(&repo, &dir);

        let marker = std::fs::read_to_string(env.path("marker")).expect("the command did not run");
        assert!(marker.contains("here"), "it did not run in the tree: {marker}");
        assert!(marker.lines().next().unwrap().ends_with("p-001"), "{marker}");
        assert!(!dir.exists(), "the tree stayed");
        let row = store.task("p-001").unwrap();
        assert!(row.body.contains("at_stop in") && row.body.contains("exit 0"), "the row's log: {}", row.body);
    }

    /// A check tree taken down — by the tick's sweep — gets the same.
    #[test]
    fn a_check_tree_taken_down_gets_its_marker() {
        let (env, store, repo, dir) = scratch("check", "echo done > \"$MARKER_DIR/check-marker\"");
        std::env::set_var("MARKER_DIR", env.path(""));
        // `p-001` is a row here; a check tree is named for its list.
        let check = repo.join(".worktrees").join("run-check-1");
        git(&repo, &["worktree", "add", "--quiet", "-b", "run-check-1", &check.display().to_string(), "master"]);
        let mut w = crate::model::Worklist::new("run", "p");
        let mut g = crate::model::Group::default();
        g.members = vec!["p-001".into()];
        crate::checks::push(&mut g.checks, "2026-10-17T10:00:00Z passes pane:cpd-1 ended");
        w.set_groups(&[g]);
        store.save_worklist(&w).unwrap();
        let _ = dir;

        let out = crate::check_tree::sweep(&store, &|_: &Path| None);
        assert!(out.iter().any(|t| matches!(t, crate::cmd_checkout::Tree::Removed { .. })), "no tree was taken");
        assert!(!check.exists());
        assert!(env.path("check-marker").exists(), "the check tree's teardown did not run");
    }

    /// `wsp-592`: the review's hook runs in the member's tree, and only where
    /// the project has the key.
    #[test]
    fn a_review_runs_the_projects_at_review_in_the_members_tree() {
        let (env, store, repo, dir) = scratch("review", "");
        std::env::set_var("MARKER_DIR", env.path(""));
        let mut p = store.project("p").unwrap();
        p.at_review = "pwd > \"$MARKER_DIR/review-marker\"".into();
        store.save_project(&p).unwrap();
        let mut t = crate::model::Task::new("a row", "p-001");
        t.project = Some("p".into());
        store.save_task(&t).unwrap();
        let _ = repo;

        let ran = after_review(&store, "p-001").expect("it did not run");
        assert_eq!(ran.ended, Ended::Exited(0));
        let marker = std::fs::read_to_string(env.path("review-marker")).unwrap();
        assert!(marker.trim().ends_with("p-001"), "{marker}");
        assert!(dir.exists(), "the tree went");
        let row = store.task("p-001").unwrap();
        assert!(row.body.contains("at_review in"), "the row's log: {}", row.body);
    }

    #[test]
    fn a_review_in_a_project_without_the_key_runs_nothing() {
        let (env, store, _repo, _dir) = scratch("review-none", "touch \"$MARKER_DIR/stop-ran\"");
        std::env::set_var("MARKER_DIR", env.path(""));
        let mut t = crate::model::Task::new("a row", "p-001");
        t.project = Some("p".into());
        store.save_task(&t).unwrap();
        assert!(after_review(&store, "p-001").is_none());
        assert!(!env.path("stop-ran").exists(), "at_stop ran at review");
    }

    #[test]
    fn a_projects_without_the_key_runs_nothing() {
        let (env, store, repo, dir) = scratch("none", "");
        std::env::set_var("MARKER_DIR", env.path(""));
        assert!(run_for(&store, &repo, &dir, LIMIT).is_none(), "a project without the key ran something");
        crate::cmd_checkout::remove(&repo, &dir);
        assert!(!dir.exists());
        assert!(!store.task("p-001").is_some_and(|t| t.body.contains("at_stop")));
    }

    #[test]
    fn a_repository_no_project_owns_runs_nothing() {
        let (_env, store, _repo, _dir) = scratch("stranger", "touch ran");
        let other = _env.path("other");
        std::fs::create_dir_all(&other).unwrap();
        wsp_testkit::repo(&other);
        git(&other, &["commit", "--quiet", "--allow-empty", "-m", "first"]);
        let tree = other.join("t");
        git(&other, &["worktree", "add", "--quiet", "-b", "t", &tree.display().to_string(), "master"]);
        assert!(run_for(&store, &other, &tree, LIMIT).is_none());
        assert!(!tree.join("ran").exists());
    }

    /// A command that hangs is cut off at the limit — and the teardown still
    /// completes, the tree gone and the cut-off said.
    #[test]
    fn a_hanging_command_is_cut_off_and_the_teardown_completes() {
        let (_env, store, repo, dir) = scratch("hang", "sleep 60 & sleep 60");
        TEST_LIMIT.with(|l| l.set(Some(Duration::from_millis(300))));
        let start = Instant::now();
        crate::cmd_checkout::remove(&repo, &dir);
        TEST_LIMIT.with(|l| l.set(None));
        assert!(start.elapsed() < Duration::from_secs(20), "it waited out the hang: {:?}", start.elapsed());
        assert!(!dir.exists(), "a hung command held the tree");
        let _ = store;
    }

    #[test]
    fn a_failure_is_said_with_its_exit_and_the_end_of_its_output_and_blocks_nothing() {
        let (_env, store, repo, dir) = scratch("fail", "echo one; echo two >&2; exit 3");
        let ran = run_for(&store, &repo, &dir, LIMIT).unwrap();
        assert_eq!(ran.ended, Ended::Exited(3));
        assert!(ran.tail.contains("one") && ran.tail.contains("two"), "{}", ran.tail);
        let line = said_of("at_stop", "t", &ran);
        assert!(line.contains("FAILED, exit 3") && line.contains("two"), "{line}");
        crate::cmd_checkout::remove(&repo, &dir);
        assert!(!dir.exists());
    }

    #[test]
    fn a_hung_command_reports_a_timeout_and_its_group_is_killed() {
        let env = util::isolated("at-stop-timeout");
        let pidfile = env.path("child.pid");
        // The child's pid is read, not its side effect timed: a cut-off that comes late under load
        // (the job's limit is a whole second) must not let a fixed sleep run out first (wsp-870).
        let ran = run_command(&env.path(""), &format!("sleep 60 & echo $! > {}; wait", pidfile.display()), Duration::from_millis(300));
        assert_eq!(ran.ended, Ended::TimedOut);
        let pid = std::fs::read_to_string(&pidfile).ok().and_then(|t| t.trim().parse::<u32>().ok());
        let alive = |pid: u32| std::process::Command::new("kill").args(["-0", &pid.to_string()]).stderr(std::process::Stdio::null()).status().is_ok_and(|s| s.success());
        if let Some(pid) = pid {
            let until = Instant::now() + Duration::from_secs(10);
            while alive(pid) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(50));
            }
            assert!(!alive(pid), "the command's child outlived the cut-off");
        }
    }

    #[test]
    fn the_tail_is_the_last_lines_and_bounded() {
        assert_eq!(tail_of("a\nb\n\nc\n"), "a | b | c");
        let many: String = (0..20).map(|n| format!("line{n}\n")).collect();
        assert_eq!(tail_of(&many), "line15 | line16 | line17 | line18 | line19");
        assert!(tail_of(&"x".repeat(5000)).chars().count() <= TAIL_CHARS);
    }
}
