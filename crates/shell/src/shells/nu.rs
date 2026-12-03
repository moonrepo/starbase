use super::Shell;
use crate::helpers::{
    ProfileSet, get_config_dir, get_env_key_native, get_env_var_regex, indent_lines,
    normalize_newlines, render_template,
};
use crate::hooks::*;
use crate::quoter::*;
use shell_quote::Quotable;
use std::fmt;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug)]
pub struct Nu;

impl Nu {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Self
    }

    /// The file a hook function writes its statements to. Keyed by pid, so
    /// concurrent sessions cannot read each other's statements, and by
    /// function, so two tools cannot clobber each other.
    fn staged_file(function: &str) -> String {
        format!(r#"$"($nu.temp-dir)/{function}-($nu.pid).nu""#)
    }

    /// The `pre_prompt` entry that applies the statements a hook function
    /// wrote. `source` requires a parse time constant path (a runtime path
    /// fails with `nu::shell::not_a_constant`), so the name is baked in.
    ///
    /// The entry is built from nothing but the function name, so every site
    /// that has to find it in the hook list can rebuild it and compare whole
    /// records. That comparison is type safe: nushell lets an entry be a
    /// string, a closure, or a record holding either, and `==` between
    /// mismatched types is simply false, whereas inspecting an entry's `code`
    /// is a hard error for the shapes that have none.
    fn apply_entry(function: &str) -> String {
        let file = Self::staged_file(function);
        let file_const = format!("{function}_file");

        // The file is emptied rather than removed once it has run, so the
        // entry can stay put and be re-parsed harmlessly on every prompt.
        // Removing itself would require the entry to contain its own text
        format!(
            "{{ code: '# {function} apply\nconst {file_const} = {file}\nsource ${file_const}\n\"\" | save --force ${file_const}' }}"
        )
    }

    fn join_path(&self, value: impl AsRef<str>) -> Option<String> {
        let parts = value
            .as_ref()
            .split(['/', '\\'])
            .filter(|part| !part.is_empty())
            .map(Self::quote_string)
            .collect::<Vec<_>>();

        if parts.is_empty() {
            None
        } else {
            Some(format!("path join {}", parts.join(" ")))
        }
    }

    /// Format a double-quoted string, in which nothing is interpolated.
    fn quote_string(value: impl AsRef<str>) -> String {
        let mut output = String::from("\"");

        Self::push_escaped(&mut output, value.as_ref(), false);
        output.push('"');
        output
    }

    /// Format an interpolated string, in which environment variables expand:
    /// `$FOO/bin` -> `$"($env.FOO)/bin"`. Parentheses are escaped, as they
    /// would otherwise run their contents as a command.
    fn interpolate_string(value: &str) -> String {
        let mut output = String::from("$\"");
        let mut last = 0;

        for cap in get_env_var_regex().captures_iter(value) {
            let env_match = cap.get(0).unwrap();

            Self::push_escaped(&mut output, &value[last..env_match.start()], true);
            output.push_str("($env.");
            output.push_str(get_env_key_native(cap.name("name").unwrap().as_str()));
            output.push(')');
            last = env_match.end();
        }

        Self::push_escaped(&mut output, &value[last..], true);
        output.push('"');
        output
    }

    // https://www.nushell.sh/book/working_with_strings.html#double-quoted-strings
    fn push_escaped(output: &mut String, value: &str, interpolated: bool) {
        for ch in value.chars() {
            match ch {
                '\0' => output.push_str("\\u{0}"),
                '\t' => output.push_str("\\t"),
                '\n' => output.push_str("\\n"),
                '\r' => output.push_str("\\r"),
                '"' => output.push_str("\\\""),
                '\\' => output.push_str("\\\\"),
                '(' if interpolated => output.push_str("\\("),
                ')' if interpolated => output.push_str("\\)"),
                _ => output.push(ch),
            }
        }
    }
}

