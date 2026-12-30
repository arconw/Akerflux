//! Fields of a script: what a run asks for, and how a value gets into the
//! command as literal text, never as shell code.
//!
//! The command only refers to variables. The values are set in front of it, in
//! one quoting that sh, bash, zsh and fish read alike, so a shell never parses
//! a value again. Where the scan below misreads the quoting around a field, the
//! command gets wrong text, never a value as code.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet, VecDeque};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FieldKind {
    #[default]
    Text,
    Select,
    Checkbox,
}

impl FieldKind {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Select => "select",
            Self::Checkbox => "checkbox",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptField {
    /// The command names the field as `{id}`.
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(rename = "type", default)]
    pub kind: FieldKind,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<String>,
    /// The values that are chosen when a run starts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub defaults: Vec<String>,
}

impl ScriptField {
    #[must_use]
    pub fn label(&self) -> &str {
        if self.name.is_empty() { &self.id } else { &self.name }
    }

    /// A checkbox without values: one switch that gives `true` or `false`.
    fn is_switch(&self) -> bool {
        self.kind == FieldKind::Checkbox && self.values.is_empty()
    }

    /// One line that tells what the field takes.
    #[must_use]
    pub fn summary(&self) -> String {
        let values = self
            .values
            .iter()
            .map(|value| {
                if self.defaults.contains(value) { format!("{value} (default)") } else { value.clone() }
            })
            .collect::<Vec<_>>()
            .join(", ");
        let takes = match self.kind {
            _ if self.is_switch() => "checkbox true or false".to_owned(),
            FieldKind::Text => "text".to_owned(),
            FieldKind::Select => format!("select one of {values}"),
            FieldKind::Checkbox => format!("checkbox any of {values}"),
        };
        format!("{}: {takes}", self.id)
    }
}

/// The values of a run by field ID. A checkbox with values has one entry per
/// ticked value, every other field exactly one.
pub type FieldValues = BTreeMap<String, Vec<String>>;

fn variable(id: &str) -> String {
    id.replace('-', "_")
}

fn valid_id(id: &str) -> bool {
    id.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn has_control(text: &str) -> bool {
    text.chars().any(|c| c.is_control() && c != '\t')
}

pub fn validate_fields(fields: &[ScriptField]) -> Result<(), String> {
    let mut variables = HashSet::new();
    for field in fields {
        let id = &field.id;
        if !valid_id(id) {
            return Err(format!(
                "field id “{id}” must start with a letter or _ and hold only letters, digits, _ and -"
            ));
        }
        // Windows reads variable names without case.
        if !variables.insert(variable(id).to_ascii_lowercase()) {
            return Err(format!("field id “{id}” is used twice"));
        }
        if has_control(&field.name) {
            return Err(format!("the name of field “{id}” must be one line of text"));
        }
        if field.kind == FieldKind::Text && !(field.values.is_empty() && field.defaults.is_empty()) {
            return Err(format!("text field “{id}” takes no values"));
        }
        if field.kind == FieldKind::Select && field.values.is_empty() {
            return Err(format!("select field “{id}” needs at least one value"));
        }
        let mut values = HashSet::new();
        for value in &field.values {
            if value.is_empty() || has_control(value) {
                return Err(format!("field “{id}” has an empty value or one with several lines"));
            }
            if !values.insert(value) {
                return Err(format!("field “{id}” lists the value “{value}” twice"));
            }
        }
        if let Some(value) = field.defaults.iter().find(|value| !values.contains(value)) {
            return Err(format!("field “{id}” has the default “{value}”, which is not one of its values"));
        }
        if field.kind == FieldKind::Select && field.defaults.len() > 1 {
            return Err(format!("select field “{id}” can have only one default"));
        }
    }
    Ok(())
}

/// Checks what a run was given against the fields and fills in the defaults.
pub fn resolve(fields: &[ScriptField], given: &FieldValues) -> Result<FieldValues, String> {
    let wanted = || {
        let list = fields.iter().map(ScriptField::summary).collect::<Vec<_>>();
        if list.is_empty() {
            "The script has no fields.".to_owned()
        } else {
            format!("The fields of the script:\n{}", list.join("\n"))
        }
    };
    if let Some(id) = given.keys().find(|id| !fields.iter().any(|field| field.id == **id)) {
        return Err(format!("There is no field “{id}”. {}", wanted()));
    }
    let mut resolved = FieldValues::new();
    for field in fields {
        let id = &field.id;
        let given = given.get(id);
        if let Some(value) = given.into_iter().flatten().find(|value| has_control(value)) {
            return Err(format!("The value {value:?} of field “{id}” must be one line of text."));
        }
        let single = || match given.map(Vec::as_slice) {
            Some([value]) => Ok(Some(value.clone())),
            Some(_) => Err(format!("Field “{id}” takes one value.")),
            None => Ok(None),
        };
        let values = match field.kind {
            FieldKind::Text => {
                vec![single()?.ok_or_else(|| format!("Field “{id}” has no value. {}", wanted()))?]
            }
            FieldKind::Select => {
                let value = single()?
                    .or_else(|| field.defaults.first().cloned())
                    .ok_or_else(|| format!("Field “{id}” has no value. {}", wanted()))?;
                if !field.values.contains(&value) {
                    return Err(format!("“{value}” is not a value of field “{id}”. {}", wanted()));
                }
                vec![value]
            }
            FieldKind::Checkbox if field.is_switch() => {
                let value = single()?.unwrap_or_else(|| "false".into());
                if value != "true" && value != "false" {
                    return Err(format!("Field “{id}” takes true or false."));
                }
                vec![value]
            }
            FieldKind::Checkbox => {
                let ticked = match given {
                    // An empty value alone ticks nothing.
                    Some(values) => values.iter().filter(|value| !value.is_empty()).collect::<Vec<_>>(),
                    None => field.defaults.iter().collect(),
                };
                if let Some(value) = ticked.iter().find(|value| !field.values.contains(value)) {
                    return Err(format!("“{value}” is not a value of field “{id}”. {}", wanted()));
                }
                field.values.iter().filter(|value| ticked.contains(value)).cloned().collect()
            }
        };
        resolved.insert(id.clone(), values);
    }
    Ok(resolved)
}

/// The shell that reads the filled command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shell {
    /// sh, bash, zsh and fish.
    Posix,
    /// cmd.exe, which gets the values from its environment.
    Cmd,
}

