//! Reading and writing freedesktop.org desktop entries, including `Exec` lines.
//!
//! `Exec` is split into an argument vector here and never handed to a shell.

use thiserror::Error;

pub const MAIN: &str = "Desktop Entry";

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DesktopEntry {
    pub groups: Vec<Group>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Group {
    pub name: String,
    pub entries: Vec<(String, String)>,
}

impl Group {
    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }

    pub fn set(&mut self, key: &str, value: impl Into<String>) {
        let value = value.into();
        match self.entries.iter_mut().find(|(k, _)| k == key) {
            Some((_, v)) => *v = value,
            None => self.entries.push((key.to_owned(), value)),
        }
    }

    pub fn remove(&mut self, key: &str) {
        self.entries.retain(|(k, _)| k != key);
    }

    pub fn bool(&self, key: &str) -> bool {
        self.get(key) == Some("true")
    }

    pub fn list(&self, key: &str) -> Vec<String> {
        self.get(key)
            .unwrap_or_default()
            .split(';')
            .filter(|s| !s.is_empty())
            .map(unescape)
            .collect()
    }

    /// Looks up a translated value: `Name[de_AT]`, then `Name[de]`, then `Name`.
    pub fn localized(&self, key: &str, locale: &str) -> Option<String> {
        let base = locale.split(['.', '@']).next().unwrap_or_default();
        let lang = base.split('_').next().unwrap_or_default();
        [base, lang]
            .iter()
            .filter(|l| !l.is_empty())
            .find_map(|l| self.get(&format!("{key}[{l}]")))
            .or_else(|| self.get(key))
            .map(unescape)
    }
}

impl DesktopEntry {
    pub fn parse(text: &str) -> Self {
        let mut groups: Vec<Group> = Vec::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                groups.push(Group { name: name.to_owned(), entries: Vec::new() });
            } else if let (Some(group), Some((k, v))) = (groups.last_mut(), line.split_once('=')) {
                let k = k.trim_end();
                // The first occurrence of a key wins, as in GLib and KDE.
                if group.get(k).is_none() {
                    group.entries.push((k.to_owned(), v.trim_start().to_owned()));
                }
            }
        }
        Self { groups }
    }

    pub fn group(&self, name: &str) -> Option<&Group> {
        self.groups.iter().find(|g| g.name == name)
    }

    pub fn group_mut(&mut self, name: &str) -> Option<&mut Group> {
        self.groups.iter_mut().find(|g| g.name == name)
    }

    pub fn main(&self) -> Option<&Group> {
        self.group(MAIN)
    }

    pub fn action(&self, id: &str) -> Option<&Group> {
        self.group(&format!("Desktop Action {id}"))
    }
}

impl std::fmt::Display for DesktopEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (i, group) in self.groups.iter().enumerate() {
            if i > 0 {
                writeln!(f)?;
            }
            writeln!(f, "[{}]", group.name)?;
            for (k, v) in &group.entries {
                writeln!(f, "{k}={v}")?;
            }
        }
        Ok(())
    }
}

pub fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

pub fn escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\t', "\\t")
        .replace('\r', "\\r")
}

#[derive(Debug, Error, PartialEq)]
pub enum ExecError {
    #[error("the launch command is empty")]
    Empty,
    #[error("the launch command has an unclosed quote")]
    UnclosedQuote,
    #[error("this application opens one file at a time, but {0} were given")]
    TooManyFiles(usize),
}

/// Splits an `Exec` value (as stored in the file) into arguments. Field codes
/// such as `%U` are left in place.
pub fn split_exec(raw: &str) -> Result<Vec<String>, ExecError> {
    let text = unescape(raw);
    let mut args = Vec::new();
    let mut current = String::new();
    let mut started = false;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' | '\n' => {
                if started {
                    args.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            '"' => {
                started = true;
                loop {
                    match chars.next().ok_or(ExecError::UnclosedQuote)? {
                        '"' => break,
                        '\\' => match chars.next().ok_or(ExecError::UnclosedQuote)? {
                            e @ ('"' | '`' | '$' | '\\') => current.push(e),
                            e => {
                                current.push('\\');
                                current.push(e);
                            }
                        },
                        e => current.push(e),
                    }
                }
            }
            '\'' => {
                started = true;
                loop {
                    match chars.next().ok_or(ExecError::UnclosedQuote)? {
                        '\'' => break,
                        e => current.push(e),
                    }
                }
            }
            '\\' => {
                started = true;
                current.push(chars.next().unwrap_or('\\'));
            }
            c => {
                started = true;
                current.push(c);
            }
        }
    }
    if started {
        args.push(current);
    }
    if args.is_empty() { Err(ExecError::Empty) } else { Ok(args) }
}

/// Values for the field codes that describe the entry itself.
#[derive(Debug, Default, Clone)]
pub struct FieldContext<'a> {
    pub name: &'a str,
    pub icon: Option<&'a str>,
    pub desktop_file: Option<&'a str>,
}

