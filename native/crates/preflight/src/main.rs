#![cfg_attr(not(test), windows_subsystem = "windows")]
//! `commandeer-preflight.exe`: installer-only fail-closed preflight entrypoint.
//!
//! It never compiles or links into the GPUI application. See README.md for the
//! NSIS CLI contract and verified boundaries.

use std::env;
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};

use commandeer_preflight::{
    PreflightError, ReportDocument, WebView2Extractor, current_time_ms, parse_cli, run_preflight,
    write_report,
};

/// The installer closes the old app first, but its WebView2 child processes can
/// release the preference store slightly later.
const PROFILE_LOCK_WAIT: Duration = Duration::from_secs(10);
const PROFILE_LOCK_RETRY: Duration = Duration::from_millis(250);

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let parsed = match parse_cli(args) {
        Ok(parsed) => parsed,
        Err(error) => {
            eprintln!("commandeer-preflight: {error}");
            return ExitCode::from(error.exit_code() as u8);
        }
    };
    if parsed.help {
        print!("{}", commandeer_preflight::config::usage_text());
        return ExitCode::SUCCESS;
    }
    if parsed.version {
        println!("commandeer-preflight {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }

    let config = match parsed.resolve() {
        Ok(config) => config,
        Err(error) => {
            // Never write a report when configuration/path validation fails:
            // an unvalidated report path could point into the legacy profile,
            // state or export files owned by another component.
            eprintln!("commandeer-preflight: {error}");
            return ExitCode::from(error.exit_code() as u8);
        }
    };
    let now_ms = parsed.now_ms.unwrap_or_else(current_time_ms);
    let extractor = WebView2Extractor::default();

    // A locked profile fails before anything is written, so retrying is safe.
    let deadline = Instant::now() + PROFILE_LOCK_WAIT;
    let result = loop {
        match run_preflight(&config, &extractor, now_ms) {
            Err(PreflightError::ProfileLocked { .. }) if Instant::now() < deadline => {
                thread::sleep(PROFILE_LOCK_RETRY);
            }
            result => break result,
        }
    };
    match result {
        Ok(report) => {
            let document = ReportDocument::success(&config, now_ms, &report);
            if let Some(report_path) = &config.report_path
                && let Err(error) = write_report(report_path, &document)
            {
                eprintln!("commandeer-preflight: {error}");
                return ExitCode::from(error.exit_code() as u8);
            }
            println!(
                "Commandeer migration preflight succeeded ({}).",
                report.action.as_str()
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            if let Some(report_path) = &config.report_path {
                let document = ReportDocument::failure(&config, now_ms, &error);
                if let Err(report_error) = write_report(report_path, &document) {
                    eprintln!("commandeer-preflight: {report_error}");
                }
            }
            eprintln!("commandeer-preflight: {error}");
            ExitCode::from(error.exit_code() as u8)
        }
    }
}
