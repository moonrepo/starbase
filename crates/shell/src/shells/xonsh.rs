use super::Shell;
use crate::helpers::{
    ProfileSet, get_config_dir, get_env_var_regex, indent_lines, normalize_newlines,
    render_template,
};
use crate::hooks::*;
use crate::quoter::*;
use shell_quote::Quotable;
use std::fmt;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug)]
pub struct Xonsh;

impl Xonsh {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Self
    }

    /// Format a string expression while preserving `$VAR` environment references.
    fn format_string(&self, value: &str) -> String {
        let env_regex = get_env_var_regex();
        let mut output = String::with_capacity(value.len() + 3);
        let mut last = 0;

        output.push_str("f\"");

        for env_match in env_regex.find_iter(value) {
            Self::push_string_literal(&mut output, &value[last..env_match.start()]);
            output.push('{');
            output.push_str(env_match.as_str());
            output.push('}');
            last = env_match.end();
        }

        Self::push_string_literal(&mut output, &value[last..]);
        output.push('"');
        output
    }

    fn push_string_literal(output: &mut String, value: &str) {
        for ch in value.chars() {
            match ch {
                '\0' => output.push_str("\\0"),
                '\t' => output.push_str("\\t"),
                '\n' => output.push_str("\\n"),
                '\r' => output.push_str("\\r"),
                '"' => output.push_str("\\\""),
                '\\' => output.push_str("\\\\"),
                '{' => output.push_str("{{"),
                '}' => output.push_str("}}"),
                _ => output.push(ch),
            }
        }
    }

    /// Format a plain Python string, in which nothing is expanded.
    fn quote_literal(value: &str) -> String {
        let mut output = String::with_capacity(value.len() + 2);

        output.push('"');

        for ch in value.chars() {
            match ch {
                '\0' => output.push_str("\\x00"),
                '\t' => output.push_str("\\t"),
                '\n' => output.push_str("\\n"),
                '\r' => output.push_str("\\r"),
                '"' => output.push_str("\\\""),
                '\\' => output.push_str("\\\\"),
                _ => output.push(ch),
            }
        }

        output.push('"');
        output
    }
}

// https://xon.sh/bash_to_xsh.html
// https://xon.sh/xonshrc.html
impl Shell for Xonsh {
    fn create_quoter<'a>(&self, data: Quotable<'a>) -> Quoter<'a> {
        let mut options = QuoterOptions::default();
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
                let value = paths
                    .iter()
                    .map(|path| self.format_string(path))
                    .collect::<Vec<_>>()
                    .join(", ");

                match orig_key {
                    Some(orig_key) => format!(r#"${key} = [{value}] + ${orig_key}"#),
                    None => format!(r#"${key} = [{value}]"#),
                }
            }
            Statement::SetAlias { name, value, .. } => {
                // The right-hand side is Python, not a shell word, so the value
                // must be a string literal, like `SetEnv` below
                format!("aliases[\"{name}\"] = {}", self.format_string(value))
            }
            Statement::SetEnv { key, value, .. } => {
                format!("${key} = {}", self.format_string(value))
            }
            // `del` raises a `KeyError` when the alias/variable doesn't exist,
            // which would abort the entire block of statements
            // A hook applies its statements with `execx()`, whose namespace is
            // not the shell's, so the definition is exported the way the hook
            // exports its own functions
            Statement::SetFunction { name, body, hook } => {
                let body = if body.trim().is_empty() {
                    "    pass".into()
                } else {
                    indent_lines(body, "    ")
                };
                let define = format!("def {name}(*args, **kwargs):\n{body}");

                if hook {
                    format!("{define}\n__xonsh__.ctx['{name}'] = {name}")
                } else {
                    define
                }
            }
            // `del` raises for a name that was never defined, and the shell's
            // namespace is the context in both cases
            Statement::UnsetFunction { name, .. } => {
                format!("__xonsh__.ctx.pop('{name}', None)")
            }
            Statement::UnsetAlias { name, .. } => {
                format!("aliases.pop(\"{name}\", None)")
            }
            Statement::UnsetEnv { key, .. } => {
                format!("${{...}}.pop(\"{key}\", None)")
            }
        }
    }

    fn format_env_set_literal(&self, key: &str, value: &str) -> String {
        format!("${key} = {}", Self::quote_literal(value))
    }

    fn format_path_set_literal(&self, paths: &[String]) -> String {
        let value = paths
            .iter()
            .map(|path| Self::quote_literal(path))
            .collect::<Vec<_>>()
            .join(", ");

        format!("$PATH = [{value}]")
    }

    // https://xon.sh/events.html
    fn format_hook(&self, hook: Hook) -> Result<String, crate::ShellError> {
        Ok(normalize_newlines(match hook {
            Hook::Activate { command, function } | Hook::Deactivate { command, function } => {
                render_template(
                    include_str!("hooks/function/xonsh.xsh"),
                    &[("command", &command), ("function", &function)],
                )
            }
            Hook::RegisterHandlers { function } => render_template(
                include_str!("hooks/register/xonsh.xsh"),
                &[("function", &function)],
            ),
            Hook::UnregisterHandlers { function } => render_template(
                include_str!("hooks/unregister/xonsh.xsh"),
                &[("function", &function)],
            ),
        }))
    }

    fn get_config_path(&self, home_dir: &Path) -> PathBuf {
        get_config_dir(home_dir).join("xonsh").join("rc.xsh")
    }

    fn get_env_path(&self, home_dir: &Path) -> PathBuf {
        self.get_config_path(home_dir)
    }

    fn get_profile_paths(&self, home_dir: &Path) -> Vec<PathBuf> {
        ProfileSet::default()
            .insert(get_config_dir(home_dir).join("xonsh").join("rc.xsh"), 1)
            .insert(home_dir.join(".config").join("xonsh").join("rc.xsh"), 2)
            .insert(home_dir.join(".xonshrc"), 3)
            .into_list()
    }
}

