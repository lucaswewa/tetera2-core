# Working on tetera2-core

`tetera2-core` is tetera2's headless core: the document, the journal, the graph engine, compute, jobs and storage, served by teta-wot. It publishes the server, `tetera2-server.exe`, with the control plane's contract; [tetera2](https://github.com/lucaswewa/tetera2) uses its releases, pinned in its `pins.toml` ([ADR-0003](https://github.com/lucaswewa/tetera2/blob/main/docs/adr/0003-repositories-pins-and-deliverables.md)).

- **The architecture** is in tetera2's [`docs/architecture.md`](https://github.com/lucaswewa/tetera2/blob/main/docs/architecture.md), and its decisions in tetera2's [`docs/adr/`](https://github.com/lucaswewa/tetera2/blob/main/docs/adr/README.md). Checked out side by side, they are in `..\tetera2\docs\`.
- **The plan,** this repository's phases, is tetera2's [`docs/plan/tetera2-core.md`](https://github.com/lucaswewa/tetera2/blob/main/docs/plan/tetera2-core.md), and [how phases work](https://github.com/lucaswewa/tetera2/blob/main/docs/plan/README.md#how-phases-work).
- **A decision that changes the architecture** gets an ADR first, in tetera2's template's format, with the status "Proposed" until the owner accepts it: in tetera2's `docs/adr/` when it spans the repositories, otherwise in this repository's `docs/adr/`.

## Delivering a change

- **One branch and one pull request per change.** The owner approves every pull request before it is merged.
  - Never merge without that approval.
  - Never push to `main`, and never create a tag, without the owner's word.
  - **A phase of the plan** is one such change: the branch `c2.3-short-name`, the title `C2.3: <title>`, its description as [how phases work](https://github.com/lucaswewa/tetera2/blob/main/docs/plan/README.md#how-phases-work) says.
- **A change across repositories lands bottom-up:** teta-wot, the protocol or the extension SDK first, then the core, then tetera2's pins.
- **Nothing from a local checkout is committed:** no `[patch]` to a path in `Cargo.lock`. A `[patch]` table in `C:\repos\.cargo\config.toml` works on two repositories at once, and stays out of every commit.

## Rules

- **Platforms.** Windows 11 on x86_64 only.
- **CI and releases run on the owner's machine,** not on GitHub (tetera2's [ADR-0006](https://github.com/lucaswewa/tetera2/blob/main/docs/adr/0006-local-ci-and-releases.md)). GitHub runs no workflow; don't add one.
- **Line endings.** The repository stores LF.
- **Unsafe code** is forbidden in the workspace (`unsafe_code = "forbid"`).
- **The crates are layered** (README.md): each depends only on those below it, and `tetera2-server` is the only binary.
- **Tests:**
  - wait for a condition, never a fixed time;
  - give each test its own folder and port: port 0, or a temporary directory.

## Dependencies

- **Licences** must be on deny.toml's list: MIT, Apache-2.0, BSD-2-Clause, BSD-3-Clause, ISC, Zlib, Unicode-3.0, CC0-1.0 or Unlicense. Anything else, MPL-2.0 included, needs the owner's decision, recorded under `exceptions` in deny.toml for the one crate that needs it.
- **Use versions at least two weeks old:** `cargo update -p <crate> --precise <version>` back to the newest version old enough, for each crate that is newer.
  - An advisory that only a newer version fixes goes to the owner: wait, or take the newer version.
- **The component repositories,** teta-wot, tetera2-protocol and tetera2-ext-sdk, are git dependencies by tag, each added to `allow-git` in deny.toml.
- **Name each new dependency** in the pull request, with what it is for.

## Checks

Until C0.2 brings `cargo xtask gate` and `cargo xtask ci` (tetera2's ADR-0006), run the gate's steps by hand before each commit, on the working tree, stopping at the first failure:

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo deny --locked --log-level error check
```

Paste their results into the pull request's description.
