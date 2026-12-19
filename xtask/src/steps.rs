//! The gate's steps, and the two ways to run them (tetera2's ADR-0006):
//!
//! - on the terminal, one after the other, stopping at the first failure (`cargo xtask gate`);
//! - each into a log of its own, going on past a failure, so that the run records every
//!   step's result (`cargo xtask ci`).

use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// A check of xtask's own, run in its process.
type Check = Box<dyn FnOnce() -> Result<(), String>>;

/// What a step does.
pub enum Action {
    /// Runs a program to its end; the step passes if the program does.
    Run(Command),
    /// Runs a check of xtask's own.
    Check(Check),
}

/// One step of the gate.
pub struct Step {
    pub name: String,
    pub action: Action,
    /// The steps that must pass before this one means anything. A recorded run skips it if one
    /// didn't.
    pub needs: Vec<String>,
}

impl Step {
    /// A step that runs a program.
    pub fn run(name: &str, command: Command) -> Self {
        Self {
            name: name.into(),
            action: Action::Run(command),
            needs: Vec::new(),
        }
    }

    /// A step that runs a check of xtask's own.
    pub fn check(name: &str, check: impl FnOnce() -> Result<(), String> + 'static) -> Self {
        Self {
            name: name.into(),
            action: Action::Check(Box::new(check)),
            needs: Vec::new(),
        }
    }

    /// The same step, needing the step `name` to pass first.
    pub fn needing(mut self, name: &str) -> Self {
        self.needs.push(name.into());
        self
    }
}

/// How a step ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Passed,
    /// It failed, and why, in a few words.
    Failed(String),
    /// It didn't run, and why.
    Skipped(String),
}

/// A step's result, as a recorded run keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub name: String,
    pub outcome: Outcome,
    pub took: Duration,
    /// Its log's file name, beside the summary; empty for a step that didn't run.
    pub log: String,
}

/// Runs the steps on the terminal, their output as it comes, and stops at the first failure.
pub fn on_terminal(steps: Vec<Step>) -> Result<(), String> {
    for step in steps {
        println!("==> {}", step.name);
        match step.action {
            Action::Run(mut command) => {
                let status = command.status().map_err(|e| {
                    format!(
                        "{}: couldn't start {:?}: {e}",
                        step.name,
                        command.get_program()
                    )
                })?;
                if !status.success() {
                    return Err(format!("{}: {status}", step.name));
                }
            }
            Action::Check(check) => check().map_err(|e| format!("{}: {e}", step.name))?,
        }
    }
    Ok(())
}

/// Runs every step, each into its own log in `out`, numbered from `first`, and records how each
/// ended. A step whose needs didn't pass is skipped; the others run whatever failed before.
pub fn into_logs(steps: Vec<Step>, out: &Path, first: usize) -> Vec<Record> {
    let mut records: Vec<Record> = Vec::new();
    for (n, step) in steps.into_iter().enumerate() {
        let unmet = step.needs.iter().find(|need| {
            !records
                .iter()
                .any(|r| &r.name == *need && r.outcome == Outcome::Passed)
        });
        if let Some(need) = unmet {
            let why = format!("`{need}` didn't pass");
            println!("==> {}: skipped, {why}", step.name);
            records.push(Record {
                name: step.name,
                outcome: Outcome::Skipped(why),
                took: Duration::ZERO,
                log: String::new(),
            });
            continue;
        }
        let log = format!("{:02}-{}.log", first + n, slug(&step.name));
        print!("==> {} ... ", step.name);
        let _ = std::io::stdout().flush();
        let started = Instant::now();
        let outcome = perform(step.action, &out.join(&log));
        let took = started.elapsed();
        match &outcome {
            Outcome::Passed => println!("passed, {}", duration(took)),
            Outcome::Failed(why) => println!("FAILED, {why}, {}: see {log}", duration(took)),
            Outcome::Skipped(why) => println!("skipped, {why}"),
        }
        records.push(Record {
            name: step.name,
            outcome,
            took,
            log,
        });
    }
    records
}

/// Does a step's work, its output into `log`.
fn perform(action: Action, log: &Path) -> Outcome {
    let mut file = match File::create(log) {
        Ok(file) => file,
        Err(e) => return Outcome::Failed(format!("couldn't write {}: {e}", log.display())),
    };
    match action {
        Action::Run(mut command) => {
            let (stdout, stderr) = match (file.try_clone(), file.try_clone()) {
                (Ok(out), Ok(err)) => (out, err),
                (Err(e), _) | (_, Err(e)) => return Outcome::Failed(e.to_string()),
            };
            command.stdin(Stdio::null()).stdout(stdout).stderr(stderr);
            match command.status() {
                Ok(status) if status.success() => Outcome::Passed,
                Ok(status) => Outcome::Failed(status.to_string()),
                Err(e) => {
                    Outcome::Failed(format!("couldn't start {:?}: {e}", command.get_program()))
                }
            }
        }
        Action::Check(check) => match check() {
            Ok(()) => {
                let _ = writeln!(file, "passed");
                Outcome::Passed
            }
            Err(why) => {
                let _ = writeln!(file, "{why}");
                Outcome::Failed(why)
            }
        },
    }
}

