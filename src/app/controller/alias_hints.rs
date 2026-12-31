use super::*;
use crate::acp::wire::{ToolCallId, ToolCallLocation, ToolCallStatus, ToolKind};
use crate::aliases::{Alias, AliasValue, is_hidden, normalize_name};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub(super) mod shell;
use shell::{Command, Token, system_shell, within};

const EXISTING_CHARS: usize = 40;
const NEW_CHARS: usize = 120;
const SCRIPT_LINES: usize = 5;
const SCRIPT_CHARS: usize = 200;
const REPEAT_USES: usize = 2;
const MAX_PARAMETER_SLOTS: usize = 3;
const RECENT_CALLS: usize = 512;
const CWD_FIELDS: [&str; 8] = [
    "cwd",
    "workdir",
    "workDir",
    "workingDirectory",
    "working_directory",
    "Cwd",
    "WorkingDir",
    "WorkingDirectory",
];
const PATH_FIELDS: [&str; 4] = ["path", "filePath", "file_path", "directory"];

#[derive(Default)]
pub(super) struct AliasHints {
    recent: HashMap<PathBuf, VecDeque<Use>>,
    use_number: u64,
    since_compaction: HashMap<ThreadId, u64>,
    calls: HashMap<ThreadId, (TurnTicket, HashMap<ToolCallId, Call>)>,
    pending: HashMap<ThreadId, Pending>,
    drafts: HashMap<ThreadId, Draft>,
}

#[derive(Default)]
struct Call {
    kind: ToolKind,
    status: ToolCallStatus,
    input: Option<Value>,
    locations: Vec<ToolCallLocation>,
    numbered: bool,
    observed: bool,
}

impl Call {
    fn update(&mut self, update: &SessionUpdate) {
        let input = match update {
            SessionUpdate::ToolCall(tool) => {
                self.kind = tool.kind;
                self.status = tool.status;
                self.locations = tool.locations.iter().take(32).cloned().collect();
                tool.raw_input.as_ref()
            }
            SessionUpdate::ToolCallUpdate(tool) => {
                self.kind = tool.fields.kind.unwrap_or(self.kind);
                self.status = tool.fields.status.unwrap_or(self.status);
                if let Some(locations) = &tool.fields.locations {
                    self.locations = locations.iter().take(32).cloned().collect();
                }
                tool.fields.raw_input.as_ref()
            }
            _ => None,
        };
        if let Some(input) = input.filter(|input| !input.is_null()) {
            let mut fields = CWD_FIELDS
                .into_iter()
                .chain(PATH_FIELDS)
                .filter_map(|key| {
                    let text = input.get(key)?.as_str()?;
                    (text.len() <= shell::MAX_INPUT)
                        .then(|| (key.to_owned(), Value::String(text.to_owned())))
                })
                .collect::<serde_json::Map<_, _>>();
            if let Some(command) = command_text(input)
                .filter(|text| !text.is_empty() && text.len() <= shell::MAX_INPUT)
            {
                fields.insert("command".to_owned(), Value::String(command.to_owned()));
            }
            if !fields.is_empty() {
                self.input = Some(Value::Object(fields));
            }
        }
    }

    fn cwd<'a>(&'a self, fallback: &'a Path) -> &'a Path {
        CWD_FIELDS
            .iter()
            .find_map(|key| self.input.as_ref()?.get(key)?.as_str())
            .map_or(fallback, Path::new)
    }

    fn command(&self) -> Option<&str> {
        if self.kind != ToolKind::Execute {
            return None;
        }
        command_text(self.input.as_ref()?)
    }

    fn paths(&self, folder: &Path) -> Vec<PathBuf> {
        if !matches!(
            self.kind,
            ToolKind::Read | ToolKind::Edit | ToolKind::Delete | ToolKind::Move | ToolKind::Search
        ) {
            return Vec::new();
        }
        let fields = PATH_FIELDS
            .into_iter()
            .filter_map(|key| self.input.as_ref()?.get(key)?.as_str())
            .map(Path::new);
        self.locations
            .iter()
            .map(|location| location.path.as_path())
            .chain(fields)
            .take(32)
            .filter_map(|path| within(folder, self.cwd(folder), path))
            .filter(|path| path.exists())
            .collect()
    }
}

pub(super) fn command_text(input: &Value) -> Option<&str> {
    let command = input
        .get("command")
        .or_else(|| input.get("cmd"))
        .or_else(|| input.get("CommandLine"))
        .unwrap_or(input);
    if let Some(words) = command.as_array() {
        if let [shell, flags, script] = &words[..]
            && shell.as_str().is_some_and(system_shell)
            && flags
                .as_str()
                .is_some_and(|flags| matches!(flags, "-c" | "-lc" | "-ec"))
        {
            return script.as_str();
        }
        return None;
    }
    command.as_str()
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Place {
    project: PathBuf,
    folder: PathBuf,
}

impl Place {
    fn of(thread: &Thread) -> Option<Self> {
        let project = thread.workspace.canonicalize().ok()?;
        let folder = thread.folder().canonicalize().ok()?;
        project.to_str()?;
        folder.to_str()?;
        Some(Self { project, folder })
    }

    fn relative<'a>(&self, path: &'a Path) -> &'a Path {
        path.strip_prefix(&self.folder)
            .expect("path belongs to the chat's folder")
    }
}

