//! `ci`: CI on this machine, in place of GitHub's (tetera2's ADR-0006), and the machinery
//! `release` shares with it.
//!
//! A run checks a commit on a fresh clone of it. The commit's own xtask runs the steps, so a
//! commit is checked by its own gate: for `ci`, every check; for `release`, those and the
//! release's assets. Each step's log and a summary to paste into the pull request go to
//! `target/ci/runs/<run>/`.
//!
//! The clone sits outside the repository, in the temporary folder: Cargo reads the
//! `.cargo/config.toml` of every folder above the one it runs in, and the working tree's must
//! not reach the commit's build. Its target folder is kept in `target/ci/target/`, so that a run
//! starts warm.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::gate;
use crate::steps::{self, Outcome, Record, Step};
use crate::sums;

/// The file the commit's xtask records its steps in, for the one that cloned it.
const RECORDS: &str = "steps.tsv";

/// How many of a failed step's last log lines the summary shows.
const TAIL: usize = 25;

/// What a run has the commit's xtask do in the clone.
pub enum Job {
    /// Every check: `ci`.
    Ci,
    /// Every check, then the tag's release assets: `release`.
    Release(String),
}

impl Job {
    /// The summary's title.
    fn title(&self) -> String {
        match self {
            Job::Ci => "tetera2-core local CI".into(),
            Job::Release(tag) => format!("tetera2-core release {tag}"),
        }
    }

    /// The name of the clone's folder: a release and a CI run can't share one.
    fn folder(&self) -> &'static str {
        match self {
            Job::Ci => "ci",
            Job::Release(_) => "release",
        }
    }

    /// The commit's xtask's arguments, for a run recorded in `out`.
    fn command(&self, exe: &Path, out: &Path) -> Command {
        let mut command = Command::new(exe);
        match self {
            Job::Ci => command.args(["ci", "--in-clone"]).arg(out),
            Job::Release(tag) => command.args(["release", "--in-clone"]).arg(out).arg(tag),
        };
        command
    }
}

/// What was checked: the working tree's `HEAD`, or a commit or tag named on the command line.
pub enum Source {
    Head { branch: String, uncommitted: usize },
    Given(String),
}

/// A run that has ended: where its clone and its logs are, and how many steps failed.
pub struct Finished {
    pub clone: PathBuf,
    pub out: PathBuf,
    pub failed: usize,
    pub steps: usize,
}

/// Runs CI on `commit`, or on `HEAD`, of the repository at `root`.
pub fn run(root: &Path, commit: Option<&str>) -> Result<(), String> {
    let source = match commit {
        Some(given) => Source::Given(given.to_owned()),
        None => Source::Head {
            branch: git(root, &["rev-parse", "--abbrev-ref", "HEAD"])?,
            uncommitted: git(root, &["status", "--porcelain"])?.lines().count(),
        },
    };
    let finished = on_clone(root, commit.unwrap_or("HEAD"), &source, &Job::Ci)?;
    if finished.failed == 0 {
        Ok(())
    } else {
        Err(format!(
            "local CI failed: {} of {} steps",
            finished.failed, finished.steps
        ))
    }
}

