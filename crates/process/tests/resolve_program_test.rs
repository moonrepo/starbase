#![cfg(unix)]

// A binary that runs without a shell is resolved to an absolute path when
// the child's `PATH` differs from this process's own, so the standard
// library can spawn it with `posix_spawn` instead of `fork` + `exec`.
// https://github.com/moonrepo/moon/issues/2834

use starbase_console::{Console, EmptyReporter};
use starbase_process::find_command_on_path;
use starbase_sandbox::{Sandbox, create_empty_sandbox};
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;

type Command = starbase_process::Command<EmptyReporter>;

fn create_bin(sandbox: &Sandbox, name: &str, mode: u32) -> PathBuf {
    sandbox.create_file(name, format!("#!/bin/sh\necho {name}\n"));

    let path = sandbox.path().join(name);

    fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();

    path
}

fn get_program(command: &Command) -> OsString {
    command
        .create_sync_command()
        .unwrap()
        .get_program()
        .to_os_string()
}

mod create_sync_command {
    use super::*;

    #[test]
    fn resolves_a_binary_through_lookup_paths() {
        let sandbox = create_empty_sandbox();
        let bin = create_bin(&sandbox, "bin/tool", 0o755);

        let mut command = Command::new("tool");
        command
            .no_shell()
            .prepend_paths([sandbox.path().join("bin")]);

        assert_eq!(get_program(&command), bin);
    }

    #[test]
    fn resolves_a_binary_through_an_explicit_path() {
        let sandbox = create_empty_sandbox();
        let bin = create_bin(&sandbox, "bin/tool", 0o755);

        let mut command = Command::new("tool");
        command.no_shell().env("PATH", sandbox.path().join("bin"));

        assert_eq!(get_program(&command), bin);
    }

    #[test]
    fn follows_the_lookup_path_order() {
        let sandbox = create_empty_sandbox();
        let first = create_bin(&sandbox, "a/tool", 0o755);
        create_bin(&sandbox, "b/tool", 0o755);

        let mut command = Command::new("tool");
        command
            .no_shell()
            .prepend_paths([sandbox.path().join("a"), sandbox.path().join("b")]);

        assert_eq!(get_program(&command), first);
    }

    #[test]
    fn skips_files_that_arent_executable() {
        let sandbox = create_empty_sandbox();
        create_bin(&sandbox, "a/tool", 0o644);
        let second = create_bin(&sandbox, "b/tool", 0o755);

        let mut command = Command::new("tool");
        command
            .no_shell()
            .prepend_paths([sandbox.path().join("a"), sandbox.path().join("b")]);

        assert_eq!(get_program(&command), second);
    }

    #[test]
    fn skips_directories() {
        let sandbox = create_empty_sandbox();
        fs::create_dir_all(sandbox.path().join("a/tool")).unwrap();
        let second = create_bin(&sandbox, "b/tool", 0o755);

        let mut command = Command::new("tool");
        command
            .no_shell()
            .prepend_paths([sandbox.path().join("a"), sandbox.path().join("b")]);

        assert_eq!(get_program(&command), second);
    }

    #[test]
    fn resolves_relative_lookup_paths_against_the_working_dir() {
        let sandbox = create_empty_sandbox();
        let bin = create_bin(&sandbox, "bin/tool", 0o755);

        let mut command = Command::new("tool");
        command
            .no_shell()
            .cwd(sandbox.path())
            .prepend_paths(["bin"]);

        assert_eq!(get_program(&command), bin);
    }

    #[test]
    fn resolves_a_relative_binary_against_the_working_dir() {
        let sandbox = create_empty_sandbox();
        let bin = create_bin(&sandbox, "bin/tool", 0o755);

        let mut command = Command::new("./bin/tool");
        command.no_shell().cwd(sandbox.path());

        assert_eq!(get_program(&command), bin);
    }

    #[test]
    fn keeps_a_relative_binary_without_a_working_dir() {
        let mut command = Command::new("./bin/tool");
        command.no_shell();

        assert_eq!(get_program(&command), "./bin/tool");
    }

