# Contributing

Bug reports, especially with your system and desktop, are as useful as code.

## Code

See [docs/install.md](docs/install.md#build-from-source) for build tools, [docs/how-it-works.md](docs/how-it-works.md) for the design and part 2 of [AGENTS.md](AGENTS.md) for layout and contracts.

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

- Keep a pull request to one thing and say how you tried it.
- Comments explain why, not what.
- Error messages name the cause and the fix.
- Never include API keys, recordings or dictated text.
- Update the docs when a command, flag or setting changes.

Contributions are under the [MIT licence](LICENSE).
