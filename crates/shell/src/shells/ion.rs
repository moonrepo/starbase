use super::Shell;
use crate::helpers::{ProfileSet, get_config_dir, get_env_var_regex, indent_lines};
use crate::hooks::*;
use crate::quoter::*;
use shell_quote::Quotable;
use std::fmt;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug)]
pub struct Ion;

impl Ion {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Self
    }

    // $FOO -> ${env::FOO}
    fn replace_env(&self, value: impl AsRef<str>) -> String {
        get_env_var_regex()
            .replace_all(value.as_ref(), "$${env::$name}")
            .to_string()
    }

    /// Quote a value as a single word, in which variables expand. A value without
    /// expansions is single-quoted, which is literal, and any other value is
    /// double-quoted, with `\` and `"` escaped.
    /// https://doc.redox-os.org/ion-manual/expansions/00-expansions.html
    fn quote_value(&self, value: &str) -> String {
        if self.create_quoter(value.into()).is_bareword() {
            return value.to_owned();
        }

        if !value.contains(['$', '@', '\'']) {
            return format!("'{value}'");
        }

        format!("\"{}\"", Self::escape_double_quoted(value))
    }

    fn escape_double_quoted(value: &str) -> String {
        value.replace('\\', "\\\\").replace('"', "\\\"")
    }
}

