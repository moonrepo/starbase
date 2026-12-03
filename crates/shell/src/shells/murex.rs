use super::Shell;
use crate::helpers::{
    PATH_DELIMITER, get_env_var_regex, indent_lines, normalize_newlines, render_template,
};
use crate::hooks::*;
use crate::quoter::*;
use shell_quote::Quotable;
use std::fmt;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug)]
pub struct Murex;

impl Murex {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Self
    }

    // $FOO -> $ENV.FOO
    fn replace_env(&self, value: impl AsRef<str>) -> String {
        get_env_var_regex()
            .replace_all(value.as_ref(), "$$ENV.$name")
            .to_string()
    }

    /// Format a statement that sets the variable to the value as a single word,
    /// in which environment variables expand. The right side of an assignment is
    /// an expression, where a bareword is a syntax error, so it's always quoted.
    fn format_set(&self, key: &str, value: &str) -> String {
        let key = self.quote(key);
        let expands = get_env_var_regex().is_match(value);

        // A single-quoted string is literal, and has no escapes
        if !expands && !value.contains('\'') {
            return format!("$ENV.{key}='{value}'");
        }

        let value = self.replace_env(value);

        // A double-quoted string expands variables, and `\` escapes any character
        // within it, but it can't contain a double quote
        if !value.contains('"') {
            let mut output = format!("$ENV.{key}=\"");

            Self::push_escaped(&mut output, &value, |ch| ch == '\\');
            output.push('"');

            return output;
        }

        // Otherwise an exported bareword, in which `\` escapes any character,
        // including a quote, and variables expand
        let mut output = format!("export {key}=");

        Self::push_escaped(&mut output, &value, |ch| {
            ch.is_ascii()
                && !ch.is_ascii_alphanumeric()
                && !matches!(ch, '$' | '_' | '.' | '/' | ':' | '-')
        });

        output
    }

    fn push_escaped(output: &mut String, value: &str, escape: impl Fn(char) -> bool) {
        for ch in value.chars() {
            match ch {
                '\n' => output.push_str("\\n"),
                '\r' => output.push_str("\\r"),
                '\t' => output.push_str("\\t"),
                _ => {
                    if escape(ch) {
                        output.push('\\');
                    }

                    output.push(ch);
                }
            }
        }
    }
}

impl Shell for Murex {
    fn create_quoter<'a>(&self, data: Quotable<'a>) -> Quoter<'a> {
        let mut options = QuoterOptions::default();
        options.quote_pairs.push(("%(".into(), ")".into(), false));
        options.quote_pairs.push(("\"".into(), "\"".into(), false));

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
                let mut value = paths.join(PATH_DELIMITER);

                if let Some(orig_key) = orig_key {
                    value.push_str(PATH_DELIMITER);
                    value.push('$');
                    value.push_str(orig_key);
                }

                self.format_set(key, &value)
            }
            Statement::SetAlias { name, value, .. } => {
                format!("alias {}={};", self.quote(name), self.quote(value))
            }
            Statement::SetEnv { key, value, .. } => self.format_set(key, value),
            Statement::SetFunction { name, body, .. } => {
                format!("function {name} {{\n{}\n}}", indent_lines(body, "  "))
            }
            Statement::UnsetFunction { name, .. } => {
                format!("!function {name};")
            }
            Statement::UnsetAlias { name, .. } => {
                format!("!alias {};", self.quote(name))
            }
            Statement::UnsetEnv { key, .. } => {
                format!("unset {};", self.quote(key))
            }
        }
    }

    // hook referenced from https://github.com/direnv/direnv/blob/ff451a860b31f176d252c410b43d7803ec0f8b23/internal/cmd/shell_murex.go#L12
    fn format_hook(&self, hook: Hook) -> Result<String, crate::ShellError> {
        Ok(normalize_newlines(match hook {
            Hook::Activate { command, function } | Hook::Deactivate { command, function } => {
                render_template(
                    include_str!("hooks/function/murex.mx"),
                    &[("command", &command), ("function", &function)],
                )
            }
            Hook::RegisterHandlers { function } => render_template(
                include_str!("hooks/register/murex.mx"),
                &[("function", &function)],
            ),
            Hook::UnregisterHandlers { function } => render_template(
                include_str!("hooks/unregister/murex.mx"),
                &[("function", &function)],
            ),
        }))
    }

    fn get_config_path(&self, home_dir: &Path) -> PathBuf {
        home_dir.join(".murex_profile")
    }

    fn get_env_path(&self, home_dir: &Path) -> PathBuf {
        home_dir.join(".murex_preload")
    }

    fn get_env_regex(&self) -> regex::Regex {
        regex::Regex::new(r"\$ENV.(?<name>[A-Za-z0-9_]+)").unwrap()
    }

    fn get_profile_paths(&self, home_dir: &Path) -> Vec<PathBuf> {
        vec![
            home_dir.join(".murex_profile"),
            home_dir.join(".murex_preload"),
        ]
    }
}