impl Shell for Nu {
    fn create_quoter<'a>(&self, data: Quotable<'a>) -> Quoter<'a> {
        let mut options = QuoterOptions::default();

        // https://www.nushell.sh/book/working_with_strings.html
        options.quote_pairs.clear();
        options.quote_pairs.push(("'".into(), "'".into(), false));
        options.quote_pairs.push(("\"".into(), "\"".into(), false));
        options.quote_pairs.push(("r#".into(), "#".into(), false));
        options.quote_pairs.push(("`".into(), "`".into(), false));
        options.quote_pairs.push(("$'".into(), "'".into(), false));
        options.quote_pairs.push(("$\"".into(), "\"".into(), true));

        // https://www.nushell.sh/book/working_with_strings.html#double-quoted-strings
        options.replacements_expansion.insert('\0', "\\u{0}");

        Quoter::new(data, options)
    }

    // https://www.nushell.sh/book/configuration.html#environment
    fn format(&self, statement: Statement<'_>) -> String {
        match statement {
            Statement::ModifyPath {
                paths,
                key,
                orig_key,
                ..
            } => {
                // $FOO -> $env.FOO
                let env_regex = get_env_var_regex();
                let key = key.unwrap_or("PATH");

                let mut value = match orig_key {
                    Some(orig_key) => format!(
                        "$env.{} = ($env.{} | split row (char esep)\n",
                        get_env_key_native(key),
                        get_env_key_native(orig_key)
                    ),
                    None => format!("$env.{} = ([]\n", get_env_key_native(key),),
                };

                // https://www.nushell.sh/book/configuration.html#path-configuration
                for path in paths.iter().rev() {
                    value.push_str("  | prepend ");

                    match env_regex
                        .captures(path)
                        .filter(|cap| cap.get(0).is_some_and(|env_match| env_match.start() == 0))
                    {
                        Some(cap) => {
                            let env_match = cap.get(0).unwrap();
                            let path_without_env = &path[env_match.end()..];

                            value.push('(');
                            value.push_str(&format!("$env.{}", cap.name("name").unwrap().as_str()));

                            if let Some(join_path) = self.join_path(path_without_env) {
                                value.push_str(" | ");
                                value.push_str(&join_path);
                            }

                            value.push(')');
                        }
                        _ => {
                            value.push_str(&Self::quote_string(path));
                        }
                    }

                    value.push('\n');
                }

                value.push_str("  | uniq)");

                normalize_newlines(value)
            }
            Statement::SetAlias { name, value, .. } => {
                // A Nushell alias maps a name to an expression (a command line), not
                // to a string. Quoting the value (e.g. `alias ll = 'ls -la'`) would
                // alias to the string literal instead of running the command.
                format!("alias {name} = {value}")
            }
            Statement::SetEnv { key, value, .. } => {
                if value.starts_with("$HOME/") {
                    let path = value.trim_start_matches("$HOME/");
                    format!(
                        "$env.{} = ($env.{} | path join {})",
                        get_env_key_native(key),
                        get_env_key_native("HOME"),
                        Self::quote_string(path)
                    )
                } else if get_env_var_regex().is_match(value) {
                    format!(
                        "$env.{} = {}",
                        get_env_key_native(key),
                        Self::interpolate_string(value)
                    )
                } else {
                    // A bare word would be an external command call, so a
                    // value is always quoted
                    format!(
                        "$env.{} = {}",
                        get_env_key_native(key),
                        Self::quote_string(value)
                    )
                }
            }
            // Nu has no way to undefine a command, so removing one hides it
            Statement::SetFunction { name, body, .. } => {
                format!("def --env {name} [] {{\n{}\n}}", indent_lines(body, "    "))
            }
            Statement::UnsetFunction { name, .. } => {
                format!("hide {name}")
            }
            Statement::UnsetAlias { name, .. } => {
                format!("hide {name}")
            }
            Statement::UnsetEnv { key, .. } => {
                // A bare `hide-env` is a hard error when the variable is not
                // set, which would abort every statement after it, as the whole
                // list is applied as one sourced block. `hide` (for aliases) is
                // already tolerant of a missing name, so only this needs the flag.
                format!("hide-env --ignore-errors {}", get_env_key_native(key))
            }
        }
    }

    fn format_hook(&self, hook: Hook) -> Result<String, crate::ShellError> {
        // https://www.nushell.sh/book/hooks.html#adding-a-single-hook-to-existing-config
        Ok(normalize_newlines(match hook {
            Hook::Activate { command, function } | Hook::Deactivate { command, function } => {
                let file = Self::staged_file(&function);
                let apply = Self::apply_entry(&function);

                render_template(
                    include_str!("hooks/function/nu.nu"),
                    &[
                        ("apply", &apply),
                        ("command", &command),
                        ("file", &file),
                        ("function", &function),
                    ],
                )
            }
            Hook::RegisterHandlers { function } => render_template(
                include_str!("hooks/register/nu.nu"),
                &[("function", &function)],
            ),
            Hook::UnregisterHandlers { function } => {
                let apply = Self::apply_entry(&function);

                render_template(
                    include_str!("hooks/unregister/nu.nu"),
                    &[("apply", &apply), ("function", &function)],
                )
            }
        }))
    }

    fn get_config_path(&self, home_dir: &Path) -> PathBuf {
        get_config_dir(home_dir).join("nushell").join("config.nu")
    }

    fn get_env_path(&self, home_dir: &Path) -> PathBuf {
        get_config_dir(home_dir).join("nushell").join("env.nu")
    }

    fn get_env_regex(&self) -> regex::Regex {
        regex::Regex::new(r"\$env.(?<name>[A-Za-z0-9_]+)").unwrap()
    }

    // https://www.nushell.sh/book/configuration.html
    fn get_profile_paths(&self, home_dir: &Path) -> Vec<PathBuf> {
        let mut profiles = ProfileSet::default();
        let mut order = 0;
        let mut inc = || {
            order += 1;
            order
        };

        for name in ["config.nu", "env.nu"] {
            #[cfg(windows)]
            {
                profiles = profiles.insert(
                    home_dir
                        .join("AppData")
                        .join("Roaming")
                        .join("nushell")
                        .join(name),
                    inc(),
                );
            }

            profiles = profiles
                .insert(get_config_dir(home_dir).join("nushell").join(name), inc())
                .insert(home_dir.join(".config").join("nushell").join(name), inc());
        }

        profiles.into_list()
    }
}