    #[test]
    fn keeps_an_absolute_binary() {
        let sandbox = create_empty_sandbox();
        let bin = create_bin(&sandbox, "bin/tool", 0o755);

        let mut command = Command::new(&bin);
        command
            .no_shell()
            .cwd(sandbox.path())
            .prepend_paths(["/other"]);

        assert_eq!(get_program(&command), bin);
    }

    #[test]
    fn keeps_a_bare_binary_when_the_path_is_inherited() {
        let sandbox = create_empty_sandbox();
        create_bin(&sandbox, "tool", 0o755);

        // `posix_spawnp` searches this process's own `PATH` without forking
        let mut command = Command::new("tool");
        command.no_shell().cwd(sandbox.path());

        assert_eq!(get_program(&command), "tool");
    }

    #[test]
    fn keeps_a_bare_binary_when_the_path_is_removed() {
        let sandbox = create_empty_sandbox();

        let mut command = Command::new("tool");
        command
            .no_shell()
            .prepend_paths([sandbox.path()])
            .env_remove("PATH");

        assert_eq!(get_program(&command), "tool");
    }

    #[test]
    fn keeps_a_bare_binary_that_cant_be_found() {
        let sandbox = create_empty_sandbox();

        // Spawning then fails with the same error as before
        let mut command = Command::new("starbase-missing-binary");
        command.no_shell().prepend_paths([sandbox.path()]);

        assert_eq!(get_program(&command), "starbase-missing-binary");
    }

    #[test]
    fn doesnt_resolve_the_binary_within_a_shell() {
        let sandbox = create_empty_sandbox();
        create_bin(&sandbox, "bin/tool", 0o755);

        let mut command = Command::new("tool");
        command
            .set_shell(starbase_process::ShellType::Sh)
            .prepend_paths([sandbox.path().join("bin")]);

        let sync = command.create_sync_command().unwrap();
        let args = sync.get_args().collect::<Vec<_>>();

        assert_eq!(args, ["-c", "tool"]);
    }
}

// Files that don't exist, like `shared/tool`, are remembered for the whole
// process, and skipped for every `PATH` that includes their directory.
mod cache {
    use super::*;

    fn create_command(paths: &[PathBuf]) -> Command {
        let mut command = Command::new("tool");
        command.no_shell().prepend_paths(paths);
        command
    }

    #[test]
    fn skips_checked_dirs_across_lookup_paths() {
        let sandbox = create_empty_sandbox();
        let bin = create_bin(&sandbox, "last/tool", 0o755);

        let get_program_for = |project: &str| {
            get_program(&create_command(&[
                sandbox.path().join(project),
                sandbox.path().join("shared"),
                sandbox.path().join("last"),
            ]))
        };

        assert_eq!(get_program_for("a"), bin);

        // Checking the shared directory again would find this one first
        create_bin(&sandbox, "shared/tool", 0o755);

        assert_eq!(get_program_for("b"), bin);

        // But a directory that hasn't been checked is
        let own = create_bin(&sandbox, "c/tool", 0o755);

        assert_eq!(get_program_for("c"), own);
    }

    #[test]
    fn checks_the_same_dirs_for_another_binary() {
        let sandbox = create_empty_sandbox();
        let paths = [sandbox.path().join("a"), sandbox.path().join("b")];
        let tool = create_bin(&sandbox, "b/tool", 0o755);
        let other = create_bin(&sandbox, "a/other", 0o755);
        create_bin(&sandbox, "b/other", 0o755);

        // Missing from `a`, which must not hide the other binary in it
        assert_eq!(get_program(&create_command(&paths)), tool);

        let mut command = create_command(&paths);
        command.set_bin("other");

        assert_eq!(get_program(&command), other);
    }

    #[test]
    fn falls_back_when_a_resolved_binary_is_removed() {
        let sandbox = create_empty_sandbox();
        let paths = [sandbox.path().join("a"), sandbox.path().join("b")];
        let first = create_bin(&sandbox, "a/tool", 0o755);
        let second = create_bin(&sandbox, "b/tool", 0o755);

        assert_eq!(get_program(&create_command(&paths)), first);

        fs::remove_file(first).unwrap();

        assert_eq!(get_program(&create_command(&paths)), second);
    }