impl fmt::Display for Murex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "murex")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use starbase_sandbox::assert_snapshot;

    #[test]
    fn formats_env_var() {
        assert_eq!(
            Murex.format_env_set("PROTO_HOME", "$HOME/.proto"),
            r#"$ENV.PROTO_HOME="$ENV.HOME/.proto""#
        );
        assert_eq!(Murex.format_env_set("FOO", "don't"), r#"$ENV.FOO="don't""#);
        // A double-quoted string can't contain a double quote
        assert_eq!(
            Murex.format_env_set("FOO", r#"it's "$HOME""#),
            r#"export FOO=it\'s\ \"$ENV.HOME\""#
        );
        // The expression parser rejects a bareword, so a plain value is quoted
        assert_eq!(Murex.format_env_set("BOOL", "true"), "$ENV.BOOL='true'");
        assert_eq!(Murex.format_env_set("EMPTY", ""), "$ENV.EMPTY=''");
    }

    #[cfg(unix)]
    #[test]
    fn formats_path_prepend() {
        assert_eq!(
            Murex.format_path_prepend(&["$PROTO_HOME/shims".into(), "$PROTO_HOME/bin".into()]),
            r#"$ENV.PATH="$ENV.PROTO_HOME/shims:$ENV.PROTO_HOME/bin:$ENV.PATH""#
        );
    }

    #[cfg(unix)]
    #[test]
    fn formats_path_set() {
        assert_eq!(
            Murex.format_path_set(&["$PROTO_HOME/shims".into(), "$PROTO_HOME/bin".into()]),
            r#"$ENV.PATH="$ENV.PROTO_HOME/shims:$ENV.PROTO_HOME/bin""#
        );
    }

    #[cfg(windows)]
    #[test]
    fn formats_path_prepend() {
        assert_eq!(
            Murex.format_path_prepend(&["$PROTO_HOME/shims".into(), "$PROTO_HOME/bin".into()]),
            r#"$ENV.PATH="$ENV.PROTO_HOME/shims;$ENV.PROTO_HOME/bin;$ENV.PATH""#
        );
    }

    #[cfg(windows)]
    #[test]
    fn formats_path_set() {
        assert_eq!(
            Murex.format_path_set(&["$PROTO_HOME/shims".into(), "$PROTO_HOME/bin".into()]),
            r#"$ENV.PATH="$ENV.PROTO_HOME/shims;$ENV.PROTO_HOME/bin""#
        );
    }

    #[test]
    fn formats_activate_hook() {
        assert_snapshot!(
            Murex
                .format_hook(Hook::Activate {
                    command: "starbase hook murex".into(),
                    function: "_starbase_hook".into(),
                })
                .unwrap()
        );
    }

    #[test]
    fn formats_register_handlers_hook() {
        assert_snapshot!(
            Murex
                .format_hook(Hook::RegisterHandlers {
                    function: "_starbase_hook".into(),
                })
                .unwrap()
        );
    }

    #[test]
    fn formats_unregister_handlers_hook() {
        assert_snapshot!(
            Murex
                .format_hook(Hook::UnregisterHandlers {
                    function: "_starbase_hook".into(),
                })
                .unwrap()
        );
    }

    #[test]
    fn test_profile_paths() {
        #[allow(deprecated)]
        let home_dir = std::env::home_dir().unwrap();

        assert_eq!(
            Murex::new().get_profile_paths(&home_dir),
            vec![
                home_dir.join(".murex_profile"),
                home_dir.join(".murex_preload"),
            ]
        );
    }

    #[test]
    fn formats_function_set() {
        assert_eq!(
            Murex.format_function_set("e2e", "echo hi"),
            "function e2e {\n  echo hi\n}"
        );
    }

    #[test]
    fn formats_function_unset() {
        assert_eq!(Murex.format_function_unset("e2e"), "!function e2e;");
    }

    #[test]
    fn formats_alias_set() {
        assert_eq!(Murex.format_alias_set("ll", "ls -la"), "alias ll='ls -la';");
    }

    #[test]
    fn formats_alias_unset() {
        assert_eq!(Murex.format_alias_unset("ll"), "!alias ll;");
    }

    #[test]
    fn test_murex_quoting() {
        assert_eq!(Murex.quote("value"), "value");
        assert_eq!(Murex.quote("value with spaces"), "'value with spaces'");
        assert_eq!(Murex.quote("don't"), "%(don't)");
        assert_eq!(Murex.quote("don't)"), "\"don't)\"");
        assert_eq!(Murex.quote("$(echo hello)"), "\"$(echo hello)\"");
        assert_eq!(Murex.quote(""), "''");
        assert_eq!(Murex.quote("abc123"), "abc123");
        assert_eq!(Murex.quote("%(Bob)"), "%(Bob)");
        assert_eq!(Murex.quote("%(hello world)"), "%(hello world)");
    }
}
