use std::path::{Component, Path, PathBuf};

use crate::aliases::is_hidden;

pub(in crate::app::controller) const MAX_INPUT: usize = 8192;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub(in crate::app::controller) enum Token {
    Word(String),
    Operator(&'static str),
}

pub(super) struct Command<'a> {
    pub text: &'a str,
    pub directory: PathBuf,
    pub invocation_directory: PathBuf,
    pub chars: usize,
    pub lines: usize,
    pub tokens: Vec<Token>,
    pub paths: Vec<PathBuf>,
    pub shareable: bool,
    pub changes_directory: bool,
}

impl<'a> Command<'a> {
    pub fn parse(text: &'a str, folder: &Path, cwd: &Path) -> Option<Self> {
        Self::parse_inner(text, folder, cwd, true)
    }

    fn parse_inner(text: &'a str, folder: &Path, cwd: &Path, unwrap_shell: bool) -> Option<Self> {
        let text = text.trim();
        if text.is_empty()
            || text.len() > MAX_INPUT
            || text.chars().any(|c| is_hidden(c) && c != '\n' && c != '\t')
        {
            return None;
        }
        let mut directory = within(folder, folder, cwd)?;
        let mut words = tokenize(text)?;
        let mut text = text;
        let mut changes_directory = false;
        if let [
            Token::Word(cd),
            Token::Word(path),
            Token::Operator("&&"),
            ..,
        ] = &words[..]
            && cd == "cd"
        {
            if !matches!(path.as_str(), "$PWD" | "${PWD}") {
                directory = within(folder, &directory, Path::new(path))?;
            }
            changes_directory = true;
            text = after_cd(text)?;
            words.drain(..3);
        }

        // Codex exposes the shell invocation, including its quoting, as the
        // text of a command call. Compare the body and save the invocation.
        let mut inner = words.as_slice();
        if matches!(inner, [Token::Word(af), Token::Word(run), ..] if af == "af" && run == "run") {
            inner = &inner[2..];
        }
        if unwrap_shell
            && let [Token::Word(shell), Token::Word(flags), Token::Word(body)] = inner
            && system_shell(shell)
            && matches!(flags.as_str(), "-c" | "-lc" | "-ec")
        {
            let nested = Command::parse_inner(body, folder, &directory, false)?;
            return Some(Self {
                text,
                invocation_directory: directory,
                directory: nested.directory,
                chars: nested.chars,
                lines: nested.lines,
                tokens: nested.tokens,
                paths: nested.paths,
                shareable: nested.shareable && !text.chars().any(is_hidden),
                changes_directory: changes_directory || nested.changes_directory,
            });
        }

        let mut tokens = Vec::new();
        let mut paths = Vec::new();
        let mut program = true;
        let mut shareable = !text.chars().any(is_hidden);
        let mut words = words.into_iter().peekable();
        while let Some(token) = words.next() {
            match token {
                Token::Word(word) => {
                    let assignment = program && variable_assignment(&word);
                    if assignment || word.contains('$') {
                        let scope = |flag: &str| {
                            matches!(
                                flag,
                                "-C" | "--cwd"
                                    | "--directory"
                                    | "--git-dir"
                                    | "--work-tree"
                                    | "--manifest-path"
                                    | "GIT_WORK_TREE"
                                    | "GIT_DIR"
                            )
                        };
                        if word.split_once('=').is_some_and(|(key, _)| scope(key))
                            || !assignment
                                && matches!(tokens.last(), Some(Token::Word(option)) if scope(option))
                        {
                            return None;
                        }
                        // An expansion is opaque. A literal assignment can contain a secret.
                        shareable &= !assignment && !word.contains('/');
                        if program && !assignment {
                            return None;
                        }
                        continue;
                    }
                    if program {
                        let executable = Path::new(&word).file_name()?.to_str()?;
                        if matches!(
                            executable,
                            "cd" | "pushd" | "popd" | "eval" | "source" | "."
                        ) || matches!(executable, "af" | "akerflux")
                            && !matches!(words.peek(), Some(Token::Word(kind)) if kind == "run")
                            || system_shell(&word)
                                && matches!(words.peek(), Some(Token::Word(flags)) if flags.starts_with('-') && flags.contains('c'))
                        {
                            return None;
                        }
                    }
                    let value = word
                        .split_once('=')
                        .map_or(word.as_str(), |(_, value)| value);
                    if value.contains('/') && !value.contains("://") {
                        if program && system_shell(value) {
                            // A shell executable from the system is independent of the checkout.
                        } else {
                            let path = within(folder, &directory, Path::new(value))?;
                            shareable &= !Path::new(value).is_absolute();
                            if path.exists() {
                                paths.push(path);
                            }
                        }
                    }
                    let option = word.split('=').next().unwrap_or("").to_ascii_lowercase();
                    if ["token", "password", "secret", "api-key", "authorization"]
                        .iter()
                        .any(|secret| option.contains(secret))
                    {
                        shareable = false;
                    }
                    program = false;
                    tokens.push(Token::Word(word));
                }
                Token::Operator(operator) => {
                    if operator == "\n"
                        && (program
                            || matches!(tokens.last(), Some(Token::Operator("&&" | "||" | "|"))))
                    {
                        continue;
                    }
                    program = !matches!(operator, ">" | ">>" | "<");
                    tokens.push(token);
                }
            }
        }
        while matches!(tokens.last(), Some(Token::Operator("\n" | ";"))) {
            tokens.pop();
        }
        matches!(tokens.first(), Some(Token::Word(_))).then_some(Self {
            text,
            invocation_directory: directory.clone(),
            directory,
            chars: text.chars().count(),
            lines: 1 + tokens
                .iter()
                .filter(|token| matches!(token, Token::Operator("\n")))
                .count(),
            tokens,
            paths,
            shareable,
            changes_directory,
        })
    }