struct Use {
    number: u64,
    command: Option<CommandUse>,
    paths: Vec<PathBuf>,
}

struct CommandUse {
    script_candidate: bool,
    directory: PathBuf,
    tokens: Vec<Token>,
}

struct Hint {
    key: String,
    text: String,
    alias: Option<Alias>,
    draft: Option<AliasValue>,
}

struct Draft {
    place: Place,
    value: AliasValue,
    replacement: Option<(String, Alias)>,
}

struct Pending {
    place: Place,
    hint: Hint,
    steering: Option<TurnTicket>,
    published: bool,
}

impl Hint {
    fn existing(alias: &Alias) -> Self {
        let read = format!("af alias {}", alias.name);
        let text = match alias.value {
            AliasValue::Command { .. } => {
                format!("A shared command alias matches this call. Read it with `{read}`.")
            }
            _ => format!("A shared path alias matches this path. Read its link with `{read}`."),
        };
        Self {
            key: key(&(
                "alias",
                &alias.project,
                &alias.name,
                alias.owner,
                &alias.value,
            )),
            text,
            alias: Some(alias.clone()),
            draft: None,
        }
    }

    fn new(key: String, text: String, draft: Option<AliasValue>) -> Self {
        Self {
            key,
            text,
            alias: None,
            draft,
        }
    }
}

fn key(value: &impl Serialize) -> String {
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(value).expect("hint key serializes"))
    )
}

impl Controller {
    pub(super) fn observe_alias_call(&mut self, ticket: TurnTicket, update: &SessionUpdate) {
        if !cfg!(unix) || self.alias_command_dir().is_none() {
            return;
        }
        let id = match update {
            SessionUpdate::ToolCall(tool) => &tool.tool_call_id,
            SessionUpdate::ToolCallUpdate(tool) => &tool.tool_call_id,
            _ => return,
        };
        let Some(thread) = self.chat.thread_mut(ticket.thread) else {
            return;
        };
        let (current, calls) = self
            .alias_hints
            .calls
            .entry(ticket.thread)
            .or_insert_with(|| (ticket, HashMap::new()));
        if *current != ticket {
            *current = ticket;
            calls.clear();
        }
        let call = calls.entry(id.clone()).or_default();
        if call.observed {
            return;
        }
        call.update(update);
        if !matches!(
            call.status,
            ToolCallStatus::InProgress | ToolCallStatus::Completed
        ) {
            return;
        }
        if !call.numbered {
            call.numbered = true;
            thread.alias_hint_calls = thread.alias_hint_calls.saturating_add(1);
        }
        if call.input.is_none() && call.locations.is_empty()
            || call.status != ToolCallStatus::Completed
                && thread.agent.builtin_template() == Some(AgentId::Antigravity)
        {
            return;
        }
        call.observed = true;
        let Some(place) = Place::of(thread) else {
            return;
        };
        let command = call
            .command()
            .and_then(|text| Command::parse(text, &place.folder, call.cwd(&place.folder)));
        let mut paths = call.paths(&place.folder);
        if let Some(command) = &command {
            paths.extend(command.paths.iter().cloned());
        }
        paths.sort_unstable();
        paths.dedup();

        let chat = Self::chat_place(thread);
        let visible = self.aliases.store.visible(&chat);
        let recent = self
            .alias_hints
            .recent
            .entry(place.project.clone())
            .or_default();
        let since = self
            .alias_hints
            .since_compaction
            .get(&ticket.thread)
            .copied()
            .unwrap_or_default();
        let previous = recent.iter().filter(|used| used.number > since);
        if let Some(hint) = existing(&place, &visible, command.as_ref(), &paths).or_else(|| {
            suggest(
                &place,
                previous,
                self.aliases.store.in_project(&place.project),
                command.as_ref(),
                &paths,
            )
        }) && !self.alias_hints.pending.contains_key(&ticket.thread)
            && let Some(thread) = self.chat.thread(ticket.thread)
            && may_hint(thread, &hint)
        {
            self.alias_hints.pending.insert(
                ticket.thread,
                Pending {
                    place: place.clone(),
                    hint,
                    steering: None,
                    published: false,
                },
            );
        }
        let command = command.filter(|command| {
            script_candidate(command) || command.shareable && command.chars >= NEW_CHARS
        });
        let paths = paths
            .into_iter()
            .filter_map(|path| {
                let path = place.relative(&path);
                (path.to_str()?.chars().count() >= NEW_CHARS).then(|| path.to_owned())
            })
            .collect::<Vec<_>>();
        if command.is_some() || !paths.is_empty() {
            self.alias_hints.use_number = self.alias_hints.use_number.saturating_add(1);
            let item = Use {
                number: self.alias_hints.use_number,
                command: command.map(|command| CommandUse {
                    script_candidate: script_candidate(&command),
                    directory: place.relative(&command.directory).to_owned(),
                    tokens: command.tokens,
                }),
                paths,
            };
            recent.push_back(item);
            if recent.len() > RECENT_CALLS {
                recent.pop_front();
            }
        }
        self.try_steer_alias_hint(ticket);
    }

