use super::Shell;
use super::powershell::PowerShell;
use crate::helpers::{ProfileSet, normalize_newlines, render_template};
use crate::hooks::*;
use crate::quoter::*;
use shell_quote::Quotable;
use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Copy, Debug)]
pub struct Pwsh {
    inner: PowerShell,
}

impl Pwsh {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Self {
            inner: PowerShell::new(),
        }
    }
}

// https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.core/about/about_profiles?view=powershell-7.4
impl Shell for Pwsh {
    fn create_quoter<'a>(&self, data: Quotable<'a>) -> Quoter<'a> {
        self.inner.create_quoter(data)
    }

    fn create_wrapped_command_with(&self, script: OsString) -> Command {
        super::powershell::build_encoded_command(self.to_string(), script)
    }

    fn format(&self, statement: Statement<'_>) -> String {
        self.inner.format(statement)
    }

    fn format_env_set_literal(&self, key: &str, value: &str) -> String {
        self.inner.format_env_set_literal(key, value)
    }

    fn format_path_set_literal(&self, paths: &[String]) -> String {
        self.inner.format_path_set_literal(paths)
    }

    fn format_hook(&self, hook: Hook) -> Result<String, crate::ShellError> {
        Ok(normalize_newlines(match hook {
            Hook::Activate { command, function } | Hook::Deactivate { command, function } => {
                render_template(
                    include_str!("hooks/function/pwsh.ps1"),
                    &[("command", &command), ("function", &function)],
                )
            }
            Hook::RegisterHandlers { function } => render_template(
                include_str!("hooks/register/pwsh.ps1"),
                &[("function", &function)],
            ),
            Hook::UnregisterHandlers { function } => render_template(
                include_str!("hooks/unregister/pwsh.ps1"),
                &[("function", &function)],
            ),
        }))
    }

    fn get_config_path(&self, home_dir: &Path) -> PathBuf {
        #[cfg(windows)]
        {
            home_dir
                .join("Documents")
                .join("PowerShell")
                .join("Microsoft.PowerShell_profile.ps1")
        }

        #[cfg(unix)]
        {
            use crate::helpers::get_config_dir;

            get_config_dir(home_dir)
                .join("powershell")
                .join("Microsoft.PowerShell_profile.ps1")
        }
    }

    fn get_env_path(&self, home_dir: &Path) -> PathBuf {
        self.get_config_path(home_dir)
    }

    fn get_env_regex(&self) -> regex::Regex {
        self.inner.get_env_regex()
    }

    fn get_profile_paths(&self, home_dir: &Path) -> Vec<PathBuf> {
        let mut profiles = ProfileSet::default();

        // https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.core/about/about_automatic_variables?view=powershell-7.4#profile
        if let Ok(output) = Command::new("pwsh")
            .args(["-NoLogo", "-Command", "$PROFILE.CurrentUserAllHosts"])
            .output()
            && output.status.success()
        {
            let profile = String::from_utf8_lossy(&output.stdout).trim().to_owned();

            if !profile.is_empty() {
                profiles = profiles.insert(PathBuf::from(profile), 1);
            }
        }

        #[cfg(windows)]
        {
            let docs_dir = home_dir.join("Documents");

            profiles = profiles
                .insert(docs_dir.join("PowerShell").join("Profile.ps1"), 2)
                .insert(
                    docs_dir
                        .join("PowerShell")
                        .join("Microsoft.PowerShell_profile.ps1"),
                    2,
                );
        }

        #[cfg(unix)]
        {
            use crate::helpers::get_config_dir;

            profiles = profiles
                .insert(
                    get_config_dir(home_dir)
                        .join("powershell")
                        .join("profile.ps1"),
                    2,
                )
                .insert(
                    home_dir
                        .join(".config")
                        .join("powershell")
                        .join("profile.ps1"),
                    3,
                )
                .insert(
                    get_config_dir(home_dir)
                        .join("powershell")
                        .join("Microsoft.PowerShell_profile.ps1"),
                    4,
                )
                .insert(
                    home_dir
                        .join(".config")
                        .join("powershell")
                        .join("Microsoft.PowerShell_profile.ps1"),
                    5,
                );
        }

        profiles.into_list()
    }
}

