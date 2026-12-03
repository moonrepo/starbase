// End-to-end tests for literal environment values. Each test renders
// `format_env_set_literal` and `format_path_set_literal` for values full of
// shell syntax, runs the result through the real shell binary, and asserts
// that the shell set every variable to the exact value, and ran nothing.
//
// A test is skipped when its shell is not installed, unless the shell is
// listed in the `STARBASE_REQUIRED_SHELLS` environment variable, like the
// other E2E suites.

#![cfg(unix)]

use starbase_sandbox::{Sandbox, create_empty_sandbox};
use starbase_shell::ShellType;
use std::fs;
use std::io;
use std::process::Command;

const VALUES: &[&str] = &[
    "plain",
    "",
    "with space",
    "x;touch pwned;?",
    "https://example.com/cb?a=1&b=2",
    "$HOME",
    "${HOME}",
    "$(touch pwned)",
    "`touch pwned`",
    "(touch pwned)",
    "{touch pwned}",
    "%(touch pwned)",
    "@(touch pwned)",
    "$env.HOME $E:HOME $ENV.HOME ${env::HOME} $env:HOME",
    "it's",
    "\"quoted\"",
    "both ' and \"",
    "back\\slash\\",
    "\\n is not a newline",
    "line\nbreak",
    "tab\there",
    "carriage\rreturn",
    "*",
    "?",
    "[a]",
    "~",
    "~/path",
    "{a,b}",
    "#comment",
    "!!",
    "-n",
    "a=b",
    "unicode é ‘smart’ “quotes”",
];

// No `~` or `$HOME` entries: nu expands `~` within `PATH` entries, and xonsh
// both, when they read the variable, whatever its quoting was
const PATHS: &[&str] = &[
    "/with space",
    "/x;touch pwned;?",
    "/$(touch pwned)",
    "/`touch pwned`",
    "/it's",
    "/\"quoted\"",
    "/{a,b}",
];

struct Case {
    shell: ShellType,
    bin: &'static str,
    args: &'static [&'static str],
    extension: &'static str,
}

fn run_case(case: Case) {
    let shell = case.shell.build();
    let sandbox = create_empty_sandbox();

    sandbox.create_file("dump.sh", "printf '%s' \"$E2E_VALUE\" > \"out-$1.txt\"\n");
    sandbox.create_file("dump-path.sh", "printf '%s' \"$PATH\" > out-path.txt\n");

    let mut script = vec![];

    for (index, value) in VALUES.iter().enumerate() {
        script.push(shell.format_env_set_literal("E2E_VALUE", value));
        script.push(format!("sh ./dump.sh {index}"));
    }

    let paths = PATHS
        .iter()
        .map(|path| path.to_string())
        .collect::<Vec<_>>();

    // `PATH` no longer finds `sh` after this
    script.push(shell.format_path_set_literal(&paths));
    script.push("/bin/sh ./dump-path.sh".into());

    let file = format!("test.{}", case.extension);
    sandbox.create_file(&file, format!("{}\n", script.join("\n")));

    if !run_script(&sandbox, case.bin, case.args, &file) {
        return;
    }

    for (index, value) in VALUES.iter().enumerate() {
        let output = fs::read_to_string(sandbox.path().join(format!("out-{index}.txt")))
            .unwrap_or_else(|_| panic!("{} didn't set {value:?}", case.bin));

        assert_eq!(&output, value, "{}", case.bin);
    }

    assert_eq!(
        fs::read_to_string(sandbox.path().join("out-path.txt")).unwrap(),
        PATHS.join(":"),
        "{}",
        case.bin
    );

    assert!(
        !sandbox.path().join("pwned").exists(),
        "{} ran a command within a value",
        case.bin
    );
}

fn run_script(sandbox: &Sandbox, bin: &str, args: &[&str], file: &str) -> bool {
    match Command::new(bin)
        .args(args)
        .arg(file)
        .current_dir(sandbox.path())
        // Keep the shell away from the real profile and history
        .env("HOME", sandbox.path())
        .env_remove("E2E_VALUE")
        .output()
    {
        Ok(output) => {
            assert!(
                output.status.success(),
                "{bin} exited with {:?}\nstdout:\n{}\nstderr:\n{}",
                output.status.code(),
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr),
            );

            true
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let required = std::env::var("STARBASE_REQUIRED_SHELLS").unwrap_or_default();

            if required.split(',').any(|name| name.trim() == bin) {
                panic!("{bin} is required for E2E tests but was not found on PATH");
            }

            println!("{bin} not found on PATH, skipping");

            false
        }
        Err(error) => panic!("failed to execute {bin}: {error}"),
    }
}

#[test]
fn bash_sets_literal_values() {
    run_case(Case {
        shell: ShellType::Bash,
        bin: "bash",
        args: &[],
        extension: "sh",
    });
}

#[test]
fn zsh_sets_literal_values() {
    run_case(Case {
        shell: ShellType::Zsh,
        bin: "zsh",
        args: &["-f"],
        extension: "zsh",
    });
}

#[test]
fn sh_sets_literal_values() {
    run_case(Case {
        shell: ShellType::Sh,
        bin: "sh",
        args: &[],
        extension: "sh",
    });
}

#[test]
fn dash_sets_literal_values() {
    run_case(Case {
        shell: ShellType::Dash,
        bin: "dash",
        args: &[],
        extension: "sh",
    });
}

#[test]
fn ash_sets_literal_values() {
    run_case(Case {
        shell: ShellType::Ash,
        bin: "ash",
        args: &[],
        extension: "sh",
    });
}

#[test]
fn fish_sets_literal_values() {
    run_case(Case {
        shell: ShellType::Fish,
        bin: "fish",
        args: &["--no-config"],
        extension: "fish",
    });
}

#[test]
fn elvish_sets_literal_values() {
    run_case(Case {
        shell: ShellType::Elvish,
        bin: "elvish",
        args: &["-norc"],
        extension: "elv",
    });
}

#[test]
fn nu_sets_literal_values() {
    run_case(Case {
        shell: ShellType::Nu,
        bin: "nu",
        args: &["--no-config-file"],
        extension: "nu",
    });
}

#[test]
fn xonsh_sets_literal_values() {
    run_case(Case {
        shell: ShellType::Xonsh,
        bin: "xonsh",
        args: &["--no-rc"],
        extension: "xsh",
    });
}

#[test]
fn murex_sets_literal_values() {
    run_case(Case {
        shell: ShellType::Murex,
        bin: "murex",
        args: &[],
        extension: "mx",
    });
}

#[test]
fn pwsh_sets_literal_values() {
    run_case(Case {
        shell: ShellType::Pwsh,
        bin: "pwsh",
        args: &["-NoLogo", "-NoProfile", "-NonInteractive", "-File"],
        extension: "ps1",
    });
}
