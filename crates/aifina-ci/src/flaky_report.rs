//! Flaky-test report over repeated `cargo test` runs of one commit (`EXIT 13`).
//!
//! The on-demand `deep-checks` workflow runs a test shard several times on the same build
//! without retries and hands every run's log here. A test that passes in one run and fails
//! (or never reports) in another is flaky; a test that fails in every run is broken. Both
//! fail the report, so a retry can never hide them.
//!
//! The input is the plain libtest output rather than JUnit: libtest's JUnit formatter is
//! nightly-only, and nextest would run every test in its own process, which multiplies the
//! PG 19 containers the suites share through one `OnceLock` per test binary.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use crate::CiError;

/// Outcome libtest printed for one test in one run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestOutcome {
    /// `test name ... ok`.
    Passed,
    /// `test name ... FAILED`.
    Failed,
    /// `test name ... ignored` (zero-skip rejects these separately).
    Ignored,
}

/// A test identified by its test binary (the `Running ...` / `Doc-tests ...` header,
/// unique within one build) and its libtest name.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct TestId {
    /// Test binary header, for example `tests/smoke.rs (target/debug/deps/smoke-0a1b)`.
    pub binary: String,
    /// libtest test path, for example `ledger::posting_is_balanced`.
    pub name: String,
}

/// Outcomes of every test reported in one run.
pub type RunOutcomes = BTreeMap<TestId, TestOutcome>;

/// Per-test tally across all runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestTally {
    /// The test.
    pub id: TestId,
    /// Runs in which it passed.
    pub passed: usize,
    /// Runs in which it failed.
    pub failed: usize,
    /// Runs in which it did not report at all (its binary crashed or stopped early).
    pub absent: usize,
}

/// Classified result of repeated runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlakyReport {
    /// Number of runs compared.
    pub runs: usize,
    /// Tests that reported at least once and were not ignored.
    pub tests: usize,
    /// Passed in some runs and failed or went missing in others.
    pub flaky: Vec<TestTally>,
    /// Never passed and failed at least once.
    pub broken: Vec<TestTally>,
}

impl FlakyReport {
    /// Whether every test behaved the same way and passed in every run.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.flaky.is_empty() && self.broken.is_empty()
    }

    /// Markdown for the GitHub job summary.
    #[must_use]
    pub fn to_markdown(&self) -> String {
        let mut out = format!(
            "### Flaky-test report\n\n{} tests compared over {} runs without retries: {} flaky, {} broken.\n",
            self.tests,
            self.runs,
            self.flaky.len(),
            self.broken.len()
        );
        for (title, rows) in [("Flaky", &self.flaky), ("Broken", &self.broken)] {
            if rows.is_empty() {
                continue;
            }
            let _ = write!(
                out,
                "\n#### {title}\n\n| test | binary | passed | failed | absent |\n|---|---|---|---|---|\n"
            );
            for t in rows {
                let _ = writeln!(
                    out,
                    "| `{}` | `{}` | {} | {} | {} |",
                    t.id.name, t.id.binary, t.passed, t.failed, t.absent
                );
            }
        }
        out
    }
}

/// Parses one run's `cargo test` output (any number of test binaries).
///
/// # Errors
/// Returns [`CiError::FlakyTests`] when the log reports no test at all, which means the
/// run never got to the tests (a build failure, for example).
pub fn parse_cargo_test_log(log: &str) -> Result<RunOutcomes, CiError> {
    let mut outcomes = RunOutcomes::new();
    let mut binary: Option<String> = None;
    for line in log.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Running ") {
            binary = Some(rest.to_owned());
            continue;
        }
        if trimmed.starts_with("Doc-tests ") {
            binary = Some(trimmed.to_owned());
            continue;
        }
        let (Some(current), Some((name, outcome))) = (binary.as_ref(), parse_test_line(line))
        else {
            continue;
        };
        let id = TestId {
            binary: current.clone(),
            name: name.to_owned(),
        };
        // A name can repeat only if libtest itself reported it twice; keep the worst.
        let merged = match outcomes.get(&id) {
            Some(TestOutcome::Failed) => TestOutcome::Failed,
            _ => outcome,
        };
        outcomes.insert(id, merged);
    }
    if outcomes.is_empty() {
        return Err(CiError::FlakyTests(
            "a run log reports no test results".to_owned(),
        ));
    }
    Ok(outcomes)
}

/// Parses `test <name> ... ok|FAILED|ignored[, reason]` (libtest's pretty format).
fn parse_test_line(line: &str) -> Option<(&str, TestOutcome)> {
    let rest = line.strip_prefix("test ")?;
    let (name, result) = rest.rsplit_once(" ... ")?;
    let outcome = match result.split(',').next()?.trim() {
        "ok" => TestOutcome::Passed,
        "FAILED" => TestOutcome::Failed,
        "ignored" => TestOutcome::Ignored,
        _ => return None,
    };
    Some((name, outcome))
}

