# Contributing to SearchUp

Thank you for your interest in contributing to **SearchUp**!

## Workflow

`main` is a protected branch—direct pushes are disabled and all changes go through reviewed Pull Requests:

1. **Fork** the repository on GitHub (or create a new branch if you have write access).
2. Create a descriptive topic branch from `main`:
   ```sh
   git checkout -b feat/your-feature-name
   ```
3. Make focused, well-tested changes keeping indexing and network work off the GTK main thread.
4. Run formatting, lints, and tests locally before pushing:
   ```sh
   cargo fmt --all -- --check
   cargo clippy --locked --no-default-features --all-targets -- -D warnings
   cargo clippy --locked --all-targets -- -D warnings
   cargo test --locked --no-default-features
   cargo test --locked
   ```
5. Push your branch to your fork and open a **Pull Request** targeting `main`.

## Security & Privacy Guidelines

- **Local-first by default:** Never initiate network requests unless triggered by an explicit user action (`Search Web`, `Ask AI`, or account connection).
- **Credentials:** Store secrets exclusively via `libsecret` (`src/network.rs`)—never in `config.json`, logs, or environment variables.
- **Untrusted file inputs:** Treat filenames, archive metadata, and document bodies in indexed folders (such as `~/Downloads`) as untrusted input—bound memory/size reads, sanitize terminal control characters, and avoid shell interpolation.