    fn try_steer_alias_hint(&mut self, ticket: TurnTicket) {
        if self.steering_blocker(ticket.thread).is_some() {
            return;
        }
        let Some(pending) = self.alias_hints.pending.get(&ticket.thread) else {
            return;
        };
        if !self.valid_alias_hint(ticket.thread, pending) {
            self.alias_hints.pending.remove(&ticket.thread);
            return;
        }
        let Some(pending) = self.alias_hints.pending.get_mut(&ticket.thread) else {
            return;
        };
        if pending.steering.is_none()
            && let Some(worker) = self.workers.get(&ticket.segment)
            && worker
                .tx
                .send(WorkerCommand::Steer(WorkerSteer {
                    ticket,
                    target: SteerTarget::AliasHint,
                    text: format!("[Akerflux] {}", pending.hint.text),
                    screenshots: Vec::new(),
                    attachments: Vec::new(),
                    sender_note: None,
                }))
                .is_ok()
        {
            pending.steering = Some(ticket);
            self.publish_alias_draft(ticket.thread);
        }
    }

    pub(super) fn alias_hint_for_prompt(&mut self, thread: ThreadId, text: &str) -> Option<String> {
        if text.trim_start().starts_with('/') {
            return None;
        }
        let pending = self.alias_hints.pending.get(&thread)?;
        if pending.steering.is_some() {
            return None;
        }
        if !self.valid_alias_hint(thread, pending) {
            self.alias_hints.pending.remove(&thread);
            return None;
        }
        let hint = format!("[Akerflux] {}", pending.hint.text);
        self.publish_alias_draft(thread);
        Some(hint)
    }

    fn publish_alias_draft(&mut self, thread: ThreadId) {
        let Some(pending) = self.alias_hints.pending.get_mut(&thread) else {
            return;
        };
        if !pending.published
            && let Some(value) = pending.hint.draft.clone()
        {
            self.alias_hints.drafts.insert(
                thread,
                Draft {
                    place: pending.place.clone(),
                    value,
                    replacement: None,
                },
            );
            pending.published = true;
        }
    }

    fn valid_alias_hint(&self, thread: ThreadId, pending: &Pending) -> bool {
        let place = self.chat.thread(thread).and_then(Place::of);
        if place.as_ref() != Some(&pending.place) {
            return false;
        }
        if let Some(alias) = &pending.hint.alias {
            let Some(chat) = self.chat_place_of(thread) else {
                return false;
            };
            if !self.aliases.store.visible(&chat).contains(&alias) {
                return false;
            }
            if let AliasValue::Path { path } = &alias.value {
                return path.exists()
                    && within(&pending.place.folder, &pending.place.folder, path).as_ref()
                        == Some(path);
            }
        }
        pending
            .hint
            .draft
            .as_ref()
            .is_none_or(|value| valid_draft(&pending.place, value))
    }

    pub(super) fn alias_hint_steered(&mut self, ticket: TurnTicket, result: SteerResult) -> bool {
        let Some(pending) = self.alias_hints.pending.get_mut(&ticket.thread) else {
            return false;
        };
        if pending.steering != Some(ticket) {
            return false;
        }
        match result {
            SteerResult::NotSent | SteerResult::PromptRequired => {
                pending.steering = None;
                false
            }
            // An uncertain outcome must not retry a hint the agent may have seen.
            SteerResult::Injected | SteerResult::Uncertain(_) => {
                self.alias_hint_delivered(ticket.thread)
            }
        }
    }

    pub(super) fn alias_hint_delivered(&mut self, thread: ThreadId) -> bool {
        let Some(pending) = self.alias_hints.pending.remove(&thread) else {
            return false;
        };
        let Some(thread) = self.chat.thread_mut(thread) else {
            return false;
        };
        thread.alias_hint_history.insert(pending.hint.key);
        thread.last_alias_hint = Some(thread.alias_hint_calls);
        true
    }

    pub(super) fn reset_alias_hint_counts(&mut self, thread: ThreadId) {
        if let Some(chat) = self.chat.thread_mut(thread) {
            chat.alias_hint_history.clear();
        }
        self.alias_hints.pending.remove(&thread);
        self.alias_hints.drafts.remove(&thread);
        self.alias_hints
            .since_compaction
            .insert(thread, self.alias_hints.use_number);
    }

    pub(crate) fn suggested_alias(&self, thread: ThreadId) -> Option<AliasValue> {
        let draft = self.alias_hints.drafts.get(&thread)?;
        (self.chat.thread(thread).and_then(Place::of).as_ref() == Some(&draft.place)
            && valid_draft(&draft.place, &draft.value))
        .then(|| draft.value.clone())
    }

