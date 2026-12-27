# Provider icons

The chat list and the connector cards in Settings → Agents show the official
logo of each provider. The files in `ui/icons/providers/` are unmodified copies,
downloaded on 2026-12-27.

| File | Source |
| --- | --- |
| `claude.svg` | <https://claude.ai/favicon.svg> |
| `codex-dark.svg`, `codex-light.svg` | White and black OpenAI Blossom from `OpenAI-logos.zip` on <https://openai.com/brand/> |
| `opencode-dark.svg`, `opencode-light.svg` | `opencode-logo-transparent-dark.svg` and `-light.svg` from <https://opencode.ai/brand> |
| `antigravity.svg` | Icon, full color, from <https://antigravity.google/press> |

`-dark` files are for dark themes, `-light` files for the light theme.

- **Codex:** OpenAI publishes no separate Codex symbol, only the Blossom next to
  the word "Codex". Its rules ask for the complete file with the built-in clear
  space, so the 42px image extends past its 26px cell (sizes at 100%). The Codex icon in the ACP
  registry is the old Blossom, which OpenAI asks not to use.
- **OpenCode:** at least 16 × 20px, always 4:5, no recoloring. The logo has that
  size at 100%; the default of 70% shows it at 11 × 14px, below that minimum.
- **Size:** Settings → Appearance → Provider logos scales the logos in the chat
  list together, 50% to 150%. The default is 70%. Connector cards always use 100%.
- Custom ACP connectors have no logo and show the first letter of their name.

The logos are trademarks of their owners and only identify the provider.
