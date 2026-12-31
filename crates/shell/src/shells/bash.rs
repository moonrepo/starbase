use super::Shell;
use crate::helpers::{indent_lines, normalize_newlines, render_template};
use crate::hooks::*;
use crate::quoter::*;
use shell_quote::{Bash as BashQuoter, QuoteRefExt};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Copy, Debug)]
pub struct Bash;

impl Bash {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Self
    }
}

fn has_bash_profile(home_dir: &Path) -> bool {
    home_dir.join(".bash_profile").exists()
}

fn profile_for_bash(home_dir: &Path) -> PathBuf {
    // https://github.com/titon/starbase/issues/99
    // Ubuntu doesn't have .bash_profile. It uses .profile instead.
    // If .bash_profile is newly created, .profile will be no longer loaded.
    if has_bash_profile(home_dir) {
        home_dir.join(".bash_profile")
    } else {
        home_dir.join(".profile")
    }
}

// https://www.baeldung.com/linux/bashrc-vs-bash-profile-vs-profile
impl Shell for Bash {
    fn create_quoter<'a>(&self, data: Quotable<'a>) -> Quoter<'a> {
        let mut options = QuoterOptions::default();
        options.quote_pairs.push(("$'".into(), "'".into(), false));
        options.replacements_expansion = posix_expansion_escape_chars();
        options.on_quote = Some(Arc::new(|data| data.quoted(BashQuoter)));

        Quoter::new(data, options)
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
                let escapes = posix_expansion_escape_chars();
                let mut value = paths
                    .iter()
                    .map(|path| apply_quote(Quotable::from(path.as_str()), ("", ""), &escapes))
                    .collect::<Vec<_>>()
                    .join(":");

                if let Some(orig) = orig_key {
                    value.push_str(":$");
                    value.push_str(orig);
                }

                format!(r#"export {key}="{value}";"#)
            }
            Statement::SetAlias { name, value, .. } => {
                format!("alias {}={};", self.quote(name), self.quote(value))
            }
            Statement::SetEnv { key, value, .. } => {
                format!(
                    "export {}={};",
                    self.quote(key),
                    self.create_quoter(value.into()).quote_value()
                )
            }
            Statement::SetFunction { name, body, .. } => {
                format!("{name}() {{\n{}\n}}", indent_lines(body, "  "))
            }
            Statement::UnsetFunction { name, .. } => {
                format!("unset -f {name};")
            }
            Statement::UnsetAlias { name, .. } => {
                format!("unalias {};", self.quote(name))
            }
            Statement::UnsetEnv { key, .. } => {
                format!("unset {};", self.quote(key))
            }
        }
    }

    // https://mywiki.wooledge.org/SignalTrap
    fn format_hook(&self, hook: Hook) -> Result<String, crate::ShellError> {
        Ok(normalize_newlines(match hook {
            Hook::Activate { command, function } | Hook::Deactivate { command, function } => {
                render_template(
                    include_str!("hooks/function/bash.bash"),
                    &[("command", &command), ("function", &function)],
                )
            }
            Hook::RegisterHandlers { function } => render_template(
                include_str!("hooks/register/bash.bash"),
                &[("function", &function)],
            ),
            Hook::UnregisterHandlers { function } => render_template(
                include_str!("hooks/unregister/bash.bash"),
                &[("function", &function)],
            ),
        }))
    }

    fn get_config_path(&self, home_dir: &Path) -> PathBuf {
        profile_for_bash(home_dir)
    }

    fn get_env_path(&self, home_dir: &Path) -> PathBuf {
        profile_for_bash(home_dir)
    }

    fn get_interactive_path(&self, home_dir: &Path) -> PathBuf {
        // On macOS, terminals open login shells, which don't read `.bashrc`.
        // Elsewhere, most open non-login shells, which only read `.bashrc`,
        // and the login profiles that distros ship load it too.
        if !cfg!(target_os = "macos") {
            let rc_path = home_dir.join(".bashrc");

            if rc_path.exists() {
                return rc_path;
            }
        }

        profile_for_bash(home_dir)
    }

    fn get_profile_paths(&self, home_dir: &Path) -> Vec<PathBuf> {
        if has_bash_profile(home_dir) {
            vec![
                home_dir.join(".bash_profile"),
                home_dir.join(".bashrc"),
                home_dir.join(".profile"),
            ]
        } else {
            // Default .profile calls .bashrc in Ubuntu
            vec![home_dir.join(".bashrc"), home_dir.join(".profile")]
        }
    }
}