    pub(crate) fn offer_alias_replacement(
        &mut self,
        thread: ThreadId,
        alias: Alias,
    ) -> Result<String, String> {
        let draft = self
            .alias_hints
            .drafts
            .get_mut(&thread)
            .ok_or("The alias suggestion is unavailable.")?;
        let token = format!(
            "{:016x}",
            getrandom::u64().map_err(|error| error.to_string())?
        );
        draft.replacement = Some((token.clone(), alias));
        Ok(token)
    }

    pub(crate) fn alias_replacement_confirmed(
        &self,
        thread: ThreadId,
        token: &str,
        alias: &Alias,
    ) -> bool {
        self.alias_hints
            .drafts
            .get(&thread)
            .and_then(|draft| draft.replacement.as_ref())
            .is_some_and(|(issued, shown)| issued == token && shown == alias)
    }

    pub(super) fn abandon_alias_steer(&mut self, segment: SegmentId) {
        if let Some(thread) = self.thread_for_segment(segment)
            && self.alias_hints.pending.get(&thread).is_some_and(|hint| {
                hint.steering
                    .is_some_and(|ticket| ticket.segment == segment)
            })
        {
            self.alias_hint_delivered(thread);
        }
    }

    pub(super) fn forget_alias_calls(&mut self, thread: ThreadId) {
        self.alias_hints.calls.remove(&thread);
        self.alias_hints.pending.remove(&thread);
        self.alias_hints.drafts.remove(&thread);
        self.alias_hints.since_compaction.remove(&thread);
    }
}

fn valid_draft(place: &Place, value: &AliasValue) -> bool {
    match value {
        AliasValue::Path { path } => {
            path.exists() && within(&place.folder, &place.folder, path).as_ref() == Some(path)
        }
        AliasValue::Command { command } => {
            Command::parse(command, &place.folder, &place.folder).is_some()
        }
        AliasValue::Agent { .. } => false,
    }
}

fn may_hint(thread: &Thread, hint: &Hint) -> bool {
    let calls = thread.alias_hint_calls;
    if thread
        .last_alias_hint
        .is_some_and(|last| calls.saturating_sub(last) <= 1)
    {
        return false;
    }
    !thread.alias_hint_history.contains(&hint.key)
}

fn existing(
    place: &Place,
    aliases: &[&Alias],
    command: Option<&Command<'_>>,
    paths: &[PathBuf],
) -> Option<Hint> {
    aliases
        .iter()
        .filter_map(|alias| {
            let length = match &alias.value {
                AliasValue::Command { command: stored } => {
                    let observed = command?;
                    let at_root = Command::parse(stored, &place.folder, &place.folder)?;
                    let stored = if at_root.changes_directory {
                        at_root
                    } else {
                        Command::parse(stored, &place.folder, &observed.directory)?
                    };
                    if observed.directory != stored.directory
                        || !matches_command(&stored.tokens, &observed.tokens)
                    {
                        return None;
                    }
                    stored.chars
                }
                AliasValue::Path { path } => {
                    if within(&place.folder, &place.folder, path).as_ref() != Some(path)
                        || !paths.iter().any(|used| used.starts_with(path))
                    {
                        return None;
                    }
                    place.relative(path).to_str()?.chars().count()
                }
                AliasValue::Agent { .. } => return None,
            };
            (length >= EXISTING_CHARS).then_some((length, *alias))
        })
        .max_by_key(|(length, alias)| (*length, std::cmp::Reverse(alias.name.as_str())))
        .map(|(_, alias)| Hint::existing(alias))
}

/// Extra switches may carry a value. Preserve the executable, matching
/// operators, and every ordinary word of the alias in order.
fn matches_command(stored: &[Token], actual: &[Token]) -> bool {
    let Some((first, rest)) = stored.split_first() else {
        return false;
    };
    if actual.first() != Some(first) {
        return false;
    }
    let mut matched = vec![false; rest.len() + 1];
    matched[0] = true;
    let mut after_flag = vec![false; rest.len() + 1];
    for token in &actual[1..] {
        let mut next = vec![false; rest.len() + 1];
        let mut next_flag = vec![false; rest.len() + 1];
        for index in 0..=rest.len() {
            if !matched[index] && !after_flag[index] {
                continue;
            }
            if rest.get(index) == Some(token) {
                next[index + 1] = true;
            }
            if let Token::Word(word) = token {
                if is_flag(word) {
                    next[index] = true;
                    next_flag[index] = !word.contains('=');
                } else if after_flag[index] {
                    next[index] = true;
                }
            }
        }
        if next[rest.len()] {
            return true;
        }
        matched = next;
        after_flag = next_flag;
    }
    rest.is_empty()
}

fn is_flag(word: &str) -> bool {
    word.strip_prefix('-')
        .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_alphabetic() || c == '-'))
}