impl fmt::Display for Nu {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "nu")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn formats_env_var() {
        assert_eq!(
            Nu.format_env_set("PROTO_HOME", "$HOME/.proto"),
            r#"$env.PROTO_HOME = ($env.HOME | path join ".proto")"#
        );
        assert_eq!(Nu.format_env_set("FOO", "don't"), r#"$env.FOO = "don't""#);
    }

    #[cfg(windows)]
    #[test]
    fn formats_env_var() {
        assert_eq!(
            Nu.format_env_set("PROTO_HOME", "$HOME/.proto"),
            r#"$env.PROTO_HOME = ($env.USERPROFILE | path join ".proto")"#
        );
        assert_eq!(Nu.format_env_set("FOO", "don't"), r#"$env.FOO = "don't""#);
    }

    #[cfg(unix)]
    #[test]
    fn formats_path_prepend() {
        assert_eq!(
            Nu.format_path_prepend(&["$PROTO_HOME/shims".into(), "$PROTO_HOME/bin".into()]),
            r#"$env.PATH = ($env.PATH | split row (char esep)
  | prepend ($env.PROTO_HOME | path join "bin")
  | prepend ($env.PROTO_HOME | path join "shims")
  | uniq)"#
        );

        assert_eq!(
            Nu.format_path_prepend(&["$HOME/with/sub/dir".into(), "/some/abs/path/bin".into()]),
            r#"$env.PATH = ($env.PATH | split row (char esep)
  | prepend "/some/abs/path/bin"
  | prepend ($env.HOME | path join "with" "sub" "dir")
  | uniq)"#
        );
    }

    #[cfg(unix)]
    #[test]
    fn formats_path_set() {
        assert_eq!(
            Nu.format_path_set(&["$PROTO_HOME/shims".into(), "$PROTO_HOME/bin".into()]),
            r#"$env.PATH = ([]
  | prepend ($env.PROTO_HOME | path join "bin")
  | prepend ($env.PROTO_HOME | path join "shims")
  | uniq)"#
        );

        assert_eq!(
            Nu.format_path_set(&["$HOME/with/sub/dir".into(), "/some/abs/path/bin".into()]),
            r#"$env.PATH = ([]
  | prepend "/some/abs/path/bin"
  | prepend ($env.HOME | path join "with" "sub" "dir")
  | uniq)"#
        );
    }

    #[cfg(windows)]
    #[test]
    fn formats_path_prepend() {
        assert_eq!(
            Nu.format_path_prepend(&["$PROTO_HOME/shims".into(), "$PROTO_HOME/bin".into()])
                .replace("\r\n", "\n"),
            r#"$env.Path = ($env.Path | split row (char esep)
  | prepend ($env.PROTO_HOME | path join "bin")
  | prepend ($env.PROTO_HOME | path join "shims")
  | uniq)"#
        );

        assert_eq!(
            Nu.format_path_prepend(&["$HOME/with/sub/dir".into(), "/some/abs/path/bin".into()])
                .replace("\r\n", "\n"),
            r#"$env.Path = ($env.Path | split row (char esep)
  | prepend "/some/abs/path/bin"
  | prepend ($env.HOME | path join "with" "sub" "dir")
  | uniq)"#
        );
    }

    #[cfg(windows)]
    #[test]
    fn formats_path_set() {
        assert_eq!(
            Nu.format_path_set(&["$PROTO_HOME/shims".into(), "$PROTO_HOME/bin".into()])
                .replace("\r\n", "\n"),
            r#"$env.Path = ([]
  | prepend ($env.PROTO_HOME | path join "bin")
  | prepend ($env.PROTO_HOME | path join "shims")
  | uniq)"#
        );

        assert_eq!(
            Nu.format_path_set(&["$HOME/with/sub/dir".into(), "/some/abs/path/bin".into()])
                .replace("\r\n", "\n"),
            r#"$env.Path = ([]
  | prepend "/some/abs/path/bin"
  | prepend ($env.HOME | path join "with" "sub" "dir")
  | uniq)"#
        );
    }

    #[cfg(unix)]
    #[test]
    fn quotes_paths_with_spaces() {
        assert_eq!(
            Nu.format_path_set(&["/tmp/a b".into()])
                .replace("\r\n", "\n"),
            r#"$env.PATH = ([]
  | prepend "/tmp/a b"
  | uniq)"#
        );
        assert_eq!(
            Nu.format_path_set(&["$HOME/a b/bin".into()])
                .replace("\r\n", "\n"),
            r#"$env.PATH = ([]
  | prepend ($env.HOME | path join "a b" "bin")
  | uniq)"#
        );
        assert_eq!(
            Nu.format_path_set(&["$HOME".into()]).replace("\r\n", "\n"),
            r#"$env.PATH = ([]
  | prepend ($env.HOME)
  | uniq)"#
        );
    }

    #[cfg(windows)]
    #[test]
    fn quotes_paths_with_spaces() {
        assert_eq!(
            Nu.format_path_set(&["/tmp/a b".into()])
                .replace("\r\n", "\n"),
            r#"$env.Path = ([]
  | prepend "/tmp/a b"
  | uniq)"#
        );
        assert_eq!(
            Nu.format_path_set(&["$HOME/a b/bin".into()])
                .replace("\r\n", "\n"),
            r#"$env.Path = ([]
  | prepend ($env.HOME | path join "a b" "bin")
  | uniq)"#
        );
        assert_eq!(
            Nu.format_path_set(&["$HOME".into()]).replace("\r\n", "\n"),
            r#"$env.Path = ([]
  | prepend ($env.HOME)
  | uniq)"#
        );
    }

    #[cfg(unix)]
    #[cfg(unix)]
    #[test]
    fn formats_activate_hook() {
        use starbase_sandbox::assert_snapshot;

        assert_snapshot!(
            Nu.format_hook(Hook::Activate {
                command: "starbase hook nu".into(),
                function: "_starbase_hook".into(),
            })
            .unwrap()
        );
    }

    #[cfg(unix)]
    #[cfg(unix)]
    #[test]
    fn formats_register_handlers_hook() {
        use starbase_sandbox::assert_snapshot;

        assert_snapshot!(
            Nu.format_hook(Hook::RegisterHandlers {
                function: "_starbase_hook".into(),
            })
            .unwrap()
        );
    }

    #[cfg(unix)]
    #[test]
    fn formats_unregister_handlers_hook() {
        use starbase_sandbox::assert_snapshot;

        assert_snapshot!(
            Nu.format_hook(Hook::UnregisterHandlers {
                function: "_starbase_hook".into(),
            })
            .unwrap()
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_profile_paths() {
        #[allow(deprecated)]
        let home_dir = std::env::home_dir().unwrap();

        assert_eq!(
            Nu::new().get_profile_paths(&home_dir),
            vec![
                home_dir.join(".config").join("nushell").join("config.nu"),
                home_dir.join(".config").join("nushell").join("env.nu"),
            ]
        );
    }

    #[cfg(windows)]
    #[test]
    fn test_profile_paths() {
        #[allow(deprecated)]
        let home_dir = std::env::home_dir().unwrap();

        assert_eq!(
            Nu::new().get_profile_paths(&home_dir),
            vec![
                home_dir
                    .join("AppData")
                    .join("Roaming")
                    .join("nushell")
                    .join("config.nu"),
                home_dir.join(".config").join("nushell").join("config.nu"),
                home_dir
                    .join("AppData")
                    .join("Roaming")
                    .join("nushell")
                    .join("env.nu"),
                home_dir.join(".config").join("nushell").join("env.nu"),
            ]
        );
    }

    #[test]
    fn quotes_env_value_that_the_quoter_leaves_bare() {
        // A bare word on the right of an assignment is parsed as an external
        // command call, which is a hard error
        assert_eq!(
            Nu.format_env_set("PROTO_ACTIVATED_ENV", "MY_VAR"),
            r#"$env.PROTO_ACTIVATED_ENV = "MY_VAR""#
        );
        assert_eq!(Nu.format_env_set("FOO", ""), r#"$env.FOO = """#);
    }

    #[test]
    fn formats_env_unset() {
        // Tolerates a variable that is not set, so that it cannot abort the
        // statements after it
        assert_eq!(
            Nu.format_env_unset("FOO"),
            format!("hide-env --ignore-errors {}", get_env_key_native("FOO"))
        );
    }

    #[test]
    fn formats_function_set() {
        assert_eq!(
            Nu.format_function_set("e2e", "echo hi"),
            "def --env e2e [] {\n    echo hi\n}"
        );
    }

    #[test]
    fn formats_function_unset() {
        assert_eq!(Nu.format_function_unset("e2e"), "hide e2e");
    }

    #[test]
    fn formats_alias_set() {
        assert_eq!(Nu.format_alias_set("ll", "ls -la"), "alias ll = ls -la");
    }

    #[test]
    fn formats_alias_unset() {
        assert_eq!(Nu.format_alias_unset("ll"), "hide ll");
    }

    #[test]
    fn test_nu_quoting() {
        assert_eq!(Nu.quote("hello"), "hello");
        assert_eq!(Nu.quote(""), "''");
        assert_eq!(Nu.quote("echo 'hello'"), "\"echo 'hello'\"");
        assert_eq!(Nu.quote("echo \"$HOME\""), "$\"echo \\\"$HOME\\\"\"");
        assert_eq!(Nu.quote("\"hello\""), "\"hello\"");
        assert_eq!(Nu.quote("\"hello\nworld\""), "\"hello\nworld\"");
        assert_eq!(Nu.quote("$'hello world'"), "$'hello world'");
        assert_eq!(Nu.quote("$''"), "$''");
        assert_eq!(Nu.quote("$\"hello world\""), "$\"hello world\"");
        assert_eq!(Nu.quote("$\"$HOME\""), "$\"$HOME\"");
        assert_eq!(Nu.quote("'hello'"), "'hello'");
    }
}