/// A step's name as part of a file name: `cargo clippy` becomes `cargo-clippy`.
pub fn slug(name: &str) -> String {
    let mut slug = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    slug.trim_end_matches('-').to_owned()
}

/// A time as people read it: `9.8 s`, or `4 min 12 s`.
pub fn duration(took: Duration) -> String {
    let secs = took.as_secs_f64();
    if secs < 60.0 {
        format!("{secs:.1} s")
    } else {
        let whole = took.as_secs();
        format!("{} min {} s", whole / 60, whole % 60)
    }
}

/// The records, a line each, as the commit's xtask hands them back to the one that cloned it:
/// `name`, `passed`, `failed` or `skipped`, why, milliseconds, log, separated by tabs.
pub fn to_tsv(records: &[Record]) -> String {
    let clean = |s: &str| s.replace(['\t', '\r', '\n'], " ");
    records
        .iter()
        .map(|r| {
            let (kind, why) = match &r.outcome {
                Outcome::Passed => ("passed", String::new()),
                Outcome::Failed(why) => ("failed", clean(why)),
                Outcome::Skipped(why) => ("skipped", clean(why)),
            };
            format!(
                "{}\t{kind}\t{why}\t{}\t{}\n",
                clean(&r.name),
                r.took.as_millis(),
                r.log
            )
        })
        .collect()
}

/// Reads what `to_tsv` wrote.
pub fn from_tsv(text: &str) -> Result<Vec<Record>, String> {
    text.lines()
        .filter(|line| !line.is_empty())
        .map(|line| {
            let fields: Vec<&str> = line.split('\t').collect();
            let [name, kind, why, millis, log] = fields[..] else {
                return Err(format!("a record without five fields: {line}"));
            };
            let outcome = match kind {
                "passed" => Outcome::Passed,
                "failed" => Outcome::Failed(why.into()),
                "skipped" => Outcome::Skipped(why.into()),
                other => return Err(format!("an unknown outcome `{other}`: {line}")),
            };
            let millis: u64 = millis
                .parse()
                .map_err(|_| format!("a time that isn't milliseconds: {line}"))?;
            Ok(Record {
                name: name.into(),
                outcome,
                took: Duration::from_millis(millis),
                log: log.into(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_become_file_names() {
        assert_eq!(slug("cargo clippy"), "cargo-clippy");
        assert_eq!(
            slug("cargo deny: licences, advisories, sources"),
            "cargo-deny-licences-advisories-sources"
        );
        assert_eq!(
            slug("lockfile: nothing from a local checkout!"),
            "lockfile-nothing-from-a-local-checkout"
        );
    }

    #[test]
    fn times_read_as_people_say_them() {
        assert_eq!(duration(Duration::from_millis(9_840)), "9.8 s");
        assert_eq!(duration(Duration::from_secs(252)), "4 min 12 s");
    }

    #[test]
    fn records_survive_the_trip_between_the_two_xtasks() {
        let records = vec![
            Record {
                name: "cargo test".into(),
                outcome: Outcome::Passed,
                took: Duration::from_millis(1234),
                log: "04-cargo-test.log".into(),
            },
            Record {
                name: "cargo deny: licences, advisories, sources".into(),
                outcome: Outcome::Failed("exit code: 1\tand more".into()),
                took: Duration::from_millis(50),
                log: "05-cargo-deny-licences-advisories-sources.log".into(),
            },
            Record {
                name: "build: the server, in release mode".into(),
                outcome: Outcome::Skipped("`cargo test` didn't pass".into()),
                took: Duration::ZERO,
                log: String::new(),
            },
        ];
        let back = from_tsv(&to_tsv(&records)).unwrap();
        assert_eq!(back[0], records[0]);
        assert_eq!(
            back[1].outcome,
            Outcome::Failed("exit code: 1 and more".into())
        );
        assert_eq!(back[2], records[2]);
        assert!(from_tsv("too\tfew\n").is_err());
    }

    #[test]
    fn a_recorded_run_goes_on_past_a_failure_and_skips_what_needed_it() {
        let out =
            std::env::temp_dir().join(format!("tetera2-core-xtask-steps-{}", std::process::id()));
        std::fs::create_dir_all(&out).unwrap();
        let steps = vec![
            Step::check("first", || Err("broken".into())),
            Step::check("second", || Ok(())),
            Step::check("third", || Ok(())).needing("first"),
            Step::check("fourth", || Ok(())).needing("second"),
        ];
        let records = into_logs(steps, &out, 1);
        let outcomes: Vec<_> = records.iter().map(|r| r.outcome.clone()).collect();
        assert_eq!(
            outcomes,
            vec![
                Outcome::Failed("broken".into()),
                Outcome::Passed,
                Outcome::Skipped("`first` didn't pass".into()),
                Outcome::Passed,
            ]
        );
        assert_eq!(records[0].log, "01-first.log");
        assert_eq!(
            std::fs::read_to_string(out.join("01-first.log")).unwrap(),
            "broken\n"
        );
        assert_eq!(records[2].log, "");
        std::fs::remove_dir_all(&out).unwrap();
    }
}