fn suggest<'a>(
    place: &Place,
    recent: impl Iterator<Item = &'a Use> + Clone,
    aliases: Vec<&Alias>,
    command: Option<&Command<'_>>,
    paths: &[PathBuf],
) -> Option<Hint> {
    if let Some(command) = command {
        let directory = place.relative(&command.directory);
        let previous = recent
            .clone()
            .filter_map(|used| used.command.as_ref())
            .filter(|used| used.directory == directory);
        let length = command.chars;
        let base = command.program().take(2).collect::<Vec<_>>().join("-");
        if script_candidate(command)
            && let Some(shape) = repeated_shape(
                &command.tokens,
                previous.clone().filter(|used| used.script_candidate),
            )
        {
            let name = free_name(&format!("{base}-script"), &aliases)?;
            let id = key(&("script", &place.project, directory, shape));
            return Some(Hint::new(
                id,
                format!(
                    "This command repeats with different values. Extract those values into script arguments. Use `af alias --scripts-dir` to find where to save the script, then `af alias path {name} <script-path>` to share it."
                ),
                None,
            ));
        }
        if command.shareable
            && length >= NEW_CHARS
            && command.text.len() <= crate::aliases::MAX_VALUE
            && previous
                .filter(|used| used.tokens == command.tokens)
                .take(REPEAT_USES - 1)
                .count()
                == REPEAT_USES - 1
        {
            let name = free_name(&base, &aliases)?;
            let quote = shell_words::quote;
            let invoked_in = place.relative(&command.invocation_directory);
            let stored = if invoked_in.as_os_str().is_empty() {
                command.text.to_owned()
            } else {
                format!("cd {} && {}", quote(invoked_in.to_str()?), command.text)
            };
            if stored.len() <= crate::aliases::MAX_VALUE && !stored.chars().any(is_hidden) {
                let id = key(&("command", &place.project, directory, &command.tokens));
                return Some(Hint::new(
                    id,
                    format!(
                        "This command has come up twice in this project. Save it with `af alias save {name}`."
                    ),
                    Some(AliasValue::Command { command: stored }),
                ));
            }
        }
    }
    let (path, relative) = paths
        .iter()
        .filter_map(|path| {
            let relative = place.relative(path);
            let text = relative.to_str()?;
            if text.chars().count() < NEW_CHARS
                || path.to_str()?.len() > crate::aliases::MAX_VALUE
                || text.chars().any(|c| is_hidden(c) || c == '`')
                || recent
                    .clone()
                    .filter(|used| used.paths.iter().any(|known| known == relative))
                    .take(REPEAT_USES - 1)
                    .count()
                    != REPEAT_USES - 1
            {
                return None;
            }
            Some((path, relative))
        })
        .max_by_key(|(_, relative)| relative.as_os_str().len())?;
    let name = free_name(relative.file_name()?.to_str()?, &aliases)?;
    let id = key(&("path", &place.project, relative));
    Some(Hint::new(
        id,
        format!(
            "This path has come up twice in this project. Save it with `af alias save {name}`."
        ),
        Some(AliasValue::Path { path: path.clone() }),
    ))
}

fn free_name(base: &str, aliases: &[&Alias]) -> Option<String> {
    let name: String = base
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_') {
                c
            } else {
                '-'
            }
        })
        .skip_while(|c| !c.is_ascii_lowercase())
        .take(26)
        .collect();
    let name = name.trim_end_matches('-');
    std::iter::once(name.to_owned())
        .chain((2..=101).map(|n| format!("{name}-{n}")))
        .find(|name| {
            normalize_name(name).is_ok() && !aliases.iter().any(|alias| &alias.name == name)
        })
}

fn script_candidate(command: &Command<'_>) -> bool {
    command.chars >= SCRIPT_CHARS || command.lines >= SCRIPT_LINES
}

