# CLI output

## Rule

- Output is human readable by default.
- With the global `--json` flag, output is machine readable: stdout holds only JSON.
- Results go to stdout. Progress, warnings and logs go to stderr, so piping works.

## Known gaps

- `module get` and `stack get` print JSON even without `--json`.
- `policy get` and `get-current-project` prefix their JSON with a label, so stdout is not valid JSON.
- `local status` and `driftcheck`, among others, ignore `--json`.

## TODO

- Decide the JSON shape of errors.
- Decide which JSON fields are stable for scripts.
- Check the remaining commands for `--json` support.
