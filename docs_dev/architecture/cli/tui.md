# TUI errors

## Rule

- Show errors to the user in the TUI.
- An error never makes the TUI exit. The user decides when to quit.
- Nothing writes to stdout or stderr while the TUI runs: it corrupts the screen.

## Do / Don't

- Do show the error in the view or a modal, for example `detail_state.show_error`.
- Don't call `eprintln!`, `unwrap()` or `exit()`.

## Known gaps

- `cli/src/tui/app.rs` reports failed loads with `eprintln!`.
- Libraries the TUI calls can print or exit, for example the token refresh messages in `http_client/src/client.rs`. See [logging](../../principles/libraries/logging.md) and [errors](../../principles/libraries/errors.md).
- `unwrap()` in `cli/src/tui/app.rs` and `renderers/events_renderer.rs`.
- No panic hook restores the terminal.

## TODO

- Decide one way to show errors that are not tied to a view.
