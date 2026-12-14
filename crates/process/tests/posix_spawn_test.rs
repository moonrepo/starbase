// The standard library only spawns with `posix_spawn` on some platforms,
// and falls back to `fork` + `exec` everywhere else.
#![cfg(any(target_os = "linux", target_os = "macos"))]

// Forks are counted with a `pthread_atfork` handler, which `fork` runs in
// this process and `posix_spawn` doesn't. This file holds a single test, so
// that no other test can fork at the same time.
// https://github.com/moonrepo/moon/issues/2834

use starbase_console::EmptyReporter;
use starbase_sandbox::create_empty_sandbox;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicUsize, Ordering};

type Command = starbase_process::Command<EmptyReporter>;

static FORKS: AtomicUsize = AtomicUsize::new(0);

unsafe extern "C" fn count_fork() {
    FORKS.fetch_add(1, Ordering::SeqCst);
}

fn count_forks(command: &Command) -> usize {
    let before = FORKS.load(Ordering::SeqCst);
    let _ = command.create_sync_command().unwrap().status();

    FORKS.load(Ordering::SeqCst) - before
}

#[test]
fn spawns_binaries_without_forking() {
    assert_eq!(
        unsafe { libc::pthread_atfork(Some(count_fork), None, None) },
        0
    );

    let sandbox = create_empty_sandbox();
    sandbox.create_file("bin/tool", "#!/bin/sh\nexit 0\n");

    fs::set_permissions(
        sandbox.path().join("bin/tool"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();

    // A binary that can't be found is left for `execvp` to search, which
    // forks, and shows the handler counts
    let mut command = Command::new("starbase-missing-binary");
    command
        .no_shell()
        .prepend_paths([sandbox.path().join("bin")]);

    assert_eq!(count_forks(&command), 1);

    // A bare binary looked up through a `PATH` of the child's own
    let mut command = Command::new("tool");
    command
        .no_shell()
        .cwd(sandbox.path())
        .prepend_paths([sandbox.path().join("bin")]);

    assert_eq!(count_forks(&command), 0);

    // A relative binary within a working directory
    let mut command = Command::new("./bin/tool");
    command.no_shell().cwd(sandbox.path());

    assert_eq!(count_forks(&command), 0);
}
