# Contributing to Launchpad

Thank you for helping. Launchpad is maintained by Aditya Upadhyay.

## Before you start

- Open an issue first for anything larger than a small fix, so we agree on the change before you write it.
- One change per pull request.

## Making the change

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

All three must pass; CI runs them on Linux, macOS and Windows.

- Tests come with every behaviour change. Never delete or weaken an existing test to make a change pass.
- Changes to the workflow language (`docs/language.md`) need a new case in `conformance/` and, for a schema change, a migration.
- New dependencies need a reason in the pull request.

## Workflows

Shared workflows are published to [launchpad-workflows](https://github.com/adityaupadhyay0/launchpad-workflows), not to this repository. A workflow based on someone else's skill names its source and keeps its licence.

## Licence

By contributing you agree that your contribution is licensed under the Apache License 2.0, as the rest of the project is.