impl fmt::Display for Pwsh {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "pwsh")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use starbase_sandbox::assert_snapshot;

    #[test]
    fn formats_env_var() {
        assert_eq!(
            Pwsh::new().format_env_set("PROTO_HOME", "$HOME/.proto"),
            r#"$env:PROTO_HOME = "$HOME/.proto";"#
        );
        assert_eq!(
            Pwsh::new().format_env_set("PROTO_HOME", "$HOME"),
            r#"$env:PROTO_HOME = "$HOME";"#
        );
        assert_eq!(
            Pwsh::new().format_env_set("BOOL", "true"),
            r#"$env:BOOL = 'true';"#
        );
        assert_eq!(
            Pwsh::new().format_env_set("STRING", "a b c"),
            r#"$env:STRING = 'a b c';"#
        );
    }

    #[test]
    fn formats_activate_hook() {
        assert_snapshot!(
            Pwsh::new()
                .format_hook(Hook::Activate {
                    command: "starbase hook pwsh".into(),
                    function: "_starbase_hook".into(),
                })
                .unwrap()
        );
    }

    #[test]
    fn formats_register_handlers_hook() {
        assert_snapshot!(
            Pwsh::new()
                .format_hook(Hook::RegisterHandlers {
                    function: "_starbase_hook".into(),
                })
                .unwrap()
        );
    }

    #[test]
    fn formats_unregister_handlers_hook() {
        assert_snapshot!(
            Pwsh::new()
                .format_hook(Hook::UnregisterHandlers {
                    function: "_starbase_hook".into(),
                })
                .unwrap()
        );
    }

    #[test]
    fn wraps_command_with_pwsh_binary_and_encoding() {
        let shell = Pwsh::new();

        // Both entry points must invoke `pwsh` (not `powershell`) and use the
        // `-EncodedCommand` path, regardless of which method is called.
        for command in [
            shell.create_wrapped_command("echo hello"),
            shell.create_wrapped_command_with("echo hello".into()),
        ] {
            // Resolved to an absolute path when `pwsh` is on `PATH`
            assert_eq!(
                std::path::Path::new(command.get_program())
                    .file_stem()
                    .unwrap(),
                "pwsh"
            );

            let args: Vec<_> = command.get_args().collect();
            assert_eq!(&args[..3], &["-NoLogo", "-NoProfile", "-EncodedCommand"]);
        }
    }

    #[test]
    fn test_profile_paths() {
        #[allow(deprecated)]
        let home_dir = std::env::home_dir().unwrap();

        if cfg!(windows) {
            assert_eq!(
                Pwsh::new().get_profile_paths(&home_dir),
                vec![
                    home_dir
                        .join("Documents")
                        .join("PowerShell")
                        .join("profile.ps1"),
                    home_dir
                        .join("Documents")
                        .join("PowerShell")
                        .join("Microsoft.PowerShell_profile.ps1"),
                ]
            );
        } else {
            assert_eq!(
                Pwsh::new().get_profile_paths(&home_dir),
                vec![
                    home_dir
                        .join(".config")
                        .join("powershell")
                        .join("profile.ps1"),
                    home_dir
                        .join(".config")
                        .join("powershell")
                        .join("Microsoft.PowerShell_profile.ps1"),
                ]
            );
        }
    }

    #[test]
    fn formats_function_set() {
        assert_eq!(
            Pwsh::new().format_function_set("e2e", "echo hi"),
            "function global:e2e {\n  echo hi\n}"
        );
    }

    #[test]
    fn formats_function_unset() {
        assert_eq!(
            Pwsh::new().format_function_unset("e2e"),
            "Remove-Item -LiteralPath 'function:e2e' -ErrorAction Ignore;"
        );
    }

    #[test]
    fn formats_alias_set() {
        assert_eq!(
            Pwsh::new().format_alias_set("ll", "Get-ChildItem"),
            "Set-Alias -Name ll -Value 'Get-ChildItem';"
        );
    }

    #[test]
    fn formats_alias_unset() {
        assert_eq!(
            Pwsh::new().format_alias_unset("ll"),
            "Remove-Alias -Name ll -Force;"
        );
    }

    #[test]
    fn test_pwsh_quoting() {
        assert_eq!(Pwsh::new().quote(""), "''");
        assert_eq!(Pwsh::new().quote("simple"), "simple");
        assert_eq!(Pwsh::new().quote("don't"), "'don''t'");
        assert_eq!(Pwsh::new().quote("say \"hello\""), "\"say \"\"hello\"\"\"");
        assert_eq!(Pwsh::new().quote("back`tick"), "'back`tick'");
        // assert_eq!(Pwsh::new().quote("price $5"), "\"price `$5\"");
    }
}
