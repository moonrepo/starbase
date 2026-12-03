use super::Shell;
use crate::helpers::{
    ProfileSet, get_config_dir, indent_lines, normalize_newlines, render_template,
};
use crate::hooks::*;
use crate::quoter::*;
use shell_quote::{Fish as FishQuoter, Quotable, QuoteRefExt};
use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Copy, Debug)]
pub struct Fish;

impl Fish {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Self
    }
}

/// Escape characters for a double-quoted string, in which `\"`, `\$` and `\\`
/// are the only escapes, so `\n`, `\t`, etc. would be taken as is. `$` is left
/// unescaped so that variables still expand.
/// https://fishshell.com/docs/current/language.html#quotes
fn fish_expansion_escape_chars() -> HashMap<char, &'static str> {
    HashMap::from_iter([('"', "\\\""), ('\\', "\\\\")])
}

// https://fishshell.com/docs/current/language.html#configuration
impl Shell for Fish {
    fn create_quoter<'a>(&self, data: Quotable<'a>) -> Quoter<'a> {
        Quoter::new(
            data,
            QuoterOptions {
                on_quote: Some(Arc::new(|data| data.quoted(FishQuoter))),
                replacements_expansion: fish_expansion_escape_chars(),
                ..Default::default()
            },
        )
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
                let escapes = fish_expansion_escape_chars();
                let value = paths
                    .iter()
                    .map(|path| apply_quote(Quotable::from(path.as_str()), ("\"", "\""), &escapes))
                    .collect::<Vec<_>>()
                    .join(" ");

                match orig_key {
                    Some(orig_key) => format!("set -gx {key} {value} ${orig_key};"),
                    None => format!("set -gx {key} {value};"),
                }
            }
            Statement::SetAlias { name, value, .. } => {
                format!("alias {} {};", name, self.quote(value))
            }
            Statement::SetEnv { key, value, .. } => {
                format!(
                    "set -gx {} {};",
                    key,
                    self.create_quoter(value.into()).quote_value()
                )
            }
            Statement::SetFunction { name, body, .. } => {
                format!("function {name};\n{}\nend;", indent_lines(body, "  "))
            }
            Statement::UnsetFunction { name, .. } => {
                format!("functions --erase {name};")
            }
            Statement::UnsetAlias { name, .. } => {
                format!("functions -e {name};")
            }
            Statement::UnsetEnv { key, .. } => {
                format!("set -ge {key};")
            }
        }
    }

    fn format_hook(&self, hook: Hook) -> Result<String, crate::ShellError> {
        Ok(normalize_newlines(match hook {
            Hook::Activate { command, function } | Hook::Deactivate { command, function } => {
                render_template(
                    include_str!("hooks/function/fish.fish"),
                    &[("command", &command), ("function", &function)],
                )
            }
            Hook::RegisterHandlers { function } => render_template(
                include_str!("hooks/register/fish.fish"),
                &[("function", &function)],
            ),
            Hook::UnregisterHandlers { function } => render_template(
                include_str!("hooks/unregister/fish.fish"),
                &[("function", &function)],
            ),
        }))
    }

    fn get_config_path(&self, home_dir: &Path) -> PathBuf {
        get_config_dir(home_dir).join("fish").join("config.fish")
    }

    fn get_env_path(&self, home_dir: &Path) -> PathBuf {
        self.get_config_path(home_dir)
    }

    fn get_profile_paths(&self, home_dir: &Path) -> Vec<PathBuf> {
        ProfileSet::default()
            .insert(get_config_dir(home_dir).join("fish").join("config.fish"), 1)
            .insert(home_dir.join(".config").join("fish").join("config.fish"), 2)
            .into_list()
    }
}

