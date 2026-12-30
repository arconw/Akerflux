//! The Akerflux skill for agents. Its first page is short and for every chat;
//! the rest comes in parts, each for some commands. A chat reads a part with
//! `af skill show PART`, and the host hands one over when a chat starts such a
//! command without it, so that no agent works past rules it has not seen.

use serde_json::Value;

/// The page that `skill install` writes into a project.
pub const MAIN: &str = include_str!("../.agents/skills/akerflux/SKILL.md");

pub struct Part {
    pub name: &'static str,
    pub text: &'static str,
}

macro_rules! parts {
    ($($name:literal),* $(,)?) => {
        [$(Part {
            name: $name,
            text: include_str!(concat!("../.agents/skills/akerflux/", $name, ".md")),
        }),*]
    };
}

pub const PARTS: [Part; 10] = parts![
    "jobs", "issues", "subagents", "updates", "roles", "worktrees", "peers", "scripts", "cli", "access"
];

#[must_use]
pub fn part(name: &str) -> Option<&'static Part> {
    PARTS.iter().find(|part| part.name == name)
}

/// The names for a usage line.
#[must_use]
pub fn names() -> String {
    PARTS.iter().map(|part| part.name).collect::<Vec<_>>().join("|")
}

/// Whom an operation of a chat is about.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// A subagent of the calling chat that has worked already. A new one only
    /// gets its assignment, which `af new` sends for its caller.
    Child,
    /// Another chat.
    Peer,
    None,
}

/// The parts that a chat has to know before this operation, in reading order.
/// Reading and listing need none: they change nothing.
#[must_use]
pub fn required(operation: &str, params: &Value, target: Target) -> &'static [&'static str] {
    match operation {
        "subagents.create" if params.get("worktree").is_some_and(|name| !name.is_null()) => {
            &["subagents", "worktrees"]
        }
        "subagents.create" => &["subagents"],
        "subagents.send" | "threads.send" | "threads.subscribe" if target == Target::Peer => &["peers"],
        "subagents.team" => &["peers"],
        "subagents.send" | "subagents.stop" if target == Target::Child => &["updates"],
        "issues.create" | "issues.move" | "issues.reply" | "issues.edit" | "issues.delete"
        | "issues.set_executors" | "issues.set_board" | "issues.configure" => &["issues"],
        "storage.set_role" | "storage.remove_role" | "storage.set_group" | "storage.remove_group"
        | "storage.add_note" | "storage.remove_note" => &["roles"],
        "worktrees.remove" | "worktrees.clean" | "worktrees.protect" => &["worktrees"],
        "scripts.add" | "scripts.edit" | "scripts.remove" | "scripts.run" => &["scripts"],
        _ => &[],
    }
}

/// How a refusal names its part in the details of the error.
pub const DETAIL: &str = "skill_part";

/// What a refused command says before the part.
#[must_use]
pub fn handed_over(part: &Part) -> String {
    format!(
        "Not done yet. This chat has not read the part `{name}` of the Akerflux skill, which has the rules for this command. \
         It follows. Read it, then run the same command again.\n\n{text}",
        name = part.name,
        text = part.text.trim_end(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn every_part_is_named_where_an_agent_looks_for_it() {
        let subagents = part("subagents").unwrap().text;
        for part in &PARTS {
            assert!(part.text.starts_with("# Akerflux"), "{} has a title", part.name);
            let named = format!("`{}`", part.name);
            assert!(
                MAIN.contains(&named) || subagents.contains(&named),
                "the first page or the subagent part names {}",
                part.name
            );
        }
        assert!(MAIN.starts_with("---\nname: akerflux\n"));
    }

    #[test]
    fn a_command_needs_its_part_and_reading_needs_none() {
        let none = json!({});
        assert_eq!(required("subagents.create", &none, Target::None), ["subagents"]);
        let own = json!({ "worktree": "parser" });
        assert_eq!(required("subagents.create", &own, Target::None), ["subagents", "worktrees"]);
        assert_eq!(required("subagents.send", &none, Target::Child), ["updates"]);
        assert_eq!(required("subagents.send", &none, Target::Peer), ["peers"]);
        assert_eq!(required("threads.send", &none, Target::Peer), ["peers"]);
        assert_eq!(required("issues.reply", &none, Target::None), ["issues"]);
        assert_eq!(required("storage.set_role", &none, Target::None), ["roles"]);
        assert_eq!(required("scripts.add", &none, Target::None), ["scripts"]);
        assert_eq!(required("scripts.run", &none, Target::None), ["scripts"]);
        for reading in ["subagents.list", "subagents.read", "issues.list", "issues.read", "aliases.set", "jobs.run", "scripts.list"] {
            assert!(required(reading, &none, Target::Child).is_empty(), "{reading}");
        }
        assert_eq!(required("subagents.stop", &none, Target::Child), ["updates"]);
        // The assignment of a new child, and the removal of one that failed to start.
        assert!(required("subagents.send", &none, Target::None).is_empty());
        assert!(required("subagents.delete", &none, Target::Child).is_empty());
    }
}