impl Shell {
    #[must_use]
    pub fn local() -> Self {
        if cfg!(windows) { Self::Cmd } else { Self::Posix }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filled {
    /// The line that sets the values; empty without fields and for cmd.exe.
    pub setup: String,
    /// The command with each field replaced by its variable.
    pub command: String,
    /// The values that cmd.exe reads with delayed expansion.
    pub env: Vec<(String, String)>,
}

impl Filled {
    /// A command as it is, without fields.
    #[must_use]
    pub fn plain(command: &str) -> Self {
        Self { command: command.to_owned(), ..Self::default() }
    }

    #[must_use]
    pub fn script(&self) -> String {
        if self.setup.is_empty() {
            self.command.clone()
        } else {
            format!("{}\n{}", self.setup, self.command)
        }
    }

    /// The script with its values, for the output panel.
    #[must_use]
    pub fn shown(&self) -> String {
        self.env
            .iter()
            .fold(self.script(), |shown, (name, value)| format!("{shown}\n({name}={value})"))
    }
}

/// Single quotes, with quotes and backslashes outside them: sh and fish read
/// the result alike.
#[must_use]
pub fn quote(text: &str) -> String {
    let mut quoted = String::from("'");
    for c in text.chars() {
        if c == '\'' || c == '\\' {
            quoted.extend(['\'', '\\', c, '\'']);
        } else {
            quoted.push(c);
        }
    }
    quoted.push('\'');
    quoted
}

/// Puts the values of a run into a command. Only the IDs of `fields` in braces
/// are replaced; `${id}`, `\{id}`, comments and other braces stay.
pub fn fill(
    command: &str,
    fields: &[ScriptField],
    given: &FieldValues,
    shell: Shell,
) -> Result<Filled, String> {
    let values = resolve(fields, given)?;
    if fields.is_empty() {
        return Ok(Filled::plain(command));
    }
    let mut scan = Scan {
        chars: command.chars().collect(),
        fields,
        values,
        out: String::new(),
        used: Vec::new(),
    };
    match shell {
        Shell::Posix => scan.posix()?,
        Shell::Cmd => scan.cmd(),
    }
    let mut filled = Filled::plain(&scan.out);
    match shell {
        Shell::Posix if !scan.used.is_empty() => {
            let assignments = scan
                .used
                .iter()
                .map(|(name, value)| format!("{name}={}", quote(value)))
                .collect::<Vec<_>>();
            filled.setup = format!("export {}", assignments.join(" "));
        }
        Shell::Posix => {}
        Shell::Cmd => filled.env = scan.used,
    }
    Ok(filled)
}

/// Where in the shell syntax the scan is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Context {
    /// Commands, up to the character that closes them.
    Code(Option<char>),
    Single,
    /// `$'...'`
    Ansi,
    Double,
    /// `${...}`
    Parameter,
    /// `$((...))`, `((...))` and `$[...]`, with the depth of inner brackets.
    Arithmetic { brackets: bool, depth: usize },
    /// `[[ ... ]]`
    Condition,
    Heredoc,
}

struct Heredoc {
    delimiter: String,
    quoted: bool,
    strip_tabs: bool,
}

struct Scan<'a> {
    chars: Vec<char>,
    fields: &'a [ScriptField],
    values: FieldValues,
    out: String,
    /// The variables that the command refers to, with their values.
    used: Vec<(String, String)>,
}

