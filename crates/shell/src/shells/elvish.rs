use super::Shell;
use crate::helpers::{
    PATH_DELIMITER, ProfileSet, get_config_dir, get_env_var_regex, indent_lines,
    normalize_newlines, render_template,
};
use crate::hooks::*;
use crate::quoter::*;
use shell_quote::Quotable;
use std::fmt;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug)]
pub struct Elvish;

impl Elvish {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Self
    }

    /// Format a value as a single word. A double-quoted string expands nothing,
    /// so the value is compounded from single-quoted parts and bare variables:
    /// `$FOO/bin` -> `$E:FOO'/bin'`, and `$HOME` -> `{~}`.
    fn format_value(&self, value: &str) -> String {
        let env_regex = get_env_var_regex();

        if !env_regex.is_match(value) && self.create_quoter(value.into()).is_bareword() {
            return value.to_owned();
        }

        let mut output = String::new();
        let mut last = 0;

        for cap in env_regex.captures_iter(value) {
            let env_match = cap.get(0).unwrap();

            Self::push_literal(&mut output, &value[last..env_match.start()]);

            match cap.name("name").unwrap().as_str() {
                "HOME" => output.push_str("{~}"),
                name => {
                    output.push_str("$E:");
                    output.push_str(name);
                }
            }

            last = env_match.end();
        }

        Self::push_literal(&mut output, &value[last..]);

        if output.is_empty() {
            output.push_str("''");
        }

        output
    }

    // A single-quoted string is literal, and `''` is its only escape
    // https://elv.sh/ref/language.html#single-quoted-string
    fn push_literal(output: &mut String, value: &str) {
        if !value.is_empty() {
            output.push('\'');
            output.push_str(&value.replace('\'', "''"));
            output.push('\'');
        }
    }
}

// https://elv.sh/ref/command.html#using-elvish-interactivelyn
impl Shell for Elvish {
    fn create_quoter<'a>(&self, data: Quotable<'a>) -> Quoter<'a> {
        let mut options = QuoterOptions {
            quoted_syntax: vec![],
            // https://elv.sh/learn/tour.html#brace-expansion
            unquoted_syntax: vec![
                // brace
                Syntax::Pair("{".into(), "}".into()),
                // tilde
                Syntax::Symbol("{~}".into()),
                // file, glob
                Syntax::Symbol("**".into()),
                Syntax::Symbol("*".into()),
                Syntax::Symbol("?".into()),
            ],
            ..Default::default()
        };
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
                    .map(|path| self.format_value(path))
                    .collect::<Vec<_>>()
                    .join(" ");

                match orig_key {
                    Some(orig_key) => {
                        if orig_key == "PATH" {
                            format!("set paths = [{value} $@paths];")
                        } else {
                            format!(
                                "set-env {key} {};",
                                self.format_value(&format!(
                                    "{}{PATH_DELIMITER}${orig_key}",
                                    paths.join(PATH_DELIMITER)
                                ))
                            )
                        }
                    }
                    None => format!("set paths = [{value}];"),
                }
            }
            // `@_` forwards the arguments, which a bare `fn` body would
            // reject. A hook evaluates its statements in a namespace that is
            // dropped when `eval` returns, so there the alias is added to the
            // interactive namespace instead, the way the hook adds its own
            // functions
            Statement::SetAlias { name, value, hook } => {
                if hook {
                    format!(
                        "try {{ edit:add-vars [&'{name}~'={{|@_| {value} $@_ }}] }} catch _ {{ }}"
                    )
                } else {
                    format!("fn {name} {{|@_| {value} $@_ }}")
                }
            }
            Statement::SetEnv { key, value, .. } => {
                format!("set-env {} {};", self.quote(key), self.format_value(value))
            }
            // An alias lives in the `{name}~` slot, not `{name}`. A hook
            // cannot use `del`, since a missing variable is a compilation
            // error, which would take down every statement sharing the `eval`
            // rather than just this one. `edit:del-vars` tolerates a name that
            // was never added
            // A hook evaluates its statements in a namespace that is thrown
            // away, so the definition is added to the interactive namespace
            // instead, the way the hook adds its own functions
            Statement::SetFunction { name, body, hook } => {
                let body = indent_lines(body, "  ");

                if hook {
                    format!("try {{ edit:add-vars [&'{name}~'={{|@_|\n{body}\n}}] }} catch _ {{ }}")
                } else {
                    format!("fn {name} {{|@_|\n{body}\n}}")
                }
            }
            // `del` on a missing name is a compilation error, which a hook
            // cannot afford, since it would take down every statement sharing
            // the `eval`
            Statement::UnsetFunction { name, hook } => {
                if hook {
                    format!("try {{ edit:del-vars ['{name}~'] }} catch _ {{ }}")
                } else {
                    format!("del {name}~")
                }
            }
            Statement::UnsetAlias { name, hook } => {
                if hook {
                    format!("try {{ edit:del-vars ['{name}~'] }} catch _ {{ }}")
                } else {
                    format!("del {name}~")
                }
            }
            Statement::UnsetEnv { key, .. } => {
                format!("unset-env {};", self.quote(key))
            }
        }
    }

    fn format_hook(&self, hook: Hook) -> Result<String, crate::ShellError> {
        Ok(normalize_newlines(match hook {
            Hook::Activate { command, function } | Hook::Deactivate { command, function } => {
                render_template(
                    include_str!("hooks/function/elvish.elv"),
                    &[("command", &command), ("function", &function)],
                )
            }
            Hook::RegisterHandlers { function } => render_template(
                include_str!("hooks/register/elvish.elv"),
                &[("function", &function)],
            ),
            Hook::UnregisterHandlers { function } => render_template(
                include_str!("hooks/unregister/elvish.elv"),
                &[("function", &function)],
            ),
        }))
    }

    fn get_config_path(&self, home_dir: &Path) -> PathBuf {
        get_config_dir(home_dir).join("elvish").join("rc.elv")
    }

    fn get_env_path(&self, home_dir: &Path) -> PathBuf {
        self.get_config_path(home_dir)
    }

    fn get_env_regex(&self) -> regex::Regex {
        regex::Regex::new(r"\$E:(?<name>[A-Za-z0-9_]+)").unwrap()
    }

    // https://elv.sh/ref/command.html#rc-file
    fn get_profile_paths(&self, home_dir: &Path) -> Vec<PathBuf> {
        let mut profiles = ProfileSet::default()
            .insert(get_config_dir(home_dir).join("elvish").join("rc.elv"), 1)
            .insert(home_dir.join(".config").join("elvish").join("rc.elv"), 2);

        #[cfg(windows)]
        {
            profiles = profiles.insert(
                home_dir
                    .join("AppData")
                    .join("Roaming")
                    .join("elvish")
                    .join("rc.elv"),
                3,
            );
        }

        profiles = profiles.insert(home_dir.join(".elvish").join("rc.elv"), 4); // Legacy
        profiles.into_list()
    }
}

