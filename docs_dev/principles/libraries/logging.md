# Library logging

## Rule

- Libraries report through a logging framework (`log` or `tracing`).
- Libraries don't write to stdout or stderr. The binary sets up logging and decides where it goes, for example with `setup_logging` in `utils/src/logging.rs`.

## Do / Don't

- Do use `log::info!`, `log::warn!` and friends.
- Don't use `println!` or `eprintln!`.
- Don't log secrets.

## Known gaps

`println!` or `eprintln!` in `env_common`, `utils`, `http_client`, `gitops`, `env_aws_direct`, `env_azure`, `env_azure_direct` and `terraform_runner`.

## TODO

- Decide when to use `log` and when `tracing`.
- Decide what each log level is for.
