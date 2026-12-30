# Agent Rules

- Write everything (docs, code, comments) in English.
- Docs go in `docs/`, keep them short.
- Architecture: short, with Mermaid diagrams in `.md`.

## Design first

- Any change that affects the interface (`ui/`, UI copy, layout, colors, fonts, user-visible behavior) starts by updating the design in `design/`. Get approval from Arcon before implementing it.
- `design/src/pages/` shows the current app. Proposals go to `design/src/pages/issues/`, one page per issue, named `issue-<number>-<slug>.html`. Each page shows only the part the change affects.
- Ground designs in real behavior: Rust and Slint sources, not only screenshots.
- Design pages live in `design/`, not in `docs/`. Build with `cd design && npm run build` and commit the sources together with `design/dist/`.

## Restarting Akerflux

Restart only when Arcon asks, after the build is installed, and only with `~/.akerflux/p/akerflux/agent-scripts/restart-akerflux.py`, never by a manual stop and start. It notes the working chats, restarts Akerflux with its windows and tells those chats to go on. It cuts off your own turn too; you get the same message once Akerflux is back.

- Run it with `--dry-run` first. `--server HOST` also restarts a server over SSH, `--update` installs this build there, `--no-local` leaves this computer running.
- Check `~/.local/state/akerflux-restart/last.log` after it.
