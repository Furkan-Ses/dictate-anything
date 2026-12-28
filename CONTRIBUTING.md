# Contributing

Bug reports, especially with your system and desktop, are as useful as code.

## Your first pull request

1. For anything bigger than a small fix, open an issue first, so that no work is wasted.
2. Press **Fork** on GitHub, then get your copy: `git clone https://github.com/<you>/dictate-anything`.
3. Make a branch, `git switch -c my-fix`, and change one thing.
4. Run the three checks below, commit and `git push -u origin my-fix`.
5. Open the pull request with the link that `git push` prints. A maintainer starts the tests on Linux, macOS and Windows, reads it and merges it or says what is missing.

Using an AI coding agent is fine. Read what it wrote and try it before you send it.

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
