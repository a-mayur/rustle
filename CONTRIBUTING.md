# Contributing to Rustle

## Before you open a pull request

Run these and make sure they pass. Build the web UI first, because `rustle-server` embeds it:

```bash
npm --prefix web ci
```

```bash
npm --prefix web test
```

```bash
npm --prefix web run build
```

```bash
cargo fmt --all
```

```bash
cargo clippy --workspace --all-targets -- -D warnings
```

```bash
cargo test --workspace
```

The desktop app needs `pkg-config` and `libfontconfig1-dev` on Debian and Ubuntu.

## Guidelines

- Keep changes small and focused on one thing.
- Add a test for any new logic.
- Fail with a clear error when a precondition is not met. Do not silently fall back.
- Do not add a dependency for something a few lines of code can do.

## License

By contributing, you agree that your contributions are licensed under GPL-3.0-only.