impl fmt::Display for Bash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "bash")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use starbase_sandbox::{assert_snapshot, create_empty_sandbox};

    #[test]
    fn formats_env_var() {
        assert_eq!(
            Bash.format_env_set("PROTO_HOME", "$HOME/.proto"),
            "export PROTO_HOME=\"$HOME/.proto\";"
        );
    }

    #[test]
    fn formats_path_prepend() {
        assert_eq!(
            Bash::new()
                .format_path_prepend(&["$PROTO_HOME/shims".into(), "$PROTO_HOME/bin".into()]),
            "export PATH=\"$PROTO_HOME/shims:$PROTO_HOME/bin:$PATH\";"
        );
    }

    #[test]
    fn formats_path_set() {
        assert_eq!(
            Bash::new().format_path_set(&["$PROTO_HOME/shims".into(), "$PROTO_HOME/bin".into()]),
            "export PATH=\"$PROTO_HOME/shims:$PROTO_HOME/bin\";"
        );
    }

    #[test]
    fn formats_activate_hook() {
        assert_snapshot!(
            Bash.format_hook(Hook::Activate {
                command: "starbase hook bash".into(),
                function: "_starbase_hook".into(),
            })
            .unwrap()
        );
    }

    #[test]
    fn formats_register_handlers_hook() {
        assert_snapshot!(
            Bash.format_hook(Hook::RegisterHandlers {
                function: "_starbase_hook".into(),
            })
            .unwrap()
        );
    }

    #[test]
    fn formats_unregister_handlers_hook() {
        assert_snapshot!(
            Bash.format_hook(Hook::UnregisterHandlers {
                function: "_starbase_hook".into(),
            })
            .unwrap()
        );
    }

    #[test]
    fn returns_interactive_path() {
        let shell = Bash::new();
        let is_macos = cfg!(target_os = "macos");

        let sandbox = create_empty_sandbox();
        let home_dir = sandbox.path();

        assert_eq!(
            shell.get_interactive_path(home_dir),
            home_dir.join(".profile")
        );

        sandbox.create_file(".bashrc", "");

        assert_eq!(
            shell.get_interactive_path(home_dir),
            home_dir.join(if is_macos { ".profile" } else { ".bashrc" })
        );

        sandbox.create_file(".bash_profile", "");

        assert_eq!(
            shell.get_interactive_path(home_dir),
            home_dir.join(if is_macos { ".bash_profile" } else { ".bashrc" })
        );
    }

    #[test]
    fn test_profile_paths() {
        #[allow(deprecated)]
        let home_dir = std::env::home_dir().unwrap();

        if has_bash_profile(&home_dir) {
            assert_eq!(
                Bash::new().get_profile_paths(&home_dir),
                vec![
                    home_dir.join(".bash_profile"),
                    home_dir.join(".bashrc"),
                    home_dir.join(".profile")
                ]
            );
        } else {
            assert_eq!(
                Bash::new().get_profile_paths(&home_dir),
                vec![home_dir.join(".bashrc"), home_dir.join(".profile")]
            );
        }
    }

    #[test]
    fn formats_function_set() {
        assert_eq!(
            Bash.format_function_set("e2e", "echo hi"),
            "e2e() {\n  echo hi\n}"
        );
    }

    #[test]
    fn formats_function_unset() {
        assert_eq!(Bash.format_function_unset("e2e"), "unset -f e2e;");
    }

    #[test]
    fn formats_alias_set() {
        assert_eq!(Bash.format_alias_set("ll", "ls -la"), "alias ll=$'ls -la';");
    }

    #[test]
    fn formats_alias_unset() {
        assert_eq!(Bash.format_alias_unset("ll"), "unalias ll;");
    }

    #[test]
    fn test_bash_quoting() {
        let shell = Bash;
        assert_eq!(shell.quote("simple"), "simple"); // No quoting needed
        assert_eq!(shell.quote("value with spaces"), "$'value with spaces'"); // ANSI-C quotes for spaces
        assert_eq!(
            shell.quote("value\"with\"quotes"),
            "\"value\\\"with\\\"quotes\""
        ); // Double quotes with escaping
        assert_eq!(
            shell.quote("value\nwith\nnewlines"),
            "$'value\\nwith\\nnewlines'"
        ); // ANSI-C quotes so newlines round-trip (double quotes would emit literal \n)
        assert_eq!(shell.quote("value\twith\ttabs"), "$'value\\twith\\ttabs'"); // ANSI-C quotes so tabs round-trip
        assert_eq!(
            shell.quote("value\\with\\backslashes"),
            "\"value\\\\with\\\\backslashes\""
        ); // Double quotes with escaped backslashes
        assert_eq!(shell.quote("value'with'quotes"), "$'value\\'with\\'quotes'");
        // ANSI-C quoting for single quotes
        assert_eq!(
            shell.quote("value with \"quotes\" and $VAR"),
            "\"value with \\\"quotes\\\" and $VAR\""
        ); // Double quotes
        assert_eq!(shell.quote("$HOME`whoami`"), "\"$HOME\\`whoami\\`\"");
        // Backtick command substitution is neutralized; $VAR expansion is preserved
    }
}
