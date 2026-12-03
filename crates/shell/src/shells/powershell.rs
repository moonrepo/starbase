use super::Shell;
use crate::helpers::{
    ProfileSet, get_env_key_native, get_env_var_regex, indent_lines, normalize_newlines,
    render_template,
};
use crate::hooks::*;
use crate::quoter::*;
use base64::Engine;
use shell_quote::Quotable;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Command;

// On Unix, arguments are passed to a command using `argv` (a list of strings),
// and do not need to be quoted/escaped because they are never joined into a string.
// On Windows (sigh), arguments are passed to a command using `GetCommandLineW`
// (a single string), and so they need to be quoted/escaped properly to ensure they
// are parsed correctly by the receiving process.
//
// Internally Rust will join all arguments into a string and attempt to quote/escape
// them, which is documented here:
// https://github.com/rust-lang/rust/blob/main/library/std/src/sys/process/windows.rs#L859
//
// The quoting/escaping rules for each argument is documented here:
// https://github.com/rust-lang/rust/blob/main/library/std/src/sys/args/windows.rs#L173
//
// Let's demonstrate this. If we have the executable `echo` and the arguments
// `["hello world", "foo"]`, Rust will join them into this string:
//
//     echo "hello world" foo
//
// The last argument is not quoted because it does not contain any spaces, but the first
// argument is quoted because it contains a space. This makes sense when the command is
// NOT run in a shell, because when we do run in a shell, we need to join the command line
// into a single string ourselves, and then pass it as an argument to the shell.
//
// For example, using the same command above, if we want to run it in PowerShell, we need
// to join it and the executable is now `pwsh` and the arguments are now
// `["-c", "echo \"hello world\" foo"]`. This makes sense, but now we're in another
// layer of quoting/escaping, which can be difficult to get right.
//
// Internally Rust will join them into this string:
//
//     pwsh -c "echo \"hello world\" foo"
//
// But what happens when we have multiple nested quotes, each with their own escaping, and
// then Rust applies even more quoting/escaping on top of that? It becomes a nightmare.
// I have spent WAY too much time trying to get this right, and I have come to the conclusion
// that the only way to get this right is to use `-EncodedCommand` in PowerShell.
// https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.core/about/about_powershell_exe?view=powershell-5.1#-encodedcommand-base64encodedcommand
//
// This will obfuscate the command being ran (if debugging the `Command` directly), but it will
// save so much time and headache trying to get the quoting/escaping right, and it will also be
// more robust to edge cases.

fn base64_encode<T: AsRef<OsStr>>(decoded: T) -> String {
    // The string must be formatted using UTF-16LE character encoding:
    // https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.core/about/about_powershell_exe?view=powershell-5.1#-encodedcommand-base64encodedcommand
    let utf16: Vec<u8> = decoded
        .as_ref()
        .to_string_lossy()
        .encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .collect();

    // We should include padding:
    // https://learn.microsoft.com/en-us/dotnet/api/system.convert.tobase64string?view=net-10.0#remarks
    base64::prelude::BASE64_STANDARD.encode(&utf16)
}

/// Build a `Command` that runs `script` via `-EncodedCommand`, using `program`
/// as the executable name (`powershell` or `pwsh`). The script is encoded as
/// UTF-16LE + base64, which PowerShell decodes internally, bypassing the mismatch
/// between Rust's Windows argument quoting (MSVCRT-style `\"`) and PowerShell's
/// own parser (`""` / backtick).
pub(crate) fn build_encoded_command(program: impl AsRef<str>, script: OsString) -> Command {
    let mut command = Command::new(super::resolve_shell_program(program.as_ref()));
    command.args(["-NoLogo", "-NoProfile", "-EncodedCommand"]);
    command.arg(base64_encode(script));
    command
}

#[derive(Clone, Copy, Debug)]
pub struct PowerShell;