/// Runs `job` on a fresh clone of `rev`: builds the commit's xtask, has it run the job's steps,
/// and writes the summary.
pub fn on_clone(root: &Path, rev: &str, source: &Source, job: &Job) -> Result<Finished, String> {
    let started = Instant::now();
    let start = SystemTime::now();
    let sha = git(
        root,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{rev}^{{commit}}"),
        ],
    )
    .map_err(|_| format!("`{rev}` isn't a commit of this repository"))?;
    let subject = git(root, &["log", "-1", "--format=%s", &sha])?;

    let ci = root.join("target").join("ci");
    let name = match job {
        Job::Ci => sha[..10].to_owned(),
        Job::Release(tag) => format!("release-{tag}"),
    };
    let out = ci
        .join("runs")
        .join(format!("{}-{name}", stamp(start, '-')));
    std::fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    let target = ci.join("target");
    let clone = clone_dir(root, job.folder());
    println!("==> {} of {} {subject}", job.title(), &sha[..10]);
    if let Source::Head { uncommitted, .. } = source
        && *uncommitted > 0
    {
        println!("==> {uncommitted} uncommitted changes in the working tree aren't included");
    }
    println!("==> a fresh clone, in {}", clone.display());
    fresh_clone(root, &sha, &clone)?;

    let mut build = Command::new("cargo");
    build
        .current_dir(&clone)
        .args(["build", "--locked", "--package", "xtask"])
        .env("CARGO_TARGET_DIR", &target)
        // The clone's rust-toolchain.toml decides, not the toolchain this xtask runs on.
        .env_remove("RUSTUP_TOOLCHAIN");
    let mut records =
        steps::into_logs(vec![Step::run("the commit's xtask: build", build)], &out, 0);
    if records[0].outcome == Outcome::Passed {
        records.extend(commit_steps(job, &clone, &target, &out));
    }
    let tools = tools(&clone);

    let summary = summary(&Summary {
        title: &job.title(),
        sha: &sha,
        subject: &subject,
        source,
        start,
        took: started.elapsed(),
        tools: &tools,
        records: &records,
        out: &out,
    });
    let path = out.join("summary.md");
    std::fs::write(&path, &summary).map_err(|e| format!("{}: {e}", path.display()))?;
    println!("\n{summary}");
    println!("==> {}", path.display());
    let failed = records
        .iter()
        .filter(|r| matches!(r.outcome, Outcome::Failed(_)))
        .count();
    Ok(Finished {
        clone,
        out,
        failed,
        steps: records.len(),
    })
}

/// Inside the clone: runs CI's steps, and records each in `out` for the xtask that cloned it.
pub fn in_clone(root: &Path, out: &Path) -> Result<(), String> {
    record(gate::checks(root), out)
}

/// Runs `steps` into their logs in `out`, numbered from 1, and records them for the xtask that
/// cloned the commit. Fails if a step did.
pub fn record(steps: Vec<Step>, out: &Path) -> Result<(), String> {
    let records = steps::into_logs(steps, out, 1);
    let path = out.join(RECORDS);
    std::fs::write(&path, steps::to_tsv(&records))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if records
        .iter()
        .any(|r| matches!(r.outcome, Outcome::Failed(_)))
    {
        Err("a step failed".into())
    } else {
        Ok(())
    }
}

/// Runs the commit's own xtask in its clone, and reads back what it recorded.
fn commit_steps(job: &Job, clone: &Path, target: &Path, out: &Path) -> Vec<Record> {
    let exe = target
        .join("debug")
        .join(if cfg!(windows) { "xtask.exe" } else { "xtask" });
    let status = job
        .command(&exe, out)
        .current_dir(clone)
        .env("CARGO_TARGET_DIR", target)
        .env_remove("RUSTUP_TOOLCHAIN")
        .status();
    let recorded = std::fs::read_to_string(out.join(RECORDS))
        .map_err(|e| e.to_string())
        .and_then(|text| steps::from_tsv(&text));
    match (status, recorded) {
        (_, Ok(records)) => records,
        (Err(e), _) => vec![failure(
            "the commit's steps",
            format!("couldn't start: {e}"),
        )],
        (Ok(status), Err(why)) => vec![failure(
            "the commit's steps",
            format!("{status}, and no records: {why}"),
        )],
    }
}

/// A record of a step that failed before it could write a log.
fn failure(name: &str, why: String) -> Record {
    Record {
        name: name.into(),
        outcome: Outcome::Failed(why),
        took: Default::default(),
        log: String::new(),
    }
}

/// Where this repository's clone for `folder` goes: a folder of the temporary folder, named for
/// the repository's path, so two checkouts never share one.
fn clone_dir(root: &Path, folder: &str) -> PathBuf {
    let id = sums::sha256(root.to_string_lossy().as_bytes());
    std::env::temp_dir()
        .join("tetera2-core-ci")
        .join(&id[..12])
        .join(folder)
}

