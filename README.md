# tetera2-core

The headless core of [tetera2](https://github.com/lucaswewa/tetera2), an experiment in architecture for scientific software with CAD-style interaction: the document, the journal, the graph engine, compute, jobs and storage, served over HTTP and WebSocket by [teta-wot](https://github.com/lucaswewa/teta-wot).

It publishes the server, `tetera2-server.exe`, which tetera2's desktop app starts as its sidecar and its server bundle runs on the network. tetera2 uses its releases, and never compiles it ([ADR-0003](https://github.com/lucaswewa/tetera2/blob/main/docs/adr/0003-repositories-pins-and-deliverables.md)). The architecture, its decisions and this repository's plan are in tetera2's [`docs/`](https://github.com/lucaswewa/tetera2/tree/main/docs).

## The crates

Layered: each depends only on those below it, and the server is the only binary. The server, the Things, the file formats, the document and the content store exist so far; each of the others arrives in the phase of [the plan](https://github.com/lucaswewa/tetera2/blob/main/docs/plan/tetera2-core.md) named beside it.

| Crate | Holds | From |
|---|---|---|
| `tetera2-server` | the binary: the command line, `--managed`, `--web-root`, the routes of its own, the subscription, the data socket, uploads | C0.1 |
| `tetera2-things` | the teta-wot Things: `system`, `document`, `jobs`, later the devices' clients | C1.2 |
| `tetera2-graph` | the graph engine: operations, ports, parameters, recomputation | C5.1 |
| `tetera2-io` | the file formats, to and from the document | C2.8 |
| `tetera2-compute` | the algorithms, on rayon | C3.1 |
| `tetera2-document` | entities, snapshots, versions, transactions, the journal, sessions and undo | C2.2 |
| `tetera2-content` | the content store: BLAKE3 handles, memory and disk, references, garbage collection | C2.1 |

## What's here

```
crates/tetera2-server/   the server binary, and its own routes: content, the subscription, the data socket, uploads
crates/tetera2-things/   the teta-wot Things: system; document, whose actions are the commands, and import, a job; jobs, those running; each session's uploads
crates/tetera2-io/       the file formats: meshes from PLY, STL and OBJ, made into the protocol's clusters
crates/tetera2-document/ the document: entities, transactions, jobs, snapshots, their one writer, its journal, its retained changes
crates/tetera2-content/  the content store: blobs by their BLAKE3 handles, and who may read them
contracts/               the control plane's contract, as the server writes it
xtask/                   the gate, local CI and releases
deny.toml                cargo-deny's checks: the licences allowed, advisories, the sources of crates
CHANGELOG.md             what each release holds
CLAUDE.md                the rules for working here: delivering a change, dependencies, tests, checks
```

## Setting up

Windows 11 on x86_64 only (CLAUDE.md).

1. **Visual Studio 2022's C++ build tools**, with the Windows SDK: Rust's MSVC toolchain links with them.
2. **Rust through rustup, on the MSVC host.** The repository pins its toolchain (`rust-toolchain.toml`), tetera2's, but a toolchain file can't name a host, so rustup's default host decides it:

   ```powershell
   rustup set default-host x86_64-pc-windows-msvc
   ```

3. **cargo-deny,** which the checks run:

   ```powershell
   cargo install cargo-deny --version 0.20.2 --locked
   ```

## Working on it

| | |
|---|---|
| `cargo run -p tetera2-server -- --managed` | the server as the desktop app's sidecar (tetera2's [ADR-0004](https://github.com/lucaswewa/tetera2/blob/main/docs/adr/0004-the-desktop-shell-and-the-core-sidecar.md)): on 127.0.0.1, on a port of its choosing, with a JSON ready line on stdout and a fresh token in `%LOCALAPPDATA%\tetera2\tokens\`, which every interaction needs as a bearer token. Closing its stdin (Ctrl+Z, then Enter) stops it |
| `cargo run -p tetera2-server -- --listen 127.0.0.1:5000` | the server on an address of its own, until Ctrl-C. It asks for no token yet. It answers requests that name loopback or the address; `--allow-host lab-pc.local`, once for each, adds the names clients use on a network |
| `--web-root <folder>`, with either | that folder's files at `/`, such as tetera2's browser build (`web\dist\browser`), for what the Things don't answer |
| `--data-root <folder>`, with either | where the core keeps its data: its content store, in `content\`, and the document's journal, `journal.jsonl`, replayed at start-up. By default, `%LOCALAPPDATA%\tetera2\data\` |
| `cargo run -p tetera2-server --features testing -- --managed` | the server with its test routes, which put content and start sessions ([`src/testing.rs`](crates/tetera2-server/src/testing.rs)). A release is built without them |
| `cargo run -p tetera2-document --example transactions` | C2.2's test program: a hundred transactions from four tasks at once, the versions they made, and the entities at the last |
| `curl.exe -X POST http://127.0.0.1:5000/document/add_entity -H "Content-Type: application/json" --data-binary "@add.json"` | a command, to a server on `--listen 127.0.0.1:5000`: it answers `201` with the invocation, whose `href` gives its status, and with `/output` the acknowledgement, such as `{"version": 1, "id": 1}`. Each command's input, with its `key` and `base`, is in its Thing Description, `/document/` |
| `ws://127.0.0.1:5000/subscription/socket` | the subscription, to a server on `--listen 127.0.0.1:5000`: send `{"type": "subscribe", "topic": "scene", "protocol": "0.1"}`, with `"since"` the last version you have, and the changes come, after a snapshot if you have none, at `/data/{hash}`. Managed, the token goes first, `{"authorization": "Bearer …"}` |
| `curl.exe --data-binary "@mesh.ply" http://127.0.0.1:5000/content/upload` | an upload, to a server on `--listen 127.0.0.1:5000`: the file becomes content, and the answer is its handle, `{"handle": "…"}`. Nothing else changes, and no session may read it back. It's the session's, for its commands. Managed, the token goes in `Authorization` |
| `curl.exe -X POST http://127.0.0.1:5000/document/import -H "Content-Type: application/json" --data-binary "@import.json"` | an import, `{"key", "base", "upload": "<its handle>", "format": "ply"}`, or `stl` or `obj`: a job, whose finish adds a `mesh` entity, and whose output is the job's id. The entity's `data` names its mesh, `{"mesh": "…"}`, at `/data/{hash}`, which lists its clusters' handles. A file that isn't a mesh of its format fails the job, with why |
| `cargo run -p tetera2-server --example data_socket -- 127.0.0.1:5000` | a client of the data socket, `ws://127.0.0.1:5000/content/socket`, against a server on `--listen 127.0.0.1:5000`: it takes ten snapshots' handles from the subscription, asks for them at mixed priorities, cancels two, and prints the answers as they come |
| `curl.exe http://127.0.0.1:5000/jobs/running` | the jobs running, to a server on `--listen 127.0.0.1:5000`: each one's `id`, the `session` and `command` that started it, and the version its start made, `started`. A subscriber has them from its snapshot and the changes |
| `cargo run -p tetera2-server -- --print-openapi` | the OpenAPI document; `--print-thing-descriptions`, every Thing's Description. Neither serves |
| `cargo xtask contracts` | writes them again into [`contracts/`](contracts/README.md), the control plane's contract. The gate fails until they're the server's |
| `cargo xtask gate` | every check, on the working tree: the lockfile, formatting, clippy without the test routes and with them, the tests, the contracts, cargo-deny. Run it before each commit |
| `cargo xtask ci` | CI, on this machine (tetera2's [ADR-0006](https://github.com/lucaswewa/tetera2/blob/main/docs/adr/0006-local-ci-and-releases.md)): every check, on a fresh clone of the last commit. Its summary, in `target/ci/runs/`, goes in the pull request |
| `cargo xtask release v0.1.0` | a release, on this machine: `ci`'s checks on a fresh clone of the tag, then the server in release mode, its zip, its contracts and `SHA256SUMS`, into `dist/v0.1.0/`, for the owner to publish |

## Status

Milestone 1, a core that starts:

- **C1.1:** the server runs managed, as the desktop app's sidecar, or on an address of its own.
- **C1.2:** it serves the `system` Thing, whose `api_version` tetera2's UI checks. Managed, it requires the token. It serves a web root. Only the desktop app's page and its own may use it from a browser, and it answers only requests that name it, against DNS rebinding.
- **C1.3:** it writes its own contracts, the OpenAPI document and the Thing Descriptions. They're committed, and the gate checks them.
- **C1.4:** 0.1.0, the first release, for tetera2 to pin. [CHANGELOG.md](CHANGELOG.md) says what each release holds.

Milestone 2, a mesh on screen:

- **C2.1:** the content store keeps blobs by their BLAKE3 handles, on disk in the data root and in memory. `GET /data/{hash}` serves a blob to a session that may read a document that refers to it, and answers any other session as if the core hadn't it. No session may read a document until documents come.
- **C2.2:** the document, `tetera2-document`. One writer task applies transactions, all or none, each making the next version and a change in the protocol's operations. Readers share each version's snapshot, which never changes.
- **C2.3:** clients change the document with commands, the `document` Thing's actions: `add_entity`, `remove_entity`, `set_transform` and `set_material`. Each is applied once, however often it's sent with its key, and acknowledged with the version it made. Past the writer's queue, a command is refused with `Busy`, unsent.
- **C2.4:** the document's journal. Each command is on disk before it's acknowledged, and the journal is replayed at start-up, so a core that was killed starts again as it was: the same version, entities and digest, and each command's acknowledgement.
- **C2.5:** the subscription, a WebSocket on which clients follow the document as it changes. One that reconnects resumes from the last version it applied, while the core retains the changes after it, the last 1,000; otherwise it's sent a snapshot, as content. A client that falls further behind is sent `resync`, the others untouched.
- **C2.6:** the data socket, a WebSocket of a client's own on which it asks for content by its handle and cancels what it no longer wants. Each connection's requests are answered the highest priority first, and a request cancelled in time is never sent. A 200 MB response doesn't hold up commands.
- **C2.7a:** uploads, `POST /content/upload`: a file becomes content, and its handle comes back. The document doesn't change.
- **C2.7b:** the first jobs, on tetera2-protocol 0.1.1. A command's long work answers at once with its job's id, and the job's start and its finish are the document's changes, so a subscriber misses neither; a snapshot lists the jobs running, and so does the `jobs` Thing. A job that was running when the core stopped fails when it starts again.
- **C2.8:** `import`, the first job: a session's upload, a PLY, STL or OBJ, becomes a `mesh` entity, its mesh in clusters of the protocol's, which the renderer fetches. A file that isn't a mesh of its format fails the job with why, and changes nothing.
- **C2.9:** 0.2.0, milestone 2's release, for tetera2 to pin. [CHANGELOG.md](CHANGELOG.md) says what it holds, and its known limits.

Next in the plan: milestone 3, CAD-style interaction, from measurements in `f64` with units (C3.1).