    #[test]
    fn doesnt_share_a_binary_between_lookup_paths() {
        let sandbox = create_empty_sandbox();
        let a = create_bin(&sandbox, "a/tool", 0o755);
        let b = create_bin(&sandbox, "b/tool", 0o755);
        let a_paths = [sandbox.path().join("a")];
        let b_paths = [sandbox.path().join("b")];
        let both_paths = [sandbox.path().join("b"), sandbox.path().join("a")];

        // Twice, so that the second round reads from the cache
        for _ in 0..2 {
            assert_eq!(get_program(&create_command(&a_paths)), a);
            assert_eq!(get_program(&create_command(&b_paths)), b);
            assert_eq!(get_program(&create_command(&both_paths)), b);
        }
    }

    #[test]
    fn doesnt_share_relative_dirs_between_working_dirs() {
        let sandbox = create_empty_sandbox();
        let last = create_bin(&sandbox, "last/tool", 0o755);
        let own = create_bin(&sandbox, "b/bin/tool", 0o755);

        let get_program_in = |dir: &str| {
            let mut command = create_command(&["bin".into(), sandbox.path().join("last")]);
            command.cwd(sandbox.path().join(dir));

            get_program(&command)
        };

        // Missing from `a/bin`, but not from `b/bin`
        assert_eq!(get_program_in("a"), last);
        assert_eq!(get_program_in("b"), own);
    }

    #[test]
    fn doesnt_share_a_binary_with_an_inherited_or_removed_path() {
        let sandbox = create_empty_sandbox();
        let bin = create_bin(&sandbox, "bin/tool", 0o755);
        let paths = [sandbox.path().join("bin")];

        assert_eq!(get_program(&create_command(&paths)), bin);

        let inherited = create_command(&[]);

        assert_eq!(get_program(&inherited), "tool");

        let mut removed = create_command(&paths);
        removed.env_remove("PATH");

        assert_eq!(get_program(&removed), "tool");
    }

    #[test]
    fn finds_a_binary_installed_after_it_was_missing() {
        let sandbox = create_empty_sandbox();
        let paths = [sandbox.path().join("bin")];

        assert_eq!(get_program(&create_command(&paths)), "tool");

        let bin = create_bin(&sandbox, "bin/tool", 0o755);

        assert_eq!(get_program(&create_command(&paths)), bin);
    }
}

mod exec {
    use super::*;

    fn create_command(bin: &str, sandbox: &Sandbox) -> Command {
        let mut command = Command::new(bin);
        command.no_shell();
        command.prepend_paths([sandbox.path().join("bin")]);
        command.set_console(Console::new_testing());
        command
    }

    #[tokio::test]
    async fn runs_a_binary_from_lookup_paths() {
        let sandbox = create_empty_sandbox();
        create_bin(&sandbox, "bin/tool", 0o755);

        let output = create_command("tool", &sandbox)
            .exec_capture_output()
            .await
            .unwrap();

        assert_eq!(output.stdout_trimmed(), "bin/tool");
    }

    #[tokio::test]
    async fn keeps_the_given_name_as_the_first_arg() {
        let sandbox = create_empty_sandbox();
        fs::create_dir_all(sandbox.path().join("bin")).unwrap();
        symlink(
            find_command_on_path("sh").unwrap(),
            sandbox.path().join("bin/tool"),
        )
        .unwrap();

        // `sh -c` reports its own `argv[0]` as `$0`
        let output = create_command("tool", &sandbox)
            .args(["-c", "printf '%s' \"$0\""])
            .exec_capture_output()
            .await
            .unwrap();

        assert_eq!(output.stdout_trimmed(), "tool");
    }

    #[tokio::test]
    async fn fails_for_a_binary_that_cant_be_found() {
        let sandbox = create_empty_sandbox();

        let error = create_command("starbase-missing-binary", &sandbox)
            .exec_capture_output()
            .await
            .unwrap_err();

        assert!(error.to_string().contains("starbase-missing-binary"));
    }
}