impl PowerShell {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Self
    }

    // $FOO -> $env:FOO
    fn replace_env(&self, value: impl AsRef<str>) -> String {
        get_env_var_regex()
            .replace_all(value.as_ref(), "$$env:$name")
            // https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.core/about/about_automatic_variables?view=powershell-5.1#home
            .replace("$env:HOME", "$HOME")
    }

    fn join_path(&self, value: impl AsRef<str>) -> String {
        let value = value.as_ref();

        // When no variable, return as-is
        if !value.contains('$') {
            return format!("\"{value}\"");
        }

        // Otherwise split into segments and join
        let parts = self
            .replace_env(value)
            .split(['/', '\\'])
            .map(|part| {
                if part.starts_with('$') {
                    part.to_owned()
                } else {
                    format!("\"{part}\"")
                }
            })
            .collect::<Vec<_>>();

        if parts.len() == 1 {
            return parts.join("");
        }

        format!("Join-Path {}", parts.join(" "))
    }

    fn format_env_value(&self, value: &str) -> String {
        if get_env_var_regex().is_match(value) {
            let value = self.replace_env(value);
            let mut output = String::with_capacity(value.len() + 2);

            output.push('"');

            for ch in value.chars() {
                match ch {
                    '`' => output.push_str("``"),
                    '"' => output.push_str("\"\""),
                    _ => output.push(ch),
                }
            }

            output.push('"');
            output
        } else if value.contains('\\') {
            self.create_quoter(value.into()).quote()
        } else {
            // PowerShell parses the right side of an assignment as a pipeline,
            // so a bareword would run as a command instead of being a value
            let quoter = self.create_quoter(value.into());

            if quoter.is_empty() || quoter.is_quoted() {
                self.quote(value)
            } else {
                self.create_quoter(value.into()).quote()
            }
        }
    }

    // A single-quoted string is literal, and a doubled quote is its only escape.
    // PowerShell also accepts the Unicode single quotation marks as quotes, so
    // those are doubled as well, otherwise they would end the string.
    // https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.core/about/about_quoting_rules#single-quoted-strings
    fn quote_literal(value: &str) -> String {
        let mut output = String::with_capacity(value.len() + 2);

        output.push('\'');

        for ch in value.chars() {
            if matches!(ch, '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}') {
                output.push(ch);
            }

            output.push(ch);
        }

        output.push('\'');
        output
    }
}