/// Replaces field codes. Each file stays one argument whatever it contains.
///
/// Without a code for files they go at the end, as they would if the command were
/// run directly. `xdg-terminal-exec` relies on that: it starts a terminal through
/// its menu entry and adds `-e command`.
pub fn expand_exec(
    args: &[String],
    files: &[String],
    ctx: &FieldContext,
) -> Result<Vec<String>, ExecError> {
    let mut out = Vec::new();
    for arg in args {
        match arg.as_str() {
            "%F" | "%U" => out.extend(files.iter().cloned()),
            "%f" | "%u" => match files {
                [] => {}
                [one] => out.push(one.clone()),
                many => return Err(ExecError::TooManyFiles(many.len())),
            },
            "%i" => {
                if let Some(icon) = ctx.icon.filter(|i| !i.is_empty()) {
                    out.push("--icon".into());
                    out.push(icon.into());
                }
            }
            _ => out.push(expand_inline(arg, files, ctx)?),
        }
    }
    if out.is_empty() {
        return Err(ExecError::Empty);
    }
    if file_field_code(args).is_none() {
        out.extend(files.iter().cloned());
    }
    Ok(out)
}

fn expand_inline(arg: &str, files: &[String], ctx: &FieldContext) -> Result<String, ExecError> {
    let mut out = String::new();
    let mut chars = arg.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('%') | None => out.push('%'),
            Some('c') => out.push_str(ctx.name),
            Some('k') => out.push_str(ctx.desktop_file.unwrap_or_default()),
            Some('f' | 'u' | 'F' | 'U') => {
                if files.len() > 1 {
                    return Err(ExecError::TooManyFiles(files.len()));
                }
                out.push_str(files.first().map(String::as_str).unwrap_or_default());
            }
            // Deprecated codes expand to nothing.
            Some('d' | 'D' | 'n' | 'N' | 'v' | 'm' | 'i') => {}
            Some(other) => {
                out.push('%');
                out.push(other);
            }
        }
    }
    Ok(out)
}

/// The file field code used by an `Exec` line, if any, so a generated launcher
/// accepts files in the same way as the original.
pub fn file_field_code(args: &[String]) -> Option<&'static str> {
    args.iter().find_map(|a| {
        ["%U", "%u", "%F", "%f"].into_iter().find(|code| a.contains(code))
    })
}

/// Quotes one literal argument for an `Exec` line, including the extra string
/// escaping layer and `%` doubling.
pub fn quote_exec_arg(arg: &str) -> String {
    let safe = |c: char| c.is_ascii_alphanumeric() || "-_./:=,+@".contains(c);
    let doubled = arg.replace('%', "%%");
    if !arg.is_empty() && arg.chars().all(safe) {
        return doubled;
    }
    let mut quoted = String::from("\"");
    for c in doubled.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    quoted.push('"');
    escape(&quoted)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn splits_quotes_and_spaces() {
        assert_eq!(
            split_exec(r#""/home/u/My App.AppImage" --flag='a b' %F"#).unwrap(),
            v(&["/home/u/My App.AppImage", "--flag=a b", "%F"])
        );
        assert_eq!(split_exec(r#"a "b"#), Err(ExecError::UnclosedQuote));
        assert_eq!(split_exec("  "), Err(ExecError::Empty));
    }

    #[test]
    fn shell_syntax_is_only_text() {
        assert_eq!(
            split_exec("app $(reboot) ; rm").unwrap(),
            v(&["app", "$(reboot)", ";", "rm"])
        );
        let out = expand_exec(
            &v(&["app", "%F"]),
            &v(&["a; rm -rf ~", "$(x) y"]),
            &FieldContext::default(),
        )
        .unwrap();
        assert_eq!(out, v(&["app", "a; rm -rf ~", "$(x) y"]));
    }

    #[test]
    fn expands_field_codes() {
        let ctx = FieldContext { name: "Name", icon: Some("ico"), desktop_file: Some("/x.desktop") };
        assert_eq!(
            expand_exec(&v(&["a", "%i", "%c", "%k", "100%%", "%u"]), &[], &ctx).unwrap(),
            v(&["a", "--icon", "ico", "Name", "/x.desktop", "100%"])
        );
        assert_eq!(
            expand_exec(&v(&["a", "%f"]), &v(&["1", "2"]), &ctx),
            Err(ExecError::TooManyFiles(2))
        );
        assert_eq!(
            expand_exec(&v(&["term"]), &v(&["-e", "vim", "a b"]), &ctx).unwrap(),
            v(&["term", "-e", "vim", "a b"])
        );
        // Flatpak's file-forwarding markers pass through untouched.
        assert_eq!(
            expand_exec(&v(&["f", "@@u", "%u", "@@"]), &v(&["http://x"]), &ctx).unwrap(),
            v(&["f", "@@u", "http://x", "@@"])
        );
    }

    #[test]
    fn quoting_round_trips() {
        for s in ["plain", "with space", "q\"uote", "b\\slash", "$HOME", "100%", "`x`", "", "ü"] {
            let line = format!("prog {}", quote_exec_arg(s));
            let args = split_exec(&line).unwrap();
            let out = expand_exec(&args, &[], &FieldContext::default()).unwrap();
            assert_eq!(out, v(&["prog", s]), "failed for {s:?} -> {line}");
        }
    }

    #[test]
    fn localized_lookup_falls_back() {
        let e = DesktopEntry::parse("[Desktop Entry]\nName=Files\nName[de]=Dateien\n");
        let g = e.main().unwrap();
        assert_eq!(g.localized("Name", "de_AT.UTF-8").unwrap(), "Dateien");
        assert_eq!(g.localized("Name", "fr_FR").unwrap(), "Files");
    }
}
