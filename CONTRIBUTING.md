# Contributing to Grafeo Server

Thank you for your interest in contributing to Grafeo Server. This guide covers the development workflow, code standards, and pull request process.

## Getting Started

### Prerequisites

- **Rust** 1.100.0+ (edition 2024)
- **protoc**, the Protocol Buffers compiler (the `gwp` crate, in the default build, compiles its `.proto` files)
- **Node.js** 20.19+ or 22.12+ and npm (for the web UI; Vite 8 needs them)
- **Docker** (optional, for container builds)

An unused dependency fails the build (`cargo::unused_dependencies`). Cargo ignores crate versions published in the last 3 days (`.cargo/config.toml`), so a just-released version needs a few days before `cargo update` takes it.

### Clone and Build

The server embeds `client/dist` at compile time, and the default build fails without it. Build the web UI first, or create an empty folder for a server without the Studio's pages.

```bash
git clone https://github.com/GrafeoDB/grafeo-server.git
cd grafeo-server

# The web UI (or: mkdir -p client/dist)
cd client && npm ci && npm run build && cd ..

# Build with default features
cargo build

# Build with all features
cargo build --features full

# Run in-memory mode
cargo run
```

### Running Tests

```bash
# Default features (authentication included)
cargo test

# All features
cargo test --features full
```

### Web UI

```bash
cd client
npm ci
npm run build    # Production build (embedded into server binary)
npm run dev      # Dev server with HMR on http://localhost:5173
npm run lint     # ESLint
npx tsc --noEmit # Type check
```

## Development Workflow

1. Create a branch from `main`
2. Make your changes
3. Run the checks below
4. Open a pull request against `main`

### Pre-submit Checks

```bash
# Formatting
cargo fmt --all -- --check

# Linting (the default features, then every feature, as CI does)
cargo clippy --all-targets -- -D warnings
cargo clippy --workspace --all-targets --all-features -- -D warnings

# Tests
cargo test

# License/advisory audit
cargo deny check
```

If you have [prek](https://github.com/j178/prek) installed, `prek run --all-files` runs formatting, clippy, deny, and typo checks in one command.

## Code Style

The project follows the Grafeo Rust code style. Key points:

- **Formatting**: Use `cargo fmt` defaults. No custom rustfmt config.
- **Linting**: `clippy::all` and `clippy::pedantic` as warnings. See `Cargo.toml` `[workspace.lints.clippy]` for allowed exceptions.
- **Error handling**: Use `thiserror` enums. Never panic in library code. Use `?` propagation.
- **Naming**: No abbreviations in public APIs (exception: domain-standard like `Id`, `WAL`, `RDF`). `PascalCase` for types, `snake_case` for functions.
- **Imports**: Group by: std, external crates, workspace crates, current crate. Alphabetize within groups.
- **Documentation**: All public items should have doc comments. First line is verb-first (e.g., "Creates a new...", "Returns the...").
- **Unsafe**: `unsafe_code = "warn"` at crate level. Requires `// SAFETY:` justification.

### Architecture Patterns

- **Async boundaries**: Database operations run via `tokio::task::spawn_blocking` to avoid blocking the async runtime
- **Concurrency**: `parking_lot::Mutex` (not std), `DashMap` for session/rate-limit maps
- **State**: `ServiceState` (in grafeo-service) holds shared state; `AppState` (in grafeo-http) wraps it with HTTP-specific fields
- **Feature gating**: Use `#[cfg(feature = "...")]` on modules, struct fields, enum variants, and tests as appropriate

## Project Structure

```text
src/                            Binary crate (orchestrator)
  main.rs                       Entry point: compose transports, detect features
  config.rs                     CLI/env config (clap derive)
  lib.rs                        Minimal re-exports for integration tests
crates/
  grafeo-service/               Core business logic (transport-agnostic)
    query.rs, session.rs, database.rs, types.rs, error.rs, metrics.rs, ...
  grafeo-http/                  HTTP/REST transport adapter
    routes/, middleware/, state.rs, error.rs, encode.rs, types.rs, tls.rs
  grafeo-gwp/                   GQL Wire Protocol (gRPC) adapter
    backend.rs, auth.rs, encode.rs
  grafeo-boltr/                 Bolt v5 adapter (on the boltr crate)
    backend.rs, auth.rs, encode.rs
  grafeo-studio/                Embedded web UI (rust-embed)
  grafeo-sync/                  Async HTTP client for the sync protocol
  grafeo-maelstrom/             Maelstrom node for replication consistency tests
tests/
  integration.rs                Integration tests (HTTP, GWP and Bolt)
  *.rs                          Focused suites: authz, audit, cross-site, exposure, replication and others
client/                         React + TypeScript web UI
```

## Feature Flags

When adding new optional functionality, prefer feature-gating it. Some of the server's own features:

| Feature      | What it gates                              |
| ------------ | ------------------------------------------ |
| `owl-schema` | OWL/Turtle schema parsing                  |
| `rdfs-schema`| RDFS schema support                        |
| `json-schema`| JSON Schema validation                     |
| `auth`       | Authentication (in the default build)      |
| `tls`        | HTTPS support + `rustls` crate family      |
| `full`       | Every feature but the deprecated ones      |

The README's Feature Flags section lists them all.

Remember to:

- Add the feature to `full` in `Cargo.toml`
- Gate modules with `#[cfg(feature = "...")]` in the appropriate crate's `lib.rs`
- Gate related tests in `tests/`
- Update CI to test both with and without the feature

## Pull Requests

- Keep PRs focused on a single concern
- Include tests for new functionality
- Update `CHANGELOG.md` under the open release (`## [x.y.z] - Unreleased`) with your changes
- After a change of `Cargo.lock`, `python3 scripts/third_party_licenses.py write` brings `LICENSE-THIRD-PARTY` up to date; CI checks it and names the crates that differ
- Ensure all CI checks pass (formatting, clippy, tests, audit)
- Link related issues in the PR description

## Reporting Issues

File issues at [github.com/GrafeoDB/grafeo-server/issues](https://github.com/GrafeoDB/grafeo-server/issues). Include:

- Grafeo Server version (`grafeo-server --version`)
- OS and architecture
- Steps to reproduce
- Expected vs actual behavior

## License

By contributing, you agree that your contributions will be licensed under Apache-2.0.