impl fmt::Display for Fish {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "fish")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use starbase_sandbox::assert_snapshot;

    #[test]
    fn formats_env_var() {
        assert_eq!(
            Fish.format_env_set("PROTO_HOME", "$HOME/.proto"),
            r#"set -gx PROTO_HOME "$HOME/.proto";"#
        );
    }

    #[test]
    fn formats_path_prepend() {
        assert_eq!(
            Fish.format_path_prepend(&["$PROTO_HOME/shims".into(), "$PROTO_HOME/bin".into()]),
            r#"set -gx PATH "$PROTO_HOME/shims" "$PROTO_HOME/bin" $PATH;"#
        );
    }

    #[test]
    fn formats_path_set() {
        assert_eq!(
            Fish.format_path_set(&["$PROTO_HOME/shims".into(), "$PROTO_HOME/bin".into()]),
            r#"set -gx PATH "$PROTO_HOME/shims" "$PROTO_HOME/bin";"#
        );
    }

    #[test]
    fn formats_activate_hook() {
        assert_snapshot!(
            Fish.format_hook(Hook::Activate {
                command: "starbase hook fish".into(),
                function: "_starbase_hook".into(),
            })
            .unwrap()
        );
    }

    #[test]
    fn formats_register_handlers_hook() {
        assert_snapshot!(
            Fish.format_hook(Hook::RegisterHandlers {
                function: "_starbase_hook".into(),
            })
            .unwrap()
        );
    }

    #[test]
    fn formats_unregister_handlers_hook() {
        assert_snapshot!(
            Fish.format_hook(Hook::UnregisterHandlers {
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
            Fish::new().get_profile_paths(&home_dir),
            vec![home_dir.join(".config").join("fish").join("config.fish")]
        );
    }

    #[test]
    fn formats_function_set() {
        assert_eq!(
            Fish.format_function_set("e2e", "echo hi"),
            "function e2e;\n  echo hi\nend;"
        );
    }

    #[test]
    fn formats_function_unset() {
        assert_eq!(Fish.format_function_unset("e2e"), "functions --erase e2e;");
    }

    #[test]
    fn formats_alias_set() {
        assert_eq!(Fish.format_alias_set("ll", "ls -la"), "alias ll ls' -la';");
    }

    #[test]
    fn formats_alias_unset() {
        assert_eq!(Fish.format_alias_unset("ll"), "functions -e ll;");
    }

    #[test]
    fn test_fish_quoting() {
        // assert_eq!(Fish.quote("\n"), r#"\n"#);
        // assert_eq!(Fish.quote("\t"), r#"\t"#);
        // assert_eq!(Fish.quote("\x07"), r#"\a"#);
        // assert_eq!(Fish.quote("\x08"), r#"\b"#);
        // assert_eq!(Fish.quote("\x1b"), r#"\e"#);
        // assert_eq!(Fish.quote("\x0c"), r#"\f"#);
        // assert_eq!(Fish.quote("\r"), r#"\r"#);
        // assert_eq!(Fish.quote("\x0a"), r#"\n"#);
        // assert_eq!(Fish.quote("\x0b"), r#"\v"#);
        // assert_eq!(Fish.quote("*"), r#""\*""#);
        // assert_eq!(Fish.quote("?"), r#""\?""#);
        // assert_eq!(Fish.quote("~"), r#""\~""#);
        // assert_eq!(Fish.quote("#"), r#""\#""#);
        // assert_eq!(Fish.quote("("), r#""\(""#);
        // assert_eq!(Fish.quote(")"), r#""\)""#);
        // assert_eq!(Fish.quote("{"), r#""\{""#);
        // assert_eq!(Fish.quote("}"), r#""\}""#);
        // assert_eq!(Fish.quote("["), r#""\[""#);
        // assert_eq!(Fish.quote("]"), r#""\]""#);
        // assert_eq!(Fish.quote("<"), r#""\<""#);
        // assert_eq!(Fish.quote(">"), r#""\>""#);
        // assert_eq!(Fish.quote("^"), r#""\^""#);
        // assert_eq!(Fish.quote("&"), r#""\&""#);
        // assert_eq!(Fish.quote("|"), r#""\|""#);
        // assert_eq!(Fish.quote(";"), r#""\;""#);
        // assert_eq!(Fish.quote("\""), r#""\"""#);
        assert_eq!(Fish.quote("$"), "'$'");
        assert_eq!(Fish.quote("$variable"), "\"$variable\"");
        assert_eq!(Fish.quote("value with spaces"), "value' with spaces'");
    }
}