/// Makes `clone` a fresh clone of `sha`. It shares the repository's objects, so any commit of
/// it can be checked out, and making it is quick.
fn fresh_clone(root: &Path, sha: &str, clone: &Path) -> Result<(), String> {
    if clone.exists() {
        std::fs::remove_dir_all(clone)
            .map_err(|e| format!("couldn't remove the last clone, {}: {e}", clone.display()))?;
    }
    let parent = clone.parent().ok_or("a clone folder without a parent")?;
    std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    let status = Command::new("git")
        .args(["clone", "--quiet", "--shared", "--no-checkout"])
        .arg(root)
        .arg(clone)
        .status()
        .map_err(|e| format!("git clone: {e}"))?;
    if !status.success() {
        return Err(format!("git clone: {status}"));
    }
    git(clone, &["checkout", "--quiet", "--detach", sha])?;
    Ok(())
}

/// Runs git in `dir`, and returns what it printed, trimmed.
pub fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .map_err(|e| format!("git: {e}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    } else {
        Err(format!(
            "git {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

/// The tools' versions, as the clone sees them.
fn tools(clone: &Path) -> Vec<String> {
    let version = |mut command: Command, name: &str| {
        command.current_dir(clone).env_remove("RUSTUP_TOOLCHAIN");
        let found = command
            .output()
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .lines()
                    .next()
                    .map(|l| l.trim().to_owned())
            });
        match found {
            Some(v) if v.starts_with(name) => v,
            Some(v) => format!("{name} {v}"),
            None => format!("{name}: not found"),
        }
    };
    let mut rustc = Command::new("rustc");
    rustc.arg("--version");
    let mut deny = Command::new("cargo");
    deny.args(["deny", "--version"]);
    vec![version(rustc, "rustc"), version(deny, "cargo-deny")]
}

/// What the summary says.
struct Summary<'a> {
    title: &'a str,
    sha: &'a str,
    subject: &'a str,
    source: &'a Source,
    start: SystemTime,
    took: std::time::Duration,
    tools: &'a [String],
    records: &'a [Record],
    out: &'a Path,
}

/// The run's summary, in Markdown, to paste into the pull request or keep with the release.
fn summary(s: &Summary) -> String {
    let failed: Vec<&Record> = s
        .records
        .iter()
        .filter(|r| matches!(r.outcome, Outcome::Failed(_)))
        .collect();
    let result = if failed.is_empty() {
        "passed".to_owned()
    } else {
        format!("FAILED, {} of {} steps", failed.len(), s.records.len())
    };
    let cell = |text: &str| text.replace('|', r"\|");
    let mut md = format!("# {}: {result}\n\n", s.title);
    md += "| | |\n|---|---|\n";
    md += &format!("| Commit | `{}` {} |\n", s.sha, cell(s.subject));
    match s.source {
        Source::Head {
            branch,
            uncommitted,
        } => {
            md += &format!("| Ref | `HEAD`, on `{}` |\n", cell(branch));
            md += &match uncommitted {
                0 => "| Working tree | clean |\n".to_owned(),
                n => format!("| Working tree | {n} uncommitted changes, not included |\n"),
            };
        }
        Source::Given(given) => md += &format!("| Ref | `{}` |\n", cell(given)),
    }
    md += &format!("| Started | {} UTC |\n", stamp(s.start, ' '));
    md += &format!("| Took | {} |\n", steps::duration(s.took));
    md += &format!("| Tools | {} |\n\n", cell(&s.tools.join(", ")));

    md += "| # | Step | Result | Time |\n|---:|---|---|---:|\n";
    for r in s.records {
        let (result, time) = match &r.outcome {
            Outcome::Passed => ("passed".to_owned(), steps::duration(r.took)),
            Outcome::Failed(why) => (
                format!("**failed**: {}", cell(why)),
                steps::duration(r.took),
            ),
            Outcome::Skipped(why) => (format!("skipped: {}", cell(why)), String::new()),
        };
        // The log's number; a step that didn't run has none.
        let number = r.log.get(..2).unwrap_or("");
        md += &format!("| {number} | {} | {result} | {time} |\n", cell(&r.name));
    }
    for r in &failed {
        if r.log.is_empty() {
            continue;
        }
        let text = std::fs::read_to_string(s.out.join(&r.log)).unwrap_or_default();
        let lines: Vec<&str> = text.lines().collect();
        let tail = lines[lines.len().saturating_sub(TAIL)..].join("\n");
        md += &format!(
            "\n## Failed: {}\n\nThe end of `{}`:\n\n```text\n{tail}\n```\n",
            r.name, r.log
        );
    }
    md += "\nEach step's log is beside this summary, in `target/ci/runs/`.\n";
    md
}

/// A time in UTC: `20261218-184012` with `-`, or `2026-12-18 18:40:12` with a space.
fn stamp(time: SystemTime, between: char) -> String {
    let secs = time
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (days, rest) = (secs / 86_400, secs % 86_400);
    let (y, m, d) = civil(days as i64);
    let (hh, mm, ss) = (rest / 3600, rest % 3600 / 60, rest % 60);
    if between == ' ' {
        format!("{y:04}-{m:02}-{d:02} {hh:02}:{mm:02}:{ss:02}")
    } else {
        format!("{y:04}{m:02}{d:02}{between}{hh:02}{mm:02}{ss:02}")
    }
}

/// The calendar date `days` after 1970-01-01, by Howard Hinnant's `civil_from_days`.
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn days_become_dates() {
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(11_016), (2000, 2, 29));
        assert_eq!(civil(20_805), (2026, 12, 18));
    }

    #[test]
    fn times_are_stamped_in_utc() {
        let time = UNIX_EPOCH + Duration::from_secs(20_805 * 86_400 + 18 * 3600 + 40 * 60 + 12);
        assert_eq!(stamp(time, '-'), "20261218-184012");
        assert_eq!(stamp(time, ' '), "2026-12-18 18:40:12");
    }

    #[test]
    fn the_summary_says_what_failed_and_shows_its_log() {
        let out =
            std::env::temp_dir().join(format!("tetera2-core-xtask-summary-{}", std::process::id()));
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(
            out.join("04-cargo-test.log"),
            "running 3 tests\ntest x ... FAILED\n",
        )
        .unwrap();
        let records = vec![
            Record {
                name: "cargo fmt".into(),
                outcome: Outcome::Passed,
                took: Duration::from_millis(800),
                log: "02-cargo-fmt.log".into(),
            },
            Record {
                name: "cargo test".into(),
                outcome: Outcome::Failed("exit code: 101".into()),
                took: Duration::from_secs(75),
                log: "04-cargo-test.log".into(),
            },
            Record {
                name: "build: the server, in release mode".into(),
                outcome: Outcome::Skipped("`cargo test` didn't pass".into()),
                took: Duration::ZERO,
                log: String::new(),
            },
        ];
        let text = summary(&Summary {
            title: "tetera2-core local CI",
            sha: "0123456789abcdef",
            subject: "Add a | pipe",
            source: &Source::Head {
                branch: "main".into(),
                uncommitted: 2,
            },
            start: UNIX_EPOCH,
            took: Duration::from_secs(252),
            tools: &["rustc 1.98.1".into()],
            records: &records,
            out: &out,
        });
        assert!(text.starts_with("# tetera2-core local CI: FAILED, 1 of 3 steps\n"));
        assert!(text.contains("| Commit | `0123456789abcdef` Add a \\| pipe |"));
        assert!(text.contains("| Working tree | 2 uncommitted changes, not included |"));
        assert!(text.contains("| 04 | cargo test | **failed**: exit code: 101 | 1 min 15 s |"));
        assert!(text.contains(
            "| build: the server, in release mode | skipped: `cargo test` didn't pass |  |"
        ));
        assert!(text.contains("## Failed: cargo test"));
        assert!(text.contains("test x ... FAILED"));
        std::fs::remove_dir_all(&out).unwrap();
    }
}
