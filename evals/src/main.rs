//! `drawboy-evals [--list] [FILTER…]` — run the behavioral evals whose ids contain a filter (all
//! of them without one) against the provider `DRAWBOY_*` configures, graded by the one
//! `DRAWBOY_JUDGE_*` configures (the same provider when unset). Exits non-zero when a case fails.

use std::process::ExitCode;

use drawboy::AssistantConfig;
use drawboy_evals::{Case, Evaluator, Report, cases};
use tracing_subscriber::EnvFilter;

fn print(report: &Report) {
    let usage = &report.usage;
    println!(
        "{} {:<24} {:>6.1} s {:>8} in ({} cached) {:>6} out",
        if report.passed() { "PASS" } else { "FAIL" },
        report.id,
        report.elapsed.as_secs_f64(),
        usage.prompt_tokens(),
        usage.cache_read,
        usage.output,
    );
    if let Some(error) = &report.error {
        println!("     could not run: {error}");
    }
    for check in report.checks.iter().filter(|check| !check.passed) {
        println!("     x {} — {}", check.name, check.detail);
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    // Configuration mistakes surface as warnings (an unknown provider, a bad setting).
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()))
        .init();
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let catalog = cases::catalog();
    if arguments.iter().any(|argument| argument == "--list") {
        for case in &catalog {
            println!("{:<24} {}", case.id(), case.summary());
        }
        return ExitCode::SUCCESS;
    }
    let Some(subject) = AssistantConfig::from_env("DRAWBOY") else {
        eprintln!(
            "No provider: set DRAWBOY_PROVIDER, DRAWBOY_API_KEY, and optionally DRAWBOY_MODEL \
             (and DRAWBOY_JUDGE_* for a separate judge)."
        );
        return ExitCode::from(2);
    };
    let judge = AssistantConfig::from_env("DRAWBOY_JUDGE").unwrap_or_else(|| subject.clone());
    println!(
        "subject {} / {} — judge {} / {}",
        subject.kind.id(),
        subject.model,
        judge.kind.id(),
        judge.model
    );
    let evaluator = Evaluator::new(subject, judge);
    let selected: Vec<&Case> = catalog
        .iter()
        .filter(|case| {
            arguments.is_empty()
                || arguments
                    .iter()
                    .any(|filter| case.id().contains(filter.as_str()))
        })
        .collect();
    let mut failed = 0;
    for case in &selected {
        let report = evaluator.run(case).await;
        print(&report);
        if !report.passed() {
            failed += 1;
        }
    }
    println!(
        "{} of {} cases passed",
        selected.len() - failed,
        selected.len()
    );
    if failed == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