/// Executables, subcommands, operators and flag names are part of the shape.
/// A few argument values may differ.
fn repeated_shape<'a>(
    tokens: &[Token],
    previous: impl Iterator<Item = &'a CommandUse>,
) -> Option<Vec<Option<Token>>> {
    fn shape(tokens: &[Token]) -> Vec<Option<Token>> {
        let mut leading = 0;
        tokens
            .iter()
            .map(|token| match token {
                Token::Operator(_) => {
                    leading = 0;
                    Some(token.clone())
                }
                Token::Word(word) if is_flag(word) => {
                    leading = 2;
                    Some(Token::Word(word.split_once('=').map_or_else(
                        || word.clone(),
                        |(name, _)| format!("{name}="),
                    )))
                }
                Token::Word(word) => {
                    leading += 1;
                    (leading == 1
                        || leading == 2
                            && word.bytes().all(|c| c.is_ascii_alphabetic() || c == b'-'))
                    .then(|| token.clone())
                }
            })
            .collect()
    }
    let structure = shape(tokens);
    previous
        .into_iter()
        .any(|used| {
            if shape(&used.tokens) != structure {
                return false;
            }
            let changes = used
                .tokens
                .iter()
                .zip(tokens)
                .filter(|(a, b)| a != b)
                .take(MAX_PARAMETER_SLOTS + 1)
                .count();
            (1..=MAX_PARAMETER_SLOTS).contains(&changes)
        })
        .then_some(structure)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::aliases::Audience;

    const LONG: &str = "cargo test --workspace --all-targets --no-fail-fast --features integration-fixtures -- --test-threads=4 --include-ignored --show-output";

    fn place(folder: &Path) -> Place {
        let folder = folder.canonicalize().unwrap();
        Place {
            project: folder.clone(),
            folder,
        }
    }

    fn alias(place: &Place, name: &str, value: AliasValue) -> Alias {
        Alias {
            name: name.into(),
            project: place.project.clone(),
            value,
            owner: None,
            audience: Audience::Project,
            set_at: 0,
        }
    }

    fn command_alias(place: &Place, name: &str, command: &str) -> Alias {
        alias(
            place,
            name,
            AliasValue::Command {
                command: command.into(),
            },
        )
    }

    #[test]
    fn longest_command_match_uses_words_and_can_skip_flags_and_variables() {
        let root = tempfile::tempdir().unwrap();
        let place = place(root.path());
        std::fs::create_dir(place.folder.join("checks")).unwrap();
        let short = command_alias(
            &place,
            "checks",
            "cargo test --workspace --all-targets --no-fail-fast",
        );
        let long = command_alias(&place, "all-checks", LONG);
        let wrong = command_alias(
            &place,
            "partial-word",
            "cargo test --workspace --all-targets --no-fail-fast --features integration",
        );
        let text = format!(
            "cd checks&&BUILD_MODE=release {}",
            LONG.replace(
                "test --workspace",
                "test --extra-config /bin-mapped-placeholder $RUST_SETTINGS --workspace"
            )
            .replace("/bin-mapped-placeholder", "profile")
        );
        let command = Command::parse(&text, &place.folder, &place.folder).unwrap();
        let matched = existing(&place, &[&short, &long, &wrong], Some(&command), &[]).unwrap();
        assert_eq!(matched.alias.unwrap().name, "all-checks");
        assert!(existing(&place, &[&wrong], Some(&command), &[]).is_none());
    }

    #[test]
    fn path_matching_respects_segments_symlinks_and_nested_checkouts() {
        let root = tempfile::tempdir().unwrap();
        let place = place(root.path());
        let long = place
            .folder
            .join("project/source/long_shared_fixture_directory");
        let similar = long.with_file_name("long_shared_fixture_directory_extra");
        std::fs::create_dir_all(&long).unwrap();
        std::fs::create_dir_all(&similar).unwrap();
        let alias = alias(&place, "fixtures", AliasValue::Path { path: long.clone() });
        assert!(existing(&place, &[&alias], None, &[long.join("file")]).is_some());
        assert!(existing(&place, &[&alias], None, &[similar.join("file")]).is_none());
        let nested = place.folder.join("nested");
        std::fs::create_dir_all(nested.join(".git")).unwrap();
        let shortcut = place.folder.join("shortcut");
        std::os::unix::fs::symlink(nested, &shortcut).unwrap();
        let text = format!("cat {}/file", shortcut.display());
        assert!(Command::parse(&text, &place.folder, &place.folder).is_none());
        let other = tempfile::tempdir().unwrap();
        assert!(Command::parse(LONG, &place.folder, other.path()).is_none());
    }

    #[test]
    fn shell_input_is_observed_without_treating_data_as_commands() {
        let root = tempfile::tempdir().unwrap();
        let place = place(root.path());
        let text = format!("cat <<'BRIEF'\n{LONG}\nBRIEF");
        assert!(Command::parse(&text, &place.folder, &place.folder).is_none());
        assert!(
            Command::parse(
                "printf '%s' 'literal << arrows'",
                &place.folder,
                &place.folder
            )
            .is_some()
        );
        let call = Call {
            kind: ToolKind::Execute,
            input: Some(serde_json::json!({"cmd": ["/bin/bash", "-lc", LONG]})),
            ..Call::default()
        };
        assert_eq!(call.command(), Some(LONG));
        let antigravity = serde_json::json!({"CommandLine": LONG});
        assert_eq!(command_text(&antigravity), Some(LONG));
        let wrapped = format!("/bin/bash -lc {}", shell_words::quote(LONG));
        let shell = Command::parse(&wrapped, &place.folder, &place.folder).unwrap();
        let plain = Command::parse(LONG, &place.folder, &place.folder).unwrap();
        assert_eq!(shell.tokens, plain.tokens);
        assert_eq!(shell.chars, plain.chars);
        assert_eq!(shell.text, wrapped);
    }

    #[test]
    fn script_requires_two_uses_and_a_small_set_of_changing_values() {
        let root = tempfile::tempdir().unwrap();
        let place = place(root.path());
        let script = |package: &str| {
            format!(
                "cargo check --package={package}\ncargo fmt --check\ncargo build --locked\ncargo test --locked\ncargo doc --no-deps"
            )
        };
        let samples = [script("one"), script("two"), script("three")];
        let commands = samples
            .iter()
            .map(|text| Command::parse(text, &place.folder, &place.folder).unwrap())
            .collect::<Vec<_>>();
        let mut history = VecDeque::new();
        assert!(suggest(&place, history.iter(), Vec::new(), Some(&commands[0]), &[]).is_none());
        history.push_back(Use {
            number: 1,
            command: Some(CommandUse {
                script_candidate: true,
                directory: PathBuf::new(),
                tokens: commands[0].tokens.clone(),
            }),
            paths: Vec::new(),
        });
        let hint = suggest(&place, history.iter(), Vec::new(), Some(&commands[1]), &[]).unwrap();
        assert!(hint.text.contains("script arguments"));
        assert!(!hint.text.contains('\n'));
        let different = script("three").replace("cargo fmt", "cargo clean");
        let different = Command::parse(&different, &place.folder, &place.folder).unwrap();
        assert!(suggest(&place, history.iter(), Vec::new(), Some(&different), &[]).is_none());
    }

    fn execute(controller: &mut Controller, ticket: TurnTicket, id: &str, command: &str) {
        let update = serde_json::from_value(serde_json::json!({
            "sessionUpdate": "tool_call",
            "toolCallId": id,
            "title": "Run a command",
            "kind": "execute",
            "status": "in_progress",
            "rawInput": {"command": command}
        }))
        .unwrap();
        controller.observe_alias_call(ticket, &update);
    }

    fn running_chat(
        controller: &mut Controller,
        agent: AgentId,
        folder: &Path,
    ) -> (TurnTicket, Receiver<WorkerCommand>) {
        use super::super::tests::{attach_worker, bound_segment};
        let chat = controller.create_thread(agent, folder);
        let segment = bound_segment(controller, chat);
        let worker = attach_worker(controller, segment);
        assert!(controller.send(chat, "first user message"));
        let ticket = controller.thread(chat).unwrap().active_ticket().unwrap();
        worker.try_iter().for_each(drop);
        (ticket, worker)
    }

    fn host(temp: &tempfile::TempDir) -> Controller {
        let mut controller = Controller::load(None, Arc::new(|_| Err(LaunchError::MissingCommand)));
        let profile = crate::api::Profile::new(temp.path().join("profile"));
        controller.open_aliases(&profile, &std::env::current_exe().unwrap());
        controller
    }

    #[test]
    fn repeats_across_chats_give_one_host_hint_on_the_next_prompt() {
        let root = tempfile::tempdir().unwrap();
        let mut controller = host(&root);
        let (first, _worker) = running_chat(&mut controller, AgentId::OpenCode, root.path());
        let (second, worker) = running_chat(&mut controller, AgentId::OpenCode, root.path());
        execute(&mut controller, first, "first", LONG);
        execute(&mut controller, first, "first", LONG);
        assert!(
            controller
                .alias_hint_for_prompt(first.thread, "next")
                .is_none()
        );
        execute(&mut controller, second, "second", LONG);
        assert!(controller.thread(second.thread).unwrap().queue.is_empty());
        assert!(
            controller
                .alias_hint_for_prompt(second.thread, "/compact")
                .is_none()
        );
        assert!(controller.send(second.thread, "the user's next prompt"));
        assert!(controller.finish_prompt(second.segment, second, Ok(StopReason::EndTurn)));
        let prompt = worker
            .try_iter()
            .find_map(|command| match command {
                WorkerCommand::Prompt(prompt) => Some(prompt),
                _ => None,
            })
            .unwrap();
        assert_eq!(prompt.text, "the user's next prompt");
        assert_eq!(
            prompt.alias_hint.as_deref(),
            Some(
                "[Akerflux] This command has come up twice in this project. Save it with `af alias save cargo-test`."
            )
        );
        assert_eq!(
            controller.suggested_alias(second.thread),
            Some(AliasValue::Command {
                command: LONG.into()
            })
        );
        assert!(controller.alias_hint_delivered(second.thread));
        execute(&mut controller, prompt.ticket, "other", "pwd");
        execute(&mut controller, prompt.ticket, "fourth", LONG);
        assert!(
            controller
                .alias_hint_for_prompt(second.thread, "next")
                .is_none()
        );
    }

    #[test]
    fn a_matching_alias_can_steer_and_auto_compaction_resets_its_reminder_limit() {
        use crate::acp::wire::{CompactionStatus, CompactionUpdate};
        let root = tempfile::tempdir().unwrap();
        let mut controller = host(&root);
        let connector = controller
            .create_connector(crate::agents::ConnectorTemplate::Codex, "Fixture".into())
            .unwrap();
        let (ticket, worker) = running_chat(&mut controller, connector, root.path());
        let place = place(root.path());
        let mut setting = controller.agents.get(connector).unwrap().clone();
        setting.steering = true;
        controller.upsert_agent_setting(setting);
        controller
            .workers
            .get_mut(&ticket.segment)
            .unwrap()
            .supports_steering = true;
        controller
            .set_alias(command_alias(&place, "test-suite", LONG))
            .unwrap();
        let assert_steer = |worker: &Receiver<WorkerCommand>| {
            assert!(worker.try_iter().any(|command| matches!(command,
                WorkerCommand::Steer(steer) if matches!(steer.target, SteerTarget::AliasHint)
                    && steer.text == "[Akerflux] A shared command alias matches this call. Read it with `af alias test-suite`."
            )));
        };
        execute(&mut controller, ticket, "first", LONG);
        assert_steer(&worker);
        assert!(!controller.alias_hint_steered(ticket, SteerResult::PromptRequired));
        assert!(
            controller
                .alias_hint_for_prompt(ticket.thread, "next")
                .is_some()
        );
        assert!(controller.alias_hint_delivered(ticket.thread));
        execute(&mut controller, ticket, "intervening-use", "pwd");
        execute(&mut controller, ticket, "again", LONG);
        assert!(
            !worker
                .try_iter()
                .any(|command| matches!(command, WorkerCommand::Steer(_)))
        );
        let update = CompactionUpdate::new("compact-1", CompactionStatus::Completed);
        assert!(controller.apply_compaction_update(
            ticket.thread,
            ticket.segment,
            Some(ticket),
            &update
        ));
        execute(&mut controller, ticket, "after-compact", LONG);
        assert_steer(&worker);
    }
    #[test]
    fn saving_reuses_identical_bodies_and_confirms_the_exact_replacement() {
        use crate::api::{ApiServer, Caller};

        let root = tempfile::tempdir().unwrap();
        let profile = crate::api::Profile::new(root.path().join("profile"));
        let mut server = ApiServer::start(&profile).unwrap();
        let mut controller = host(&root);
        server.apply_launch_environment(&mut controller);
        let (owner, _owner_worker) = running_chat(&mut controller, AgentId::OpenCode, root.path());
        let (requester, _worker) = running_chat(&mut controller, AgentId::OpenCode, root.path());
        let place = place(root.path());
        let mut original = command_alias(&place, "shared", "cargo check");
        original.owner = Some(owner.thread);
        controller.set_alias(original.clone()).unwrap();
        execute(&mut controller, requester, "use-one", LONG);
        execute(&mut controller, requester, "use-two", LONG);
        assert!(
            controller
                .alias_hint_for_prompt(requester.thread, "next")
                .is_some()
        );

        let grants = controller.parent_grants.as_ref().unwrap();
        let token = grants
            .token(requester.thread, AgentId::OpenCode, None)
            .unwrap();
        let (thread, grant) = grants.authenticate(&token).unwrap();
        let caller = Caller::Parent {
            thread,
            grant: grant.id,
        };
        let request =
            |server: &mut ApiServer, controller: &mut Controller, name, confirm: Option<&str>| {
                server
                    .dispatch_for_test(
                        &caller,
                        "aliases.set",
                        serde_json::json!({"suggested": true, "name": name, "confirm": confirm}),
                        controller,
                    )
                    .unwrap()
            };
        let offered = request(&mut server, &mut controller, "shared", None);
        assert_eq!(offered["status"], "confirm_replace");
        assert_eq!(offered["alias"]["owner"], owner.thread.get());
        assert_eq!(offered["alias"]["value"], "cargo check");
        assert!(controller.thread(owner.thread).unwrap().queue.is_empty());
        original.value = AliasValue::Command {
            command: "cargo check --locked".into(),
        };
        controller.set_alias(original).unwrap();

        let changed = request(
            &mut server,
            &mut controller,
            "shared",
            offered["confirm"].as_str(),
        );
        assert_eq!(changed["status"], "confirm_replace");
        assert_eq!(changed["alias"]["value"], "cargo check --locked");
        let done = request(
            &mut server,
            &mut controller,
            "shared",
            changed["confirm"].as_str(),
        );
        assert_eq!(done["status"], "replaced");
        assert_eq!(done["alias"]["owner"], owner.thread.get());
        assert_eq!(done["alias"]["value"], LONG);
        let notice = &controller.thread(owner.thread).unwrap().queue[0];
        assert!(notice.host);
        assert!(notice.text.contains(&format!(
            "Chat #{} changed your shared alias",
            requester.thread.get()
        )));
        assert!(
            notice
                .text
                .contains("Previous command\n$ cargo check --locked")
        );
        assert!(notice.text.contains(LONG));

        for name in ["shared", "another-name"] {
            let duplicate = request(&mut server, &mut controller, name, None);
            assert_eq!(duplicate["status"], "reused");
            assert_eq!(duplicate["alias"]["name"], "shared");
        }
        assert_eq!(controller.aliases().in_project(&place.project).len(), 1);
        assert_eq!(controller.thread(owner.thread).unwrap().queue.len(), 1);
    }
}
