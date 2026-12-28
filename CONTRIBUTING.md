# Contributing

Bug reports, especially with your system and desktop, are as useful as code.

## Code

See [docs/install.md](docs/install.md#build-from-source) for build tools, [docs/how-it-works.md](docs/how-it-works.md) for the design and part 2 of [AGENTS.md](AGENTS.md) for layout and contracts.

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

If you change a parser or the live typing, also run its fuzz target from `fuzz/fuzz_targets` on Linux (needs nightly Rust and [cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz)): `cargo +nightly fuzz run live_typing -- -max_total_time=180`.

- Keep a pull request to one thing and say how you tried it.
- Comments explain why, not what.
- Error messages name the cause and the fix.
- Never include API keys, recordings or dictated text.
- Update the docs when a command, flag or setting changes.

Contributions are under the [MIT licence](LICENSE).