    pub fn program(&self) -> impl Iterator<Item = &str> {
        self.tokens.iter().map_while(|token| match token {
            Token::Word(word) => Some(word.as_str()),
            Token::Operator(_) => None,
        })
    }
}

/// Resolve links and reject boundaries of nested or sibling checkouts, including
/// when the last part of the path has yet to be created.
pub(super) fn within(folder: &Path, cwd: &Path, path: &Path) -> Option<PathBuf> {
    let candidate = cwd.join(path);
    let anchor = candidate.ancestors().find_map(|ancestor| {
        let metadata = ancestor.symlink_metadata().ok()?;
        let canonical = if metadata.is_symlink() || ancestor.exists() {
            ancestor.canonicalize().ok()
        } else {
            None
        };
        Some((ancestor, canonical))
    })?;
    let canonical = anchor.1?;
    let tail = candidate.strip_prefix(anchor.0).ok()?;
    if tail
        .components()
        .any(|part| !matches!(part, Component::Normal(_)))
    {
        return None;
    }
    let path = canonical.join(tail);
    path.to_str()?;
    let relative = path.strip_prefix(folder).ok()?;
    if relative.as_os_str().is_empty() {
        return Some(canonical);
    }
    if path
        .ancestors()
        .take_while(|part| *part != folder)
        .any(|part| part.join(".git").exists())
    {
        return None;
    }
    Some(path)
}

pub(in crate::app::controller) fn system_shell(path: &str) -> bool {
    matches!(
        path,
        "sh" | "bash"
            | "zsh"
            | "/bin/sh"
            | "/bin/bash"
            | "/bin/zsh"
            | "/usr/bin/sh"
            | "/usr/bin/bash"
            | "/usr/bin/zsh"
    )
}

fn variable_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty() && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
    })
}

fn after_cd(text: &str) -> Option<&str> {
    let mut tail = None;
    scan(
        text,
        |_, _| {},
        |end, op| {
            if op == "&&" && tail.is_none() {
                tail = Some(text[end..].trim_start());
            }
        },
    )
    .ok()?;
    tail
}

pub(in crate::app::controller) fn tokenize(text: &str) -> Option<Vec<Token>> {
    use std::cell::{Cell, RefCell};
    let tokens = RefCell::new(Vec::new());
    let malformed = Cell::new(false);
    scan(
        text,
        |start, end| match shell_words::split(&text[start..end]) {
            Ok(words) => tokens
                .borrow_mut()
                .extend(words.into_iter().map(Token::Word)),
            Err(_) => malformed.set(true),
        },
        |_, op| tokens.borrow_mut().push(Token::Operator(op)),
    )
    .ok()?;
    (!malformed.get()).then(|| tokens.into_inner())
}

/// Splits only unquoted operators. Heredocs, substitutions and grouped shell
/// syntax are opaque rather than being mistaken for calls made by the agent.
fn scan(
    text: &str,
    mut word: impl FnMut(usize, usize),
    mut operator: impl FnMut(usize, &'static str),
) -> Result<(), ()> {
    let mut start = 0;
    let mut quote = None;
    let mut chars = text.char_indices().peekable();
    while let Some((index, c)) = chars.next() {
        if c == '\\' && quote != Some('\'') {
            chars.next();
            continue;
        }
        if let Some(open) = quote {
            if c == open {
                quote = None;
            } else if open == '"'
                && (c == '`' || c == '$' && chars.peek().is_some_and(|&(_, c)| c == '('))
            {
                return Err(());
            }
            continue;
        }
        if matches!(c, '\'' | '"') {
            quote = Some(c);
            continue;
        }
        if matches!(c, '(' | ')' | '`') || c == '<' && text[index..].starts_with("<<") {
            return Err(());
        }
        if c == '#' && start == index {
            while chars.peek().is_some_and(|&(_, c)| c != '\n') {
                chars.next();
            }
            start = chars.peek().map_or(text.len(), |&(index, _)| index);
            continue;
        }
        let op = match c {
            '&' if text[index..].starts_with("&&") => "&&",
            '|' if text[index..].starts_with("||") => "||",
            '>' if text[index..].starts_with(">>") => ">>",
            '&' => "&",
            '|' => "|",
            '>' => ">",
            '<' => "<",
            ';' => ";",
            '\n' => "\n",
            c if c.is_whitespace() => "",
            _ => continue,
        };
        if start < index {
            word(start, index);
        }
        if op.len() == 2 {
            chars.next();
        }
        start = index + op.len().max(c.len_utf8());
        if !op.is_empty() {
            operator(start, op);
        }
    }
    if quote.is_some() {
        return Err(());
    }
    if start < text.len() {
        word(start, text.len());
    }
    Ok(())
}