impl Shell for Ion {
    fn create_quoter<'a>(&self, data: Quotable<'a>) -> Quoter<'a> {
        let mut options = QuoterOptions {
            // https://github.com/redox-os/ion/blob/master/src/lib/expansion/methods/strings.rs
            // https://doc.redox-os.org/ion-manual/expansions/00-expansions.html
            quoted_syntax: vec![
                Syntax::Symbol("$".into()),
                Syntax::Pair("${".into(), "}".into()),
                Syntax::Pair("$(".into(), ")".into()),
                Syntax::Symbol("@".into()),
                Syntax::Pair("@{".into(), "}".into()),
                Syntax::Pair("@(".into(), ")".into()),
            ],
            unquoted_syntax: vec![
                // brace
                Syntax::Pair("{".into(), "}".into()),
            ],
            ..Default::default()
        };
        options.quote_pairs.push(("\"".into(), "\"".into(), false));

        Quoter::new(data, options)
    }

    // https://doc.redox-os.org/ion-manual/variables/05-exporting.html
    fn format(&self, statement: Statement<'_>) -> String {
        match statement {
            Statement::ModifyPath {
                paths,
                key,
                orig_key,
                ..
            } => {
                let key = key.unwrap_or("PATH");
                let value = Self::escape_double_quoted(&self.replace_env(paths.join(":")));

                match orig_key {
                    Some(orig_key) => format!(r#"export {key} = "{value}:${{env::{orig_key}}}""#,),
                    None => format!(r#"export {key} = "{value}""#,),
                }
            }
            Statement::SetAlias { name, value, .. } => {
                format!("alias {} = {}", self.quote(name), self.quote(value))
            }
            Statement::SetEnv { key, value, .. } => {
                format!(
                    "export {}={}",
                    self.quote(key),
                    self.quote_value(&self.replace_env(value))
                )
            }
            Statement::SetFunction { name, body, .. } => {
                format!("fn {name}\n{}\nend", indent_lines(body, "  "))
            }
            // Ion has no way to remove a function, so this is a comment rather
            // than a statement that would fail
            Statement::UnsetFunction { name, .. } => {
                format!("# no way to remove the {name} function")
            }
            Statement::UnsetAlias { name, .. } => {
                format!("unalias {}", self.quote(name))
            }
            Statement::UnsetEnv { key, .. } => {
                format!("drop {}", self.quote(key))
            }
        }
    }

    fn get_config_path(&self, home_dir: &Path) -> PathBuf {
        get_config_dir(home_dir).join("ion").join("initrc")
    }

    fn get_env_path(&self, home_dir: &Path) -> PathBuf {
        self.get_config_path(home_dir)
    }

    fn get_env_regex(&self) -> regex::Regex {
        regex::Regex::new(r"\$\{env::(?<name>[A-Za-z0-9_]+)\}").unwrap()
    }

    // https://doc.redox-os.org/ion-manual/general.html#xdg-app-dirs-support
    fn get_profile_paths(&self, home_dir: &Path) -> Vec<PathBuf> {
        ProfileSet::default()
            .insert(get_config_dir(home_dir).join("ion").join("initrc"), 1)
            .insert(home_dir.join(".config").join("ion").join("initrc"), 2)
            .into_list()
    }
}

impl fmt::Display for Ion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ion")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_env_var() {
        assert_eq!(
            Ion.format_env_set("PROTO_HOME", "$HOME/.proto"),
            r#"export PROTO_HOME="${env::HOME}/.proto""#
        );
        assert_eq!(Ion.format_env_set("FOO", "don't"), r#"export FOO="don't""#);
    }

    // Ion has no usable hook mechanism: its only hook point is the user's
    // own `PROMPT` function, and `eval`/`source` are gated behind unsafe
    // builtins that are not loaded by default.
    #[test]
    fn errors_for_every_hook() {
        for hook in [
            Hook::Activate {
                command: "starbase hook ion".into(),
                function: "_starbase_hook".into(),
            },
            Hook::Deactivate {
                command: "starbase deactivate ion".into(),
                function: "_starbase_deactivate".into(),
            },
            Hook::RegisterHandlers {
                function: "_starbase_hook".into(),
            },
            Hook::UnregisterHandlers {
                function: "_starbase_hook".into(),
            },
        ] {
            assert!(Ion.format_hook(hook).is_err());
        }
    }

    #[test]
    fn formats_path_prepend() {
        assert_eq!(
            Ion.format_path_prepend(&["$PROTO_HOME/shims".into(), "$PROTO_HOME/bin".into()]),
            r#"export PATH = "${env::PROTO_HOME}/shims:${env::PROTO_HOME}/bin:${env::PATH}""#
        );
    }

    #[test]
    fn formats_path_set() {
        assert_eq!(
            Ion.format_path_set(&["$PROTO_HOME/shims".into(), "$PROTO_HOME/bin".into()]),
            r#"export PATH = "${env::PROTO_HOME}/shims:${env::PROTO_HOME}/bin""#
        );
    }

    #[test]
    fn test_profile_paths() {
        #[allow(deprecated)]
        let home_dir = std::env::home_dir().unwrap();

        assert_eq!(
            Ion::new().get_profile_paths(&home_dir),
            vec![home_dir.join(".config").join("ion").join("initrc")]
        );
    }

    #[test]
    fn formats_function_set() {
        assert_eq!(
            Ion.format_function_set("e2e", "echo hi"),
            "fn e2e\n  echo hi\nend"
        );
    }

    #[test]
    fn formats_function_unset() {
        assert_eq!(
            Ion.format_function_unset("e2e"),
            "# no way to remove the e2e function"
        );
    }

    #[test]
    fn formats_alias_set() {
        assert_eq!(Ion.format_alias_set("ll", "ls -la"), "alias ll = 'ls -la'");
    }

    #[test]
    fn formats_alias_unset() {
        assert_eq!(Ion.format_alias_unset("ll"), "unalias ll");
    }

    #[test]
    fn test_ion_quoting() {
        assert_eq!(Ion.quote("simplevalue"), "simplevalue");
        assert_eq!(Ion.quote("value with spaces"), r#"'value with spaces'"#);
        assert_eq!(
            Ion.quote(r#"value "with" quotes"#),
            r#""value \"with\" quotes""#
        );
        assert_eq!(Ion.quote("$variable"), "\"$variable\"");
        assert_eq!(Ion.quote("{brace_expansion}"), "{brace_expansion}");
        assert_eq!(
            Ion.quote("value with 'single quotes'"),
            r#""value with 'single quotes'""#
        );
    }
}