// https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.core/about/about_profiles?view=powershell-5.1
impl Shell for PowerShell {
    fn create_quoter<'a>(&self, data: Quotable<'a>) -> Quoter<'a> {
        let mut options = QuoterOptions {
            quoted_syntax: vec![
                Syntax::Pair("$(".into(), ")".into()),
                Syntax::Pair("${".into(), "}".into()),
            ],
            ..Default::default()
        };

        // https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.core/about/about_quoting_rules
        options.replacements.insert('\'', "''");
        options.replacements_expansion.insert('"', "\"\"");

        Quoter::new(data, options)
    }

    fn create_wrapped_command_with(&self, script: OsString) -> Command {
        build_encoded_command(self.to_string(), script)
    }

    fn format(&self, statement: Statement<'_>) -> String {
        match statement {
            Statement::ModifyPath {
                paths,
                key,
                orig_key,
                ..
            } => {
                let key = key.unwrap_or("PATH");
                let mut value = format!("$env:{} = @(\n", get_env_key_native(key));

                for path in paths {
                    let path = self.join_path(path);

                    if path.starts_with("Join-Path") {
                        value.push_str(&format!("  ({path})\n"));
                    } else {
                        value.push_str(&format!("  {path}\n"));
                    }
                }

                if let Some(orig_key) = orig_key {
                    value.push_str("  $env:");
                    value.push_str(get_env_key_native(orig_key));
                    value.push('\n');
                }

                value.push_str(") -join [IO.PATH]::PathSeparator;");

                normalize_newlines(value)
            }
            Statement::SetAlias { name, value, .. } => {
                format!(
                    "Set-Alias -Name {} -Value {};",
                    self.quote(name),
                    self.quote(value)
                )
            }
            Statement::SetEnv { key, value, .. } => {
                let key = get_env_key_native(key);

                format!("$env:{} = {};", key, self.format_env_value(value))
            }
            // `global:` so that a definition applied by a hook, which runs
            // inside a function, outlives the scope that applied it
            Statement::SetFunction { name, body, .. } => {
                format!(
                    "function global:{name} {{\n{}\n}}",
                    indent_lines(body, "  ")
                )
            }
            Statement::UnsetFunction { name, .. } => {
                format!("Remove-Item -LiteralPath 'function:{name}' -ErrorAction Ignore;")
            }
            Statement::UnsetAlias { name, .. } => {
                format!("Remove-Alias -Name {} -Force;", self.quote(name))
            }
            Statement::UnsetEnv { key, .. } => {
                format!(
                    r#"if (Test-Path "env:{}") {{
  Remove-Item -LiteralPath "env:{key}";
}}"#,
                    get_env_key_native(key)
                )
            }
        }
    }

    fn format_env_set_literal(&self, key: &str, value: &str) -> String {
        format!(
            "$env:{} = {};",
            get_env_key_native(key),
            Self::quote_literal(value)
        )
    }

    fn format_path_set_literal(&self, paths: &[String]) -> String {
        let mut value = format!("$env:{} = @(\n", get_env_key_native("PATH"));

        for path in paths {
            value.push_str("  ");
            value.push_str(&Self::quote_literal(path));
            value.push('\n');
        }

        value.push_str(") -join [IO.PATH]::PathSeparator;");
        value
    }

    // Windows PowerShell 5.1 lacks `LocationChangedAction` (added in
    // PowerShell 6.1), so wrap the global `prompt` function instead — the
    // same pattern used by starship, zoxide, and posh-git. This fires on
    // every prompt rather than only on cd, matching bash's `PROMPT_COMMAND`.
    // Deactivation restores the prompt saved at activation time, which also
    // discards any wrapper another tool installed after ours — an inherent
    // property of prompt wrapping.
    fn format_hook(&self, hook: Hook) -> Result<String, crate::ShellError> {
        Ok(normalize_newlines(match hook {
            Hook::Activate { command, function } | Hook::Deactivate { command, function } => {
                render_template(
                    include_str!("hooks/function/powershell.ps1"),
                    &[("command", &command), ("function", &function)],
                )
            }
            Hook::RegisterHandlers { function } => render_template(
                include_str!("hooks/register/powershell.ps1"),
                &[("function", &function)],
            ),
            Hook::UnregisterHandlers { function } => render_template(
                include_str!("hooks/unregister/powershell.ps1"),
                &[("function", &function)],
            ),
        }))
    }

    fn get_config_path(&self, home_dir: &Path) -> PathBuf {
        home_dir
            .join("Documents")
            .join("WindowsPowerShell")
            .join("Microsoft.PowerShell_profile.ps1")
    }

    fn get_env_path(&self, home_dir: &Path) -> PathBuf {
        self.get_config_path(home_dir)
    }

    fn get_env_regex(&self) -> regex::Regex {
        regex::Regex::new(r"\$(Env|env):(?<name>[A-Za-z0-9_]+)").unwrap()
    }

    fn get_profile_paths(&self, home_dir: &Path) -> Vec<PathBuf> {
        let mut profiles = ProfileSet::default();

        // https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.core/about/about_profiles?view=powershell-5.1#the-profile-variable
        if let Ok(output) = Command::new("powershell")
            .args(["-NoLogo", "-Command", "$PROFILE.CurrentUserAllHosts"])
            .output()
            && output.status.success()
        {
            let profile = String::from_utf8_lossy(&output.stdout).trim().to_owned();

            if !profile.is_empty() {
                profiles = profiles.insert(PathBuf::from(profile), 1);
            }
        }

        let docs_dir = home_dir.join("Documents");

        profiles = profiles
            .insert(docs_dir.join("WindowsPowerShell").join("Profile.ps1"), 2)
            .insert(
                docs_dir
                    .join("WindowsPowerShell")
                    .join("Microsoft.PowerShell_profile.ps1"),
                3,
            );

        profiles.into_list()
    }
}

