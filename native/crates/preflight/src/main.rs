//! `commandeer-preflight.exe`: installer-only fail-closed preflight entrypoint.
//!
//! It never compiles or links into the GPUI application. See README.md for the
//! NSIS CLI contract and verified boundaries.

use std::env;
use std::process::ExitCode;

use commandeer_preflight::{
    ReportDocument, WebView2Extractor, current_time_ms, parse_cli, run_preflight, write_report,
};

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

    match run_preflight(&config, &extractor, now_ms) {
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