/// Compares the runs test by test.
///
/// # Errors
/// Returns [`CiError::InvalidArgs`] for fewer than two runs, which cannot show flakiness.
pub fn build_report(runs: &[RunOutcomes]) -> Result<FlakyReport, CiError> {
    if runs.len() < 2 {
        return Err(CiError::InvalidArgs(
            "flaky-report needs at least two run logs".to_owned(),
        ));
    }
    let ids: BTreeSet<&TestId> = runs
        .iter()
        .flat_map(|run| {
            run.iter()
                .filter(|(_, outcome)| **outcome != TestOutcome::Ignored)
                .map(|(id, _)| id)
        })
        .collect();
    let mut report = FlakyReport {
        runs: runs.len(),
        tests: ids.len(),
        flaky: Vec::new(),
        broken: Vec::new(),
    };
    for id in ids {
        let mut tally = TestTally {
            id: id.clone(),
            passed: 0,
            failed: 0,
            absent: 0,
        };
        for run in runs {
            match run.get(id) {
                Some(TestOutcome::Passed) => tally.passed += 1,
                Some(TestOutcome::Failed) => tally.failed += 1,
                Some(TestOutcome::Ignored) | None => tally.absent += 1,
            }
        }
        if tally.passed == 0 {
            report.broken.push(tally);
        } else if tally.passed < runs.len() {
            report.flaky.push(tally);
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUN: &str = "\
     Running unittests src/lib.rs (target/debug/deps/aifina_core-0a1b)

running 3 tests
test money::adds ... ok
test money::rounds ... FAILED
test fx::skipped ... ignored, needs network

     Running tests/smoke.rs (target/debug/deps/smoke-9f8e)
test money::adds ... ok
   Doc-tests aifina_core
test src/lib.rs - Money (line 10) ... ok
test result: FAILED. 4 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out
";

    fn id(binary: &str, name: &str) -> TestId {
        TestId {
            binary: binary.to_owned(),
            name: name.to_owned(),
        }
    }

    #[test]
    fn parses_outcomes_per_binary() -> Result<(), CiError> {
        let run = parse_cargo_test_log(RUN)?;
        let lib = "unittests src/lib.rs (target/debug/deps/aifina_core-0a1b)";
        assert_eq!(run.len(), 5);
        assert_eq!(run[&id(lib, "money::adds")], TestOutcome::Passed);
        assert_eq!(run[&id(lib, "money::rounds")], TestOutcome::Failed);
        assert_eq!(run[&id(lib, "fx::skipped")], TestOutcome::Ignored);
        let smoke = "tests/smoke.rs (target/debug/deps/smoke-9f8e)";
        assert_eq!(run[&id(smoke, "money::adds")], TestOutcome::Passed);
        let doc = id("Doc-tests aifina_core", "src/lib.rs - Money (line 10)");
        assert_eq!(run[&doc], TestOutcome::Passed);
        Ok(())
    }

    #[test]
    fn a_log_without_results_is_an_error() {
        assert!(parse_cargo_test_log("error[E0425]: cannot find value").is_err());
    }

    #[test]
    fn classifies_flaky_broken_and_missing_tests() -> Result<(), CiError> {
        let first = parse_cargo_test_log(RUN)?;
        let second = parse_cargo_test_log(
            "     Running unittests src/lib.rs (target/debug/deps/aifina_core-0a1b)\n\
             test money::adds ... FAILED\n\
             test money::rounds ... FAILED\n",
        )?;
        let report = build_report(&[first, second])?;
        assert_eq!(report.tests, 4);
        let flaky: Vec<_> = report.flaky.iter().map(|t| t.id.name.as_str()).collect();
        // money::adds failed once; the smoke and doc tests went missing in the second run.
        assert_eq!(
            flaky,
            ["src/lib.rs - Money (line 10)", "money::adds", "money::adds"]
        );
        assert_eq!(report.broken.len(), 1);
        assert_eq!(report.broken[0].id.name, "money::rounds");
        assert_eq!(report.broken[0].failed, 2);
        assert!(!report.is_clean());
        assert!(report.to_markdown().contains("| `money::rounds` |"));
        Ok(())
    }

    #[test]
    fn identical_green_runs_are_clean() -> Result<(), CiError> {
        let run = parse_cargo_test_log("     Running x\ntest a ... ok\n")?;
        let report = build_report(&[run.clone(), run])?;
        assert!(report.is_clean());
        assert_eq!(report.tests, 1);
        Ok(())
    }

    #[test]
    fn a_single_run_is_rejected() -> Result<(), CiError> {
        let run = parse_cargo_test_log("     Running x\ntest a ... ok\n")?;
        assert!(build_report(&[run]).is_err());
        Ok(())
    }
}
