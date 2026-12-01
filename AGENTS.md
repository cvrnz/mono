# Agent instructions

- Mono is a Tauri 2 desktop app for folders on this computer: the page in `src/` (React, Vite,
  pnpm), the app in `src-tauri/`, and `crates/core`, which does a project's file, search, git and
  terminal work for both the app and `mono-host`. New project features go in `crates/core`.
- `crates/host` has the SQL and theme repo code the app and `mono-host` share. The terminal
  version is a Neovim plugin in its own repo (`mono-nvim`, usually cloned next to this one) that
  talks to `mono-host`. A feature added to the app's page usually wants its counterpart in its
  `lua/mono`, and a change to `mono-host`'s messages has to keep the plugin working.
- Use pnpm for the page, not npm or Yarn.
- Closing the window and quitting go through the page (app → `app:quit-requested` → page asks
  about unsaved changes → `quit`), so keep that path working.
- Write comments only where the code can't explain itself.
- Checks: `pnpm build && pnpm lint`, `cargo test --workspace`.