impl fmt::Display for Elvish {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "elvish")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use starbase_sandbox::assert_snapshot;

    #[test]
    fn formats_env_var() {
        assert_eq!(
            Elvish.format_env_set("PROTO_HOME", "$HOME/.proto"),
            "set-env PROTO_HOME {~}'/.proto';"
        );
        assert_eq!(Elvish.format_env_set("FOO", "bar"), "set-env FOO bar;");
        assert_eq!(
            Elvish.format_env_set("FOO", "don't"),
            "set-env FOO 'don''t';"
        );
    }

    #[cfg(unix)]
    #[test]
    fn formats_path_prepend() {
        assert_eq!(
            Elvish.format_path_prepend(&["$PROTO_HOME/shims".into(), "$PROTO_HOME/bin".into()]),
            r#"set paths = [$E:PROTO_HOME'/shims' $E:PROTO_HOME'/bin' $@paths];"#
        );
    }

    #[cfg(windows)]
    #[test]
    fn formats_path_prepend() {
        assert_eq!(
            Elvish.format_path_prepend(&["$PROTO_HOME/shims".into(), "$PROTO_HOME/bin".into()]),
            r#"set paths = [$E:PROTO_HOME'/shims' $E:PROTO_HOME'/bin' $@paths];"#
        );
    }

    #[test]
    fn formats_path_set() {
        assert_eq!(
            Elvish.format_path_set(&["$PROTO_HOME/shims".into(), "$PROTO_HOME/bin".into()]),
            r#"set paths = [$E:PROTO_HOME'/shims' $E:PROTO_HOME'/bin'];"#
        );
    }

    #[test]
    fn formats_activate_hook() {
        assert_snapshot!(
            Elvish
                .format_hook(Hook::Activate {
                    command: "starbase hook elvish".into(),
                    function: "_starbase_hook".into(),
                })
                .unwrap()
        );
    }

    #[test]
    fn formats_register_handlers_hook() {
        assert_snapshot!(
            Elvish
                .format_hook(Hook::RegisterHandlers {
                    function: "_starbase_hook".into(),
                })
                .unwrap()
        );
    }

    #[test]
    fn formats_unregister_handlers_hook() {
        assert_snapshot!(
            Elvish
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

        if cfg!(windows) {
            assert_eq!(
                Elvish::new().get_profile_paths(&home_dir),
                vec![
                    home_dir.join(".config").join("elvish").join("rc.elv"),
                    home_dir
                        .join("AppData")
                        .join("Roaming")
                        .join("elvish")
                        .join("rc.elv"),
                    home_dir.join(".elvish").join("rc.elv"),
                ]
            );
        } else {
            assert_eq!(
                Elvish::new().get_profile_paths(&home_dir),
                vec![
                    home_dir.join(".config").join("elvish").join("rc.elv"),
                    home_dir.join(".elvish").join("rc.elv"),
                ]
            );
        }
    }

    #[test]
    fn formats_function_set() {
        assert_eq!(
            Elvish.format_function_set("e2e", "echo hi"),
            "fn e2e {|@_|\n  echo hi\n}"
        );
    }

    #[test]
    fn formats_function_unset() {
        assert_eq!(Elvish.format_function_unset("e2e"), "del e2e~");
    }

    #[test]
    fn formats_hook_function() {
        assert_eq!(
            Elvish.format(Statement::SetFunction {
                name: "e2e",
                body: "echo hi",
                hook: true
            }),
            "try { edit:add-vars [&'e2e~'={|@_|\n  echo hi\n}] } catch _ { }"
        );
        assert_eq!(
            Elvish.format(Statement::UnsetFunction {
                name: "e2e",
                hook: true
            }),
            "try { edit:del-vars ['e2e~'] } catch _ { }"
        );
    }

    #[test]
    fn formats_alias_set() {
        assert_eq!(
            Elvish.format_alias_set("ll", "ls -la"),
            "fn ll {|@_| ls -la $@_ }"
        );
    }

    #[test]
    fn formats_alias_unset() {
        // The alias is a function, which lives in the `~` slot
        assert_eq!(Elvish.format_alias_unset("ll"), "del ll~");
    }

    #[test]
    fn formats_hook_alias_set() {
        assert_eq!(
            Elvish.format(Statement::SetAlias {
                name: "ll",
                value: "ls -la",
                hook: true
            }),
            "try { edit:add-vars [&'ll~'={|@_| ls -la $@_ }] } catch _ { }"
        );
        assert_eq!(
            Elvish.format(Statement::SetAlias {
                name: "..",
                value: "cd ..",
                hook: true
            }),
            "try { edit:add-vars [&'..~'={|@_| cd .. $@_ }] } catch _ { }"
        );
    }

    #[test]
    fn formats_hook_alias_unset() {
        assert_eq!(
            Elvish.format(Statement::UnsetAlias {
                name: "ll",
                hook: true
            }),
            "try { edit:del-vars ['ll~'] } catch _ { }"
        );
    }

    #[test]
    fn test_elvish_quoting() {
        // Barewords
        assert_eq!(Elvish.quote("simple"), "simple");
        assert_eq!(Elvish.quote("a123"), "a123");
        assert_eq!(Elvish.quote("foo_bar"), "foo_bar");
        assert_eq!(Elvish.quote("A"), "A");

        // Single quotes
        assert_eq!(Elvish.quote("it's"), "\"it's\"");
        assert_eq!(Elvish.quote("value'with'quotes"), "\"value'with'quotes\"");

        // Double quotes
        assert_eq!(Elvish.quote("value with spaces"), r#"'value with spaces'"#);
        assert_eq!(
            Elvish.quote("value\"with\"quotes"),
            r#""value\"with\"quotes""#
        );
        assert_eq!(
            Elvish.quote("value\nwith\nnewlines"),
            r#""value\nwith\nnewlines""#
        );
        assert_eq!(Elvish.quote("value\twith\ttabs"), r#""value\twith\ttabs""#);
        assert_eq!(
            Elvish.quote("value\\with\\backslashes"),
            r#""value\\with\\backslashes""#
        );

        // Escape sequences
        assert_eq!(Elvish.quote("\x41"), "A"); // A is a bareword
        assert_eq!(Elvish.quote("\u{0041}"), "A"); // A is a bareword
        assert_eq!(Elvish.quote("\x09"), r#""\t""#);
        assert_eq!(Elvish.quote("\x07"), r#""\a""#);
        assert_eq!(Elvish.quote("\x1B"), r#""\e""#);

        // Unsupported sequences
        assert_eq!(Elvish.quote("\0"), "\"\x00\"".to_string());
    }
}