/// Operators that make `[[` evaluate its operands as arithmetic.
const NUMERIC: [&str; 6] = ["-eq", "-ne", "-lt", "-le", "-gt", "-ge"];

impl Scan<'_> {
    fn at(&self, index: usize, text: &str) -> bool {
        text.chars().enumerate().all(|(offset, c)| self.chars.get(index + offset) == Some(&c))
    }

    /// The field whose `{id}` starts here, and the length of the placeholder.
    fn placeholder(&self, index: usize) -> Option<(usize, usize)> {
        if self.chars[index] != '{' || index > 0 && self.chars[index - 1] == '$' {
            return None;
        }
        self.fields.iter().enumerate().find_map(|(field, entry)| {
            let length = entry.id.len() + 2;
            (self.at(index + 1, &entry.id) && self.chars.get(index + length - 1) == Some(&'}'))
                .then_some((field, length))
        })
    }

    fn name(&mut self, name: String, value: String) -> String {
        if !self.used.iter().any(|(used, _)| *used == name) {
            self.used.push((name.clone(), value));
        }
        name
    }

    /// The variable with all of a field's values, separated by spaces.
    fn joined(&mut self, field: usize) -> String {
        let id = &self.fields[field].id;
        let value = self.values[id].join(" ");
        self.name(format!("af_{}", variable(id)), value)
    }

    fn cmd(&mut self) {
        let mut index = 0;
        while index < self.chars.len() {
            if let Some((field, length)) = self.placeholder(index) {
                let name = self.joined(field);
                self.out.push_str(&format!("!{name}!"));
                index += length;
            } else {
                self.out.push(self.chars[index]);
                index += 1;
            }
        }
    }

    fn replace(&mut self, field: usize, start: usize, end: usize, stack: &[Context]) -> Result<(), String> {
        let id = self.fields[field].id.clone();
        let context = stack.last().copied().unwrap_or(Context::Code(None));
        // Also through quotes and substitutions that stand inside.
        let numeric = stack.iter().any(|outer| matches!(outer, Context::Arithmetic { .. }))
            || stack.contains(&Context::Condition) && self.numeric_operand(start, end);
        // Bash runs commands that stand in a value it evaluates as arithmetic.
        if numeric && self.fields[field].kind == FieldKind::Text {
            let value = &self.values[&id][0];
            let digits = value.strip_prefix('-').unwrap_or(value);
            if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(format!(
                    "Field “{id}” is used as a number, so it takes a whole number, not “{value}”."
                ));
            }
        }
        let text = match context {
            Context::Code(_) if self.is_list(field) => {
                let items = self.values[&id].clone();
                let words = items.into_iter().enumerate().map(|(item, value)| {
                    let name = self.name(format!("af{}_{}", item + 1, variable(&id)), value);
                    format!("\"${name}\"")
                });
                words.collect::<Vec<_>>().join(" ")
            }
            _ => {
                let name = self.joined(field);
                match context {
                    Context::Code(_) | Context::Condition => format!("\"${name}\""),
                    Context::Single => format!("'\"${name}\"'"),
                    Context::Ansi => format!("'\"${name}\"$'"),
                    // fish has no `${name}`; zsh reads `[` and `:` as part of `$name`.
                    Context::Double => match self.chars.get(end) {
                        Some(&next) if next.is_alphanumeric() || "_[:".contains(next) => {
                            format!("\"\"${name}\"\"")
                        }
                        _ => format!("${name}"),
                    },
                    Context::Arithmetic { .. } => format!("${name}"),
                    Context::Parameter | Context::Heredoc => format!("${{{name}}}"),
                }
            }
        };
        self.out.push_str(&text);
        Ok(())
    }

    fn is_list(&self, field: usize) -> bool {
        let field = &self.fields[field];
        field.kind == FieldKind::Checkbox && !field.values.is_empty()
    }

    fn numeric_operand(&self, start: usize, end: usize) -> bool {
        let skipped = |c: char| c.is_whitespace() || c == '"' || c == '\'';
        let before = self.chars[..start].iter().collect::<String>();
        let after = self.chars[end..].iter().collect::<String>();
        let (before, after) = (before.trim_end_matches(skipped), after.trim_start_matches(skipped));
        NUMERIC.iter().any(|operator| before.ends_with(operator) || after.starts_with(operator))
    }

    /// Whether a word starts here.
    fn word_start(&self, index: usize) -> bool {
        index == 0 || " \t\n;&|()".contains(self.chars[index - 1])
    }

    /// Whether a command starts here, where `((` is arithmetic.
    fn command_start(&self, index: usize) -> bool {
        let head = self.chars[..index].iter().collect::<String>();
        let head = head.trim_end_matches([' ', '\t']);
        head.is_empty()
            || head.ends_with(['\n', ';', '&', '|', '{', '!'])
            || head
                .rsplit([' ', '\t', '\n', ';'])
                .next()
                .is_some_and(|word| ["if", "while", "until", "then", "do", "else", "elif", "for"].contains(&word))
    }

    /// The heredoc that `<<` at `index` opens, and where its word ends.
    fn heredoc(&self, index: usize) -> Option<(Heredoc, usize)> {
        let mut end = index + 2;
        let strip_tabs = self.chars.get(end) == Some(&'-');
        end += usize::from(strip_tabs);
        while matches!(self.chars.get(end), Some(' ' | '\t')) {
            end += 1;
        }
        let mut delimiter = String::new();
        let mut quoted = false;
        while let Some(&c) = self.chars.get(end).filter(|c| !" \t\n;&|<>()".contains(**c)) {
            if "'\"\\".contains(c) {
                quoted = true;
            } else {
                delimiter.push(c);
            }
            end += 1;
        }
        (!delimiter.is_empty()).then_some((Heredoc { delimiter, quoted, strip_tabs }, end))
    }

    fn posix(&mut self) -> Result<(), String> {
        let mut stack = vec![Context::Code(None)];
        let mut pending = VecDeque::<Heredoc>::new();
        let mut heredoc: Option<Heredoc> = None;
        let mut index = 0;
        while index < self.chars.len() {
            let c = self.chars[index];
            let context = *stack.last().unwrap_or(&Context::Code(None));

            // The body of a heredoc ends at a line with its delimiter alone.
            if let Some(open) = &heredoc
                && (index == 0 || self.chars[index - 1] == '\n')
            {
                let line = self.chars[index..].iter().take_while(|c| **c != '\n').collect::<String>();
                let word = if open.strip_tabs { line.trim_start_matches('\t') } else { &line };
                if word == open.delimiter {
                    index += line.chars().count();
                    self.out.push_str(&line);
                    while stack.pop().is_some_and(|context| context != Context::Heredoc) {}
                    heredoc = None;
                    continue;
                }
            }
            if let Some(open) = &heredoc
                && open.quoted
            {
                if let Some((field, _)) = self.placeholder(index)
                    && !(index > 0 && self.chars[index - 1] == '\\')
                {
                    return Err(format!(
                        "{{{}}} stands in a heredoc with a quoted delimiter, where the shell reads no values. \
                         Remove the quotes around the delimiter.",
                        self.fields[field].id
                    ));
                }
                self.copy(&mut index, 1);
                continue;
            }

            if let Some((field, length)) = self.placeholder(index) {
                // Inside single quotes a backslash escapes nothing by itself.
                let escaped = context == Context::Single && index > 0 && self.chars[index - 1] == '\\';
                if !escaped {
                    self.replace(field, index, index + length, &stack)?;
                    index += length;
                    continue;
                }
            }

            match context {
                Context::Single => {
                    if c == '\'' {
                        stack.pop();
                    }
                    self.copy(&mut index, 1);
                    continue;
                }
                Context::Ansi => {
                    if c == '\'' {
                        stack.pop();
                    }
                    self.copy(&mut index, if c == '\\' { 2 } else { 1 });
                    continue;
                }
                _ => {}
            }
            if c == '\\' {
                self.copy(&mut index, 2);
                continue;
            }
            // Substitutions open inside quotes and outside of them.
            if self.at(index, "$((") {
                stack.push(Context::Arithmetic { brackets: false, depth: 0 });
                self.copy(&mut index, 3);
                continue;
            }
            let opened = if self.at(index, "$(") {
                Some(Context::Code(Some(')')))
            } else if self.at(index, "${") {
                Some(Context::Parameter)
            } else if self.at(index, "$[") {
                Some(Context::Arithmetic { brackets: true, depth: 0 })
            } else {
                None
            };
            if let Some(opened) = opened {
                stack.push(opened);
                self.copy(&mut index, 2);
                continue;
            }
            if c == '`' {
                if context == Context::Code(Some('`')) {
                    stack.pop();
                } else {
                    stack.push(Context::Code(Some('`')));
                }
                self.copy(&mut index, 1);
                continue;
            }

            match context {
                Context::Double => {
                    if c == '"' {
                        stack.pop();
                    }
                }
                Context::Heredoc | Context::Single | Context::Ansi => {}
                Context::Parameter => match c {
                    '}' => {
                        stack.pop();
                    }
                    '"' => stack.push(Context::Double),
                    // Within a quoted `${...}` an apostrophe is only text.
                    '\'' if stack.len() < 2 || stack[stack.len() - 2] != Context::Double => {
                        stack.push(Context::Single);
                    }
                    _ => {}
                },
                Context::Arithmetic { brackets, depth } => {
                    let (open, close) = if brackets { ('[', ']') } else { ('(', ')') };
                    if c == open {
                        *stack.last_mut().expect("inside arithmetic") =
                            Context::Arithmetic { brackets, depth: depth + 1 };
                    } else if c == close && depth > 0 {
                        *stack.last_mut().expect("inside arithmetic") =
                            Context::Arithmetic { brackets, depth: depth - 1 };
                    } else if c == close {
                        stack.pop();
                        if !brackets && self.at(index, "))") {
                            self.copy(&mut index, 2);
                            continue;
                        }
                    } else if c == '"' {
                        stack.push(Context::Double);
                    } else if c == '\'' {
                        stack.push(Context::Single);
                    }
                }
                Context::Code(_) | Context::Condition => {
                    if self.at(index, "$'") {
                        stack.push(Context::Ansi);
                        self.copy(&mut index, 2);
                        continue;
                    }
                    if c == '\'' {
                        stack.push(Context::Single);
                    } else if c == '"' {
                        stack.push(Context::Double);
                    } else if context == Context::Condition {
                        if self.at(index, "]]") {
                            stack.pop();
                            self.copy(&mut index, 2);
                            continue;
                        }
                    } else if c == '#' && self.word_start(index) {
                        let length = self.chars[index..].iter().take_while(|c| **c != '\n').count();
                        self.copy(&mut index, length);
                        continue;
                    } else if self.at(index, "[[")
                        && self.word_start(index)
                        && self.chars.get(index + 2).is_some_and(|c| c.is_whitespace())
                    {
                        stack.push(Context::Condition);
                        self.copy(&mut index, 2);
                        continue;
                    } else if self.at(index, "<<<") {
                        self.copy(&mut index, 3);
                        continue;
                    } else if self.at(index, "<<")
                        && let Some((open, end)) = self.heredoc(index)
                    {
                        pending.push_back(open);
                        let length = end - index;
                        self.copy(&mut index, length);
                        continue;
                    } else if self.at(index, "((") && self.command_start(index) {
                        stack.push(Context::Arithmetic { brackets: false, depth: 0 });
                        self.copy(&mut index, 2);
                        continue;
                    } else if c == '(' {
                        stack.push(Context::Code(Some(')')));
                    } else if context == Context::Code(Some(c)) {
                        stack.pop();
                    }
                }
            }
            self.copy(&mut index, 1);
            if c == '\n'
                && heredoc.is_none()
                && matches!(context, Context::Code(_))
                && let Some(open) = pending.pop_front()
            {
                heredoc = Some(open);
                stack.push(Context::Heredoc);
            }
        }
        Ok(())
    }

    fn copy(&mut self, index: &mut usize, count: usize) {
        let end = (*index + count).min(self.chars.len());
        self.out.extend(&self.chars[*index..end]);
        *index = end;
    }
}

#[cfg(test)]
mod tests;