impl fmt::Display for PowerShell {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "powershell")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Decode a base64 string produced by `base64_encode`, then interpret the
    /// bytes as UTF-16LE and return the resulting Rust string. Used only by
    /// the tests below to assert the wrapped command round-trips.
    fn base64_decode<T: AsRef<str>>(encoded: T) -> String {
        let bytes = base64::prelude::BASE64_STANDARD
            .decode(encoded.as_ref())
            .unwrap();

        let utf16: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();

        String::from_utf16(&utf16).unwrap()
    }

    #[test]
    fn creates_wrapped_command() {
        let command = PowerShell.create_wrapped_command_with("echo hello".into());
        assert_eq!(
            Path::new(command.get_program()).file_stem().unwrap(),
            "powershell"
        );

        let args: Vec<_> = command.get_args().collect();
        assert_eq!(&args[..3], &["-NoLogo", "-NoProfile", "-EncodedCommand"]);
        assert_eq!(base64_decode(args[3].to_str().unwrap()), "echo hello");
    }

    #[test]
    fn creates_wrapped_command_with_quotes() {
        // The `&` call-operator workaround is no longer needed: -EncodedCommand
        // bypasses PowerShell's command-line parser entirely, so a leading
        // quote is just data.
        let command = PowerShell.create_wrapped_command_with("'echo' hello".into());
        assert_eq!(
            Path::new(command.get_program()).file_stem().unwrap(),
            "powershell"
        );

        let args: Vec<_> = command.get_args().collect();
        assert_eq!(&args[..3], &["-NoLogo", "-NoProfile", "-EncodedCommand"]);
        assert_eq!(base64_decode(args[3].to_str().unwrap()), "'echo' hello");
    }

    #[test]
    fn creates_wrapped_command_with_embedded_double_quotes() {
        // This is the case that was broken: Rust's Windows arg escaping
        // emits `\"` for embedded quotes, which PowerShell mis-parses.
        // With -EncodedCommand the exact bytes round-trip.
        let script = r#"Write-Host "he said ""hi"""; $x = 'a b'; dir C:\temp"#;
        let command = PowerShell.create_wrapped_command_with(script.into());

        let args: Vec<_> = command.get_args().collect();
        assert_eq!(base64_decode(args[3].to_str().unwrap()), script);
    }

    #[test]
    fn base64_encode_known_vectors() {
        // Standard RFC 4648 test vectors.
        assert_eq!(base64_encode(""), "");
        assert_eq!(base64_encode("f"), "ZgA=");
        assert_eq!(base64_encode("fo"), "ZgBvAA==");
        assert_eq!(base64_encode("foo"), "ZgBvAG8A");
        assert_eq!(base64_encode("foob"), "ZgBvAG8AYgA=");
        assert_eq!(base64_encode("fooba"), "ZgBvAG8AYgBhAA==");
        assert_eq!(base64_encode("foobar"), "ZgBvAG8AYgBhAHIA");
    }

    #[test]
    fn formats_activate_hook() {
        use starbase_sandbox::assert_snapshot;

        assert_snapshot!(
            PowerShell
                .format_hook(Hook::Activate {
                    command: "starbase hook powershell".into(),
                    function: "_starbase_hook".into(),
                })
                .unwrap()
        );
    }

    #[test]
    fn formats_register_handlers_hook() {
        use starbase_sandbox::assert_snapshot;

        assert_snapshot!(
            PowerShell
                .format_hook(Hook::RegisterHandlers {
                    function: "_starbase_hook".into(),
                })
                .unwrap()
        );
    }

    #[test]
    fn formats_unregister_handlers_hook() {
        use starbase_sandbox::assert_snapshot;

        assert_snapshot!(
            PowerShell
                .format_hook(Hook::UnregisterHandlers {
                    function: "_starbase_hook".into(),
                })
                .unwrap()
        );
    }

    #[test]
    fn formats_env_var() {
        assert_eq!(
            PowerShell.format_env_set("PROTO_HOME", "$HOME/.proto"),
            r#"$env:PROTO_HOME = "$HOME/.proto";"#
        );
        assert_eq!(
            PowerShell.format_env_set("PROTO_HOME", "$HOME"),
            r#"$env:PROTO_HOME = "$HOME";"#
        );
        assert_eq!(
            PowerShell.format_env_set("BOOL", "true"),
            r#"$env:BOOL = 'true';"#
        );
        assert_eq!(
            PowerShell.format_env_set("STRING", "a b c"),
            r#"$env:STRING = 'a b c';"#
        );
        assert_eq!(
            PowerShell.format_env_set("URL", "https://$HOST/api"),
            r#"$env:URL = "https://$env:HOST/api";"#
        );
        assert_eq!(
            PowerShell.format_env_set("WINDOWS_PATH", r"$HOME\some\path"),
            r#"$env:WINDOWS_PATH = "$HOME\some\path";"#
        );
    }

    #[cfg(unix)]
    #[test]
    fn formats_path_prepend() {
        assert_eq!(
            PowerShell
                .format_path_prepend(&["$PROTO_HOME/shims".into(), "$PROTO_HOME\\bin".into()])
                .replace("\r\n", "\n"),
            r#"$env:PATH = @(
  (Join-Path $env:PROTO_HOME "shims")
  (Join-Path $env:PROTO_HOME "bin")
  $env:PATH
) -join [IO.PATH]::PathSeparator;"#
        );

        assert_eq!(
            PowerShell
                .format_path_prepend(&["$HOME".into()])
                .replace("\r\n", "\n"),
            r#"$env:PATH = @(
  $HOME
  $env:PATH
) -join [IO.PATH]::PathSeparator;"#
        );

        assert_eq!(
            PowerShell
                .format_path_prepend(&["$BINPATH".into(), "C:\\absolute\\path".into()])
                .replace("\r\n", "\n"),
            r#"$env:PATH = @(
  $env:BINPATH
  "C:\absolute\path"
  $env:PATH
) -join [IO.PATH]::PathSeparator;"#
        );
    }

    #[cfg(unix)]
    #[test]
    fn formats_path_set() {
        assert_eq!(
            PowerShell
                .format_path_set(&["$PROTO_HOME/shims".into(), "$PROTO_HOME\\bin".into()])
                .replace("\r\n", "\n"),
            r#"$env:PATH = @(
  (Join-Path $env:PROTO_HOME "shims")
  (Join-Path $env:PROTO_HOME "bin")
) -join [IO.PATH]::PathSeparator;"#
        );

        assert_eq!(
            PowerShell
                .format_path_set(&["$HOME".into()])
                .replace("\r\n", "\n"),
            r#"$env:PATH = @(
  $HOME
) -join [IO.PATH]::PathSeparator;"#
        );

        assert_eq!(
            PowerShell
                .format_path_set(&["$BINPATH".into(), "C:\\absolute\\path".into()])
                .replace("\r\n", "\n"),
            r#"$env:PATH = @(
  $env:BINPATH
  "C:\absolute\path"
) -join [IO.PATH]::PathSeparator;"#
        );
    }

    #[cfg(windows)]
    #[test]
    fn formats_path_prepend() {
        assert_eq!(
            PowerShell
                .format_path_prepend(&["$PROTO_HOME/shims".into(), "$PROTO_HOME\\bin".into()])
                .replace("\r\n", "\n"),
            r#"$env:Path = @(
  (Join-Path $env:PROTO_HOME "shims")
  (Join-Path $env:PROTO_HOME "bin")
  $env:Path
) -join [IO.PATH]::PathSeparator;"#
        );

        assert_eq!(
            PowerShell
                .format_path_prepend(&["$HOME".into()])
                .replace("\r\n", "\n"),
            r#"$env:Path = @(
  $HOME
  $env:Path
) -join [IO.PATH]::PathSeparator;"#
        );

        assert_eq!(
            PowerShell
                .format_path_prepend(&["$BINPATH".into(), "C:\\absolute\\path".into()])
                .replace("\r\n", "\n"),
            r#"$env:Path = @(
  $env:BINPATH
  "C:\absolute\path"
  $env:Path
) -join [IO.PATH]::PathSeparator;"#
        );
    }

    #[cfg(windows)]
    #[test]
    fn formats_path_set() {
        assert_eq!(
            PowerShell
                .format_path_set(&["$PROTO_HOME/shims".into(), "$PROTO_HOME\\bin".into()])
                .replace("\r\n", "\n"),
            r#"$env:Path = @(
  (Join-Path $env:PROTO_HOME "shims")
  (Join-Path $env:PROTO_HOME "bin")
) -join [IO.PATH]::PathSeparator;"#
        );

        assert_eq!(
            PowerShell
                .format_path_set(&["$HOME".into()])
                .replace("\r\n", "\n"),
            r#"$env:Path = @(
  $HOME
) -join [IO.PATH]::PathSeparator;"#
        );

        assert_eq!(
            PowerShell
                .format_path_set(&["$BINPATH".into(), "C:\\absolute\\path".into()])
                .replace("\r\n", "\n"),
            r#"$env:Path = @(
  $env:BINPATH
  "C:\absolute\path"
) -join [IO.PATH]::PathSeparator;"#
        );
    }

    #[test]
    fn test_profile_paths() {
        #[allow(deprecated)]
        let home_dir = std::env::home_dir().unwrap();
        if cfg!(windows) {
            assert_eq!(
                PowerShell::new().get_profile_paths(&home_dir),
                vec![
                    home_dir
                        .join("Documents")
                        .join("WindowsPowerShell")
                        .join("profile.ps1"),
                    home_dir
                        .join("Documents")
                        .join("WindowsPowerShell")
                        .join("Microsoft.PowerShell_profile.ps1"),
                ]
            );
        } else {
            let mut expected = vec![
                home_dir
                    .join("Documents")
                    .join("WindowsPowerShell")
                    .join("Profile.ps1"),
                home_dir
                    .join("Documents")
                    .join("WindowsPowerShell")
                    .join("Microsoft.PowerShell_profile.ps1"),
            ];

            // This profile is reported by the binary, which is often missing here
            let installed = Command::new("powershell")
                .args(["-NoLogo", "-Command", "exit"])
                .output()
                .is_ok_and(|output| output.status.success());

            if installed {
                expected.insert(
                    0,
                    home_dir
                        .join(".config")
                        .join("powershell")
                        .join("profile.ps1"),
                );
            }

            assert_eq!(PowerShell::new().get_profile_paths(&home_dir), expected);
        }
    }

    #[test]
    fn uses_windows_powershell_config_path() {
        let home_dir = Path::new("home");
        let expected = home_dir
            .join("Documents")
            .join("WindowsPowerShell")
            .join("Microsoft.PowerShell_profile.ps1");

        assert_eq!(PowerShell.get_config_path(home_dir), expected);
        assert_eq!(PowerShell.get_env_path(home_dir), expected);
    }

    #[test]
    fn formats_function_set() {
        assert_eq!(
            PowerShell.format_function_set("e2e", "echo hi"),
            "function global:e2e {\n  echo hi\n}"
        );
    }

    #[test]
    fn formats_function_unset() {
        assert_eq!(
            PowerShell.format_function_unset("e2e"),
            "Remove-Item -LiteralPath 'function:e2e' -ErrorAction Ignore;"
        );
    }

    #[test]
    fn formats_alias_set() {
        assert_eq!(
            PowerShell.format_alias_set("ll", "Get-ChildItem"),
            "Set-Alias -Name ll -Value 'Get-ChildItem';"
        );
    }

    #[test]
    fn formats_alias_unset() {
        assert_eq!(
            PowerShell.format_alias_unset("ll"),
            "Remove-Alias -Name ll -Force;"
        );
    }

    #[test]
    fn test_pwsh_quoting() {
        assert_eq!(PowerShell.quote(""), "''");
        assert_eq!(PowerShell.quote("simple"), "simple");
        assert_eq!(PowerShell.quote("don't"), "'don''t'");
        assert_eq!(PowerShell.quote("say \"hello\""), "\"say \"\"hello\"\"\"");
        assert_eq!(PowerShell.quote("back`tick"), "'back`tick'");
        // assert_eq!(PowerShell.quote("price $5"), "\"price `$5\"");
    }
}
