# CLI errors and exit codes

## Rule

- Exit `0` on success and non-zero on failure, so scripts can tell.
- Write error messages to stderr. Say what failed and why.
- Only the CLI binary decides to exit. Libraries [return errors](../../principles/libraries/errors.md).

| Code | Meaning today |
|---|---|
| `0` | Success |
| `1` | Failure |
| `2` | `driftcheck`: drift detected. Also invalid arguments (the argument parser's default) |

## Do

- Use `exit_on_err` and `exit_on_none` in `cli/src/commands/mod.rs`.

## Known gaps

- Libraries exit the process themselves, see [library errors](../../principles/libraries/errors.md).
- Errors are reported in two ways: `eprintln!` and `log::error!`.

## TODO

- Decide the exit codes, including the double meaning of `2`.
- Decide between `eprintln!` and `log::error!` for user-facing errors, and the message format.