impl fmt::Display for Xonsh {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "xonsh")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use starbase_sandbox::assert_snapshot;

    #[test]
    fn formats_env_var() {
        assert_eq!(
            Xonsh.format_env_set("PROTO_HOME", "$HOME/.proto"),
            r#"$PROTO_HOME = f"{$HOME}/.proto""#
        );
        assert_eq!(Xonsh.format_env_set("BOOL", "true"), r#"$BOOL = f"true""#);
        assert_eq!(Xonsh.format_env_set("FOO", "don't"), r#"$FOO = f"don't""#);
    }

    #[test]
    fn formats_activate_hook() {
        assert_snapshot!(
            Xonsh
                .format_hook(Hook::Activate {
                    command: "starbase hook xonsh".into(),
                    function: "_starbase_hook".into(),
                })
                .unwrap()
        );
    }

    #[test]
    fn formats_register_handlers_hook() {
        assert_snapshot!(
            Xonsh
                .format_hook(Hook::RegisterHandlers {
                    function: "_starbase_hook".into(),
                })
                .unwrap()
        );
    }

    #[test]
    fn formats_unregister_handlers_hook() {
        assert_snapshot!(
            Xonsh
                .format_hook(Hook::UnregisterHandlers {
                    function: "_starbase_hook".into(),
                })
                .unwrap()
        );
    }

    #[test]
    fn formats_path_prepend() {
        assert_eq!(
            Xonsh.format_path_prepend(&["$PROTO_HOME/shims".into(), "$PROTO_HOME/bin".into()]),
            r#"$PATH = [f"{$PROTO_HOME}/shims", f"{$PROTO_HOME}/bin"] + $PATH"#
        );
    }

    #[test]
    fn formats_path_set() {
        assert_eq!(
            Xonsh.format_path_set(&["$PROTO_HOME/shims".into(), "$PROTO_HOME/bin".into()]),
            r#"$PATH = [f"{$PROTO_HOME}/shims", f"{$PROTO_HOME}/bin"]"#
        );
    }

    #[test]
    fn escapes_xonsh_string_literals() {
        assert_eq!(
            Xonsh.format_env_set("VALUE", "a {value} with \\\"quotes\\\""),
            r#"$VALUE = f"a {{value}} with \\\"quotes\\\"""#
        );
    }

    #[test]
    fn test_profile_paths() {
        #[allow(deprecated)]
        let home_dir = std::env::home_dir().unwrap();

        assert_eq!(
            Xonsh::new().get_profile_paths(&home_dir),
            vec![
                home_dir.join(".config").join("xonsh").join("rc.xsh"),
                home_dir.join(".xonshrc"),
            ]
        );
    }

    #[test]
    fn formats_function_set() {
        assert_eq!(
            Xonsh.format_function_set("e2e", "echo hi"),
            "def e2e(*args, **kwargs):\n    echo hi"
        );
    }

    #[test]
    fn formats_function_unset() {
        assert_eq!(
            Xonsh.format_function_unset("e2e"),
            "__xonsh__.ctx.pop('e2e', None)"
        );
    }

    #[test]
    fn formats_hook_function() {
        assert_eq!(
            Xonsh.format(Statement::SetFunction {
                name: "e2e",
                body: "echo hi",
                hook: true
            }),
            "def e2e(*args, **kwargs):\n    echo hi\n__xonsh__.ctx['e2e'] = e2e"
        );
        assert_eq!(
            Xonsh.format(Statement::UnsetFunction {
                name: "e2e",
                hook: true
            }),
            "__xonsh__.ctx.pop('e2e', None)"
        );
    }

    #[test]
    fn formats_alias_set() {
        assert_eq!(
            Xonsh.format_alias_set("ll", "ls -la"),
            r#"aliases["ll"] = f"ls -la""#
        );
        assert_eq!(
            Xonsh.format_alias_set("proto", "$PROTO_HOME/bin/proto"),
            r#"aliases["proto"] = f"{$PROTO_HOME}/bin/proto""#
        );
        assert_eq!(
            Xonsh.format_alias_set("brace", "echo {value}"),
            r#"aliases["brace"] = f"echo {{value}}""#
        );
    }

    #[test]
    fn formats_alias_unset() {
        assert_eq!(Xonsh.format_alias_unset("ll"), r#"aliases.pop("ll", None)"#);
    }

    #[test]
    fn formats_env_unset() {
        assert_eq!(
            Xonsh.format_env_unset("PROTO_VERSION"),
            r#"${...}.pop("PROTO_VERSION", None)"#
        );
    }

    #[test]
    fn test_xonsh_quoting() {
        let xonsh = Xonsh::new();
        assert_eq!(xonsh.quote(""), "''");
        assert_eq!(xonsh.quote("simple"), "simple");
        assert_eq!(xonsh.quote("don't"), "\"don't\"");
        assert_eq!(xonsh.quote("say \"hello\""), "\"say \\\"hello\\\"\"");
        assert_eq!(xonsh.quote("price $5"), "\"price $5\"");
        assert_eq!(
            xonsh.quote("complex 'value' with \"quotes\" and \\backslashes\\"),
            "\"complex 'value' with \\\"quotes\\\" and \\\\backslashes\\\\\""
        );
    }
}
