# Akerflux: roles, groups and notes

Akerflux keeps these for each project in its own profile, not in the project. `af skill show subagents` ends with what this project has now. Children get rules and notes by themselves: do not repeat them in assignments. Only top-level chats can change notes.

## Roles

A role is a list of models in priority order and standing rules, so that an assignment is only the task.

```sh
af role set NAME --setup "CONNECTOR, MODEL, EFFORT" --setup "..." "RULES"
af role set NAME CONNECTOR --model MODEL --effort EFFORT "RULES"   # a single model
af new NAME "Title" "Assignment"                                   # uses it
af role             # lists them; af role NAME shows the rules; af role rm NAME removes one
```

- A connector with the same name wins, so give roles names like `developer`.
- `af new ROLE` takes the first model of the list whose connector is enabled, which the catalog knows and whose usage limits are not reached. When a start fails, it takes the next one, and it prints which one it took and why it skipped the others. A running child never moves to another model.
- `af models ROLE` shows the list and what is available now. `--model` or `--effort` on `af new` turns the list off and uses the connector of its first model.

## Groups

A group is roles that work on an issue together, with text about how they do it.

- `af group set pair developer reviewer "The reviewer checks each commit."` adds or replaces one; `af group`, `af group NAME` and `af group rm NAME` work as for roles.
- A role can be there twice, for two children. Roles and groups share their names. A role or group that something uses cannot be removed.
- A group can have models too (`--setup` as for roles), for its roles that have none of their own (`af role set NAME --no-models "RULES"`). A role's own list wins. When a role is in several groups with models, `af new ROLE --group NAME` chooses.

## Models are the user's choice

- Because models cost the user money, edits require approval even with Allow all, unless the user grants that chat standing permission through **Allow for this chat** on the request or **Edit role and group models** in Permissions.
- When `af new` says that a role has no models, ask the user to fill them in, with the link `[Set up roles](akerflux-settings:roles)`: it opens the roles and groups in the project settings.
- `set by the user` in these lists means that the user saved it in the settings. Change its rules or text only when the work needs it, and say so in your reply. Use `af role set NAME --keep-models "RULES"` to edit the rules and preserve the model list.

## Notes

A note is one line that every new child gets with its first message, for example a known flaky test: `af note add "TEXT"`, `af note`, and `af note rm "BEGINNING"`. Keep the list short and remove what is outdated.

## Save on your own initiative what you would repeat in assignments

- A note, when a child reports a fact that the next one needs too, or when two children stumble over the same thing. It needs no question to the user.
- A role or group, when the user states a lasting choice or agrees to it, not for one task. When you are about to create a second child with the same setup and rules, offer to save them as a role, and save it after a yes.

## The `.akerflux` folder of the project

It can hold the same for everyone who clones the project:

- `roles/NAME.md`: `connector`, `model` and `effort` between two `---` lines, or `models:` with one `- CONNECTOR, MODEL, EFFORT` line for each, then the rules.
- `groups/NAME.md`: `roles: developer, reviewer`, optional `models:`, then the text.
- `notes.md` (one note per line), `docs/*.md` and `skills/NAME/SKILL.md`.

Create it only when `af shared` says that the user allows it. The user reviews each file in the project settings, and again after each change; until then it is not used. These files come before the profile.
