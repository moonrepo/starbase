#![cfg(feature = "tracing")]

use starbase::tracing::{LogFileRotation, TracingOptions, debug, info, setup_tracing};
use std::path::Path;
use std::process::Command;
use std::{env, fs};

// Tracing can only be set up once per process, so the tests below run this in
// a process of its own
#[test]
#[ignore = "only runs from the other tests"]
fn child() {
    let mut options = TracingOptions {
        log_file: env::var_os("TEST_LOG_FILE").map(Into::into),
        log_file_rotation: LogFileRotation { max_files: 0 },
        ..TracingOptions::default()
    };

    if env::var_os("TEST_NO_STDERR").is_some() {
        options.log_stderr = false;
    }

    let _guard = setup_tracing(options).unwrap();

    info!("shown");
    debug!("hidden");
}

/// Returns what was logged to stderr and to the log file.
fn run_child(name: &str, envs: &[(&str, &str)]) -> (String, String) {
    let log_file = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);

    let output = Command::new(env::current_exe().unwrap())
        .args(["--exact", "child", "--ignored", "--nocapture"])
        .env_remove("STARBASE_LOG")
        .env("TEST_LOG_FILE", &log_file)
        .envs(envs.iter().copied())
        .output()
        .unwrap();

    assert!(output.status.success());

    (
        String::from_utf8(output.stderr).unwrap(),
        fs::read_to_string(log_file).unwrap(),
    )
}

#[test]
fn logs_to_stderr_and_the_log_file() {
    let (stderr, file) = run_child("stderr-and-file.log", &[]);

    for logs in [stderr, file] {
        assert!(logs.contains("shown"));
        assert!(!logs.contains("hidden"));
    }
}

#[test]
fn only_logs_to_the_log_file_without_stderr() {
    let (stderr, file) = run_child("only-file.log", &[("TEST_NO_STDERR", "1")]);

    assert_eq!(stderr, "");
    assert!(file.contains("shown"));
    assert!(!file.contains("hidden"));
}
