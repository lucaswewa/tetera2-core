# Changelog

All notable changes to `tetera2-core` are recorded here, in the format of [Keep a Changelog](https://keepachangelog.com/en/1.1.0/). Versions follow [Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.1.0] - 2026-12-19

The first release: the core's server, which tetera2's desktop app starts as its sidecar, serving the `system` Thing whose API version tetera2's UI checks. It's built on teta-wot 0.3.0. Its assets are `tetera2-server-0.1.0-x86_64-pc-windows-msvc.zip`, holding `tetera2-server.exe`; the control plane's contract, `openapi.json` and `thing-descriptions.json`; and `SHA256SUMS` ([ADR-0003](https://github.com/lucaswewa/tetera2/blob/main/docs/adr/0003-repositories-pins-and-deliverables.md)). It runs on Windows 11 on x86_64 only.

### Added

- **The managed mode,** `--managed`, as tetera2's desktop app starts the core ([ADR-0004](https://github.com/lucaswewa/tetera2/blob/main/docs/adr/0004-the-desktop-shell-and-the-core-sidecar.md)):
  - it serves on 127.0.0.1, on a port it picks;
  - it writes a fresh 256-bit token to `%LOCALAPPDATA%\tetera2\tokens\core-<pid>.token`, in a folder that `icacls` limits to the account;
  - once it accepts connections, it writes one line on stdout: `{"ready": true, "version", "port", "pid", "token"}`;
  - it stops when its stdin closes, or on Ctrl-C, and removes its token file.
  - **The token is required** by every Thing's routes, as a bearer token. The descriptions, the directory and the OpenAPI document stay public.
- **`--listen <address>`** serves there until Ctrl-C, and prints where on stdout.
- **The `system` Thing,** with one property, `api_version`: the version of the core's API, `"0.1.0"`. tetera2's UI checks it before it uses the core.
- **`--web-root <folder>`,** with either mode, serves that folder at `/` for what the Things don't answer, such as tetera2's browser build.
- **Who may use it:**
  - **CORS** allows only the desktop app's page, `http://tauri.localhost`, and the server's own pages. Another origin's preflight gets `400`, and its other requests `403`.
  - **The `Host` check,** against DNS rebinding: a request that names another host than the server's gets `421`, before anything else. Managed, the server answers only loopback's names. With `--listen`, it also answers the address when it names one interface, and each name given with `--allow-host <name>`.
- **The contracts:** `--print-openapi` and `--print-thing-descriptions` print the control plane's contract without serving. It's committed in `contracts/`, and the gate checks that it's the server's.
- **Exit codes:** 0 when it was asked to stop, 2 for a mistake on the command line, 1 when serving fails. 75, to be started again, is reserved: nothing asks for a restart yet.
- **Local CI and releases** ([ADR-0006](https://github.com/lucaswewa/tetera2/blob/main/docs/adr/0006-local-ci-and-releases.md)), adapted from tetera2's:
  - **`cargo xtask gate`** runs the checks on the working tree: nothing from a local checkout in `Cargo.lock`, formatting, clippy, the tests, the contracts, cargo-deny.
  - **`cargo xtask ci`** runs them on a fresh clone of a commit, and writes a summary.
  - **`cargo xtask release v<version>`** runs them on a fresh clone of a tag, then builds the server's zip, its contracts and `SHA256SUMS` into `dist/`.
  - **`cargo xtask contracts`** writes the contracts again.

### Known limits

- **`--listen` asks for no token:** whoever can reach its address can use it, until tetera2's sessions (C8.1).
- **serde_json 1.0.151 has three advisories** that 1.0.157 fixes: RUSTSEC-2026-0649, -0650 and -0659. They're ignored in `deny.toml`, with their reasons, until 1.0.157 is two weeks old, on 2026-12-21. None of the core's routes takes a JSON body yet.
- **chrono is unmaintained** (RUSTSEC-2026-0543), and teta-wot depends on it. The advisory is ignored until teta-wot replaces it.

[Unreleased]: https://github.com/lucaswewa/tetera2-core/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/lucaswewa/tetera2-core/releases/tag/v0.1.0
