use starbase_console::{ConsoleStream, ConsoleStreamType};
use std::env;
use std::process::Command;

// Writes to the real stdout, so the test below runs this in a process of its own
#[test]
#[ignore = "only runs from the other test"]
fn child() {
    let stream = ConsoleStream::new(ConsoleStreamType::Stdout);

    print!("[printed]");
    stream.write("[written]").unwrap();
    stream.flush().unwrap();

    // Doesn't flush stdout, unlike `std::process::exit()`
    unsafe { libc::_exit(0) };
}

#[test]
fn flushes_partial_lines() {
    let output = Command::new(env::current_exe().unwrap())
        .args(["--exact", "child", "--ignored", "--nocapture"])
        .output()
        .unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();

    assert!(stdout.ends_with("[printed][written]"), "{stdout}");
}
