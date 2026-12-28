# Library errors

## Rule

- Libraries return a `Result`. The caller decides what to do.
- Libraries don't `panic!` or exit the process: a server would drop requests and the TUI would die.

## Do / Don't

- Do return errors with enough context to act on.
- Don't use `panic!`, `unwrap()` or `process::exit` outside tests and binary entry points.

## Known gaps

- `panic!` in `env_common`, `utils`, `terraform_runner`, `env_aws_direct` and `internal-api`.
- `exit()` in `env_common`, `utils`, `env_aws_direct`, `env_azure`, `env_azure_direct` and `terraform_runner`.
- Many `unwrap()` calls, most in `env_common`, `utils` and `gitops`.

## TODO

- Decide when to use `thiserror` types and when `anyhow`.
- Decide whether `expect()` is allowed for states that can't happen.
