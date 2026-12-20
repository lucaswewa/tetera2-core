# Changelog

All notable changes to `tetera2-core` are recorded here, in the format of [Keep a Changelog](https://keepachangelog.com/en/1.1.0/). Versions follow [Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.2.0] - 2026-12-19

The second release, milestone 2's: a mesh on screen. The core keeps a document, which clients change with commands and follow on a subscription, and content, which they fetch on a data socket of their own. It imports PLY, STL and OBJ files as meshes in chunks that the renderer draws. It's built on teta-wot 0.3.0 and tetera2-protocol 0.1.1. Its assets are `tetera2-server-0.2.0-x86_64-pc-windows-msvc.zip`, holding `tetera2-server.exe`; the control plane's contract, `openapi.json` and `thing-descriptions.json`; and `SHA256SUMS` ([ADR-0003](https://github.com/lucaswewa/tetera2/blob/main/docs/adr/0003-repositories-pins-and-deliverables.md)). It runs on Windows 11 on x86_64 only.

### Added

- **The content store,** `tetera2-content`: blobs named by their BLAKE3 hash, tetera2-protocol 0.1.0's `Handle`.
  - On disk, in the data root's `content\`. Each blob is written whole and synced before it takes its name, so it survives a restart, and a crash leaves none half-written.
  - In memory, those used last, up to 256 MiB.
  - A file whose bytes aren't its name's content is refused, never served.
  - The store keeps which documents refer to each blob.
- **`GET /data/{hash}`,** in either mode: content by its handle, for a session that may read a document that refers to it ([ADR-0002](https://github.com/lucaswewa/tetera2/blob/main/docs/adr/0002-the-control-and-data-planes.md), decision 8: a hash isn't a permission).
  - Any other session gets `404`, as for content the core hasn't, so that it can't learn by a hash what the core holds.
  - It's cached as immutable, `private`, with the handle as its `ETag`. `If-None-Match` gets `304`, after the read check.
  - A path that isn't 64 lowercase hex digits gets `400`.
  - Every session may read the core's document, and so the content it refers to: the subscription's snapshots, and imported meshes. With `--listen`, the anonymous session too.
- **Sessions:** each bearer token is a session of its own. Managed, there is one, the desktop app's. With `--listen`, its clients are one anonymous session.
- **`--data-root <folder>`,** with either mode: where the core keeps its data, its content store and the document's journal. By default, `%LOCALAPPDATA%\tetera2\data\`.
- **The feature `testing`,** for the server's tests: routes that put content and start sessions. A release is built without it. `cargo xtask gate` runs the tests with it, and clippy both with it and without.
- **The document,** `tetera2-document`: entities as tetera2-protocol has them, each with an id that the document gives it, from 1 and never twice; a kind; a transform in `f64`; a material; and its data's handles. Clients change it with commands, below.
  - **A transaction** is a command's edits, applied in order, all or none. Each one applied makes the next version, and a change in the protocol's operations.
  - **A refused transaction changes nothing.** It's refused if it has no edits, if an edit names an entity that the document hasn't, or if it holds a number that JSON can't carry.
  - **One writer task** applies transactions in the order they come. It publishes each version's snapshot before it answers, so a version that's been acknowledged can already be read.
  - **A snapshot never changes,** and its readers share it. Each entity is in an `Arc` of its own, so a version copies only the entities that its transaction changes.
- **Commands,** the `document` Thing's actions ([ADR-0002](https://github.com/lucaswewa/tetera2/blob/main/docs/adr/0002-the-control-and-data-planes.md), decisions 2 and 6): `add_entity`, `remove_entity`, `set_transform` and `set_material`, each a transaction of one edit; and `import`, a job, below. Each one's input is a JSON Schema in its Thing Description, which teta-wot checks before the command is sent: an input it doesn't allow gets `422`.
  - **Each command has a key,** from 1 to 128 characters, such as a UUID: its id, which its change carries. The writer remembers the last 10,000 commands it applied, by session and key. Sent again with its key, a command is answered as it was the first time, and makes no version; the key sent again with another command is refused.
  - **Each says the version it was based on,** which the writer keeps with it. Stale commands are refused from C3.3.
  - **The acknowledgement is the version the command made,** its invocation's output: `{"version"}`, and for `add_entity` also the entity's `id`.
  - **The writer's queue holds 256 transactions.** Past it, a command isn't sent, and its invocation ends with the error `Busy`. It changed nothing, so it can be sent again with its key.
  - **A refused command changes nothing,** and its invocation ends with the document's reason, such as an entity the document hasn't.
  - **A command is its session's:** managed, the desktop app's; with `--listen`, every client's is one session, `anonymous`.
  - **Its numbers are read as they were written,** to the last bit: serde_json's `float_roundtrip`. Without it, one number in ten between −1000 and 1000 was read a bit off.
  - **The contracts** have the `document` Thing's Description, and its commands' routes in the OpenAPI document.
- **The journal,** `journal.jsonl` in the data root ([ADR-0002](https://github.com/lucaswewa/tetera2/blob/main/docs/adr/0002-the-control-and-data-planes.md): a command is journaled).
  - **Each command the document applies is one JSON line:** the version it made, its session, its key, the version it was based on, and its edits.
  - **The line is on disk before the command is acknowledged:** written and flushed, then the version published, then the acknowledgement sent. A command takes about 0.9 ms with it here, most of it the flush.
  - **It's replayed at start-up,** before the server listens: the document, version by version, and the writer's window of commands, so that a command sent again after a restart is answered as it was. The server logs what it replayed: the lines, the version, the entities and the snapshot's digest.
  - **A torn last line,** which a stop mid-write leaves, is logged and cut off: its command was never acknowledged. Any other damaged line stops the start, with exit code 1, and the journal is left as it is.
  - **A journal is one core's at a time:** a second core on the same data root stops at start, with exit code 1.
  - **If it can't be written,** the core takes no more commands until it's started again: each ends with the error `InvocationError` and the reason.
- **The subscription,** `GET /subscription/socket`, the `subscription` Thing's WebSocket: a client follows the document as it changes, and resumes where it left off ([ADR-0002](https://github.com/lucaswewa/tetera2/blob/main/docs/adr/0002-the-control-and-data-planes.md), decision 4). Its messages are tetera2-protocol 0.1's, in JSON text.
  - **Managed, its token** goes in the upgrade request's `Authorization` header, or, as a browser must send it, in the first message, `{"authorization": "Bearer …"}`. Another token gets `401` on the upgrade, or closes the socket (1008).
  - **The client sends one `subscribe {topic, since, protocol}`.** Its `protocol` is read first: another than `0.1` is answered `unsupported-protocol`. What isn't a `subscribe`, or a second message, is answered `invalid-message`. Either closes the socket (1008).
  - **The first answer comes at once:** the changes after `since` while the core retains them, even none; otherwise a snapshot, whose content, `{topic, version, entities, jobs}`, is fetched at `/data/{hash}`. Then each change as it's applied, those that came while a message was being sent together in the next.
  - **The last 1,000 changes are retained,** in at most 8 MiB of JSON, after a restart too: the journal's replay retains them again.
  - **That's each client's bound too:** a client whose changes not yet sent are more is sent `resync`, and its socket closed (1000), even one that has stopped reading. The others aren't touched.
  - **The scene is the document:** both topics are sent every change, until something in the document isn't drawn.
  - **A stop closes the sockets** (1001), rather than waiting for them.
  - **Each snapshot stays in the content store** until garbage collection comes (C4.7).
  - **The contracts** have the `subscription` Thing's Description, and `GET /subscription/socket` in the OpenAPI document.
- **The data socket,** `GET /content/socket`, the `content` Thing's WebSocket: a client asks for content by its handle, cancels what it no longer wants, and gets it back, on a socket of its own ([ADR-0002](https://github.com/lucaswewa/tetera2/blob/main/docs/adr/0002-the-control-and-data-planes.md), decisions 1 and 5). Its messages are tetera2-protocol 0.1's binary frames: requests and cancellations, and responses.
  - **Its token** goes as the subscription's does: in the upgrade request, or in the first message.
  - **Each connection's requests are answered the highest priority first,** and of equal ones the earliest, one at a time. The next is chosen among all the requests that have come.
  - **A request cancelled before its content is sent** is answered `cancelled`, ahead of any content, and its content is never sent. A request being sent can't be cancelled.
  - **Content its session may not read is `not-found`,** as content the core hasn't is. Content the core can't read is `failed`.
  - **Its socket is closed** on a frame it can't read, or a request whose id is in flight (1002); a text message (1003); more than 65,536 requests in flight (1008); and at a stop (1001).
  - **Content is read and framed off the async threads,** and the socket goes on taking the client's frames while it reads and sends: a cancellation takes its request out of the queue at once, even behind a large response.
  - **A large response doesn't hold up commands:** in its test, their median was under 2 ms while a 200 MB response waited unread, and while it was read.
  - **The contracts** have the `content` Thing's Description, and `GET /content/socket` in the OpenAPI document.
- **Uploads,** `POST /content/upload`, the `content` Thing's other endpoint: a file's bytes become content, and the answer is its handle, `{"handle": "…"}` ([ADR-0002](https://github.com/lucaswewa/tetera2/blob/main/docs/adr/0002-the-control-and-data-planes.md), rule 2).
  - **Nothing else changes:** the document makes no version, and no document refers to the content, so no session may read it back.
  - **It's its session's:** only that session's commands may use it, such as `import`, while the core runs. After a restart, a file is uploaded again: the same bytes are put once.
  - **The same bytes get the same handle,** whoever sent them first.
  - **Up to 1 GiB.** A body larger is refused with `413`: before it's read when its `Content-Length` says so, otherwise as soon as it runs past. A body cut off is `400`.
  - **Managed, its token** goes in the `Authorization` header, which a browser's `fetch` can set. Another origin's page is refused with `403`, before anything is put.
  - **The store copies a blob for memory only when it keeps it,** outside the lock that its readers wait for.
- **Jobs,** a command's long work, such as an import ([ADR-0002](https://github.com/lucaswewa/tetera2/blob/main/docs/adr/0002-the-control-and-data-planes.md), decision 2).
  - **The command answers at once,** with its job's id, from 1 and never twice, while the job runs on.
  - **Its start and its finish are the document's changes,** each under the command's session and key, with the job as it is after it: `running`; then `completed`, with what it made, or `error`, with why, which changes nothing else. So a client that follows the document misses neither, and the journal keeps both, in a line's `job`: `{"start": …}`, with what its command asked of it, `{"complete": {"id"}}` or `{"fail": {"id", "reason"}}`.
  - **A snapshot lists the jobs running** at its version, in `jobs`. With none, it leaves `jobs` out, as a 0.1.0 core did: the same entities are then the same content.
  - **A job whose work fails, panics, or makes edits that the document refuses** fails, with the reason.
  - **Sent again with its key,** the command is answered with its job's start, and its work isn't run again. Its key sent with something else asked of its job is refused, as any command's is. A job's finish is the core's, not a command: the writer's window doesn't keep it.
  - **A job that was running when the core stopped fails** as the journal is replayed, before the server listens: "the core stopped before the job finished", its failure the journal's next line. The server logs how many.
  - **The `jobs` Thing** lists the jobs running, `GET /jobs/running`: each one's id, the session and command that started it, and the version its start made. Priorities, progress and cancellation come in C4.1.
  - **The contracts** have the `jobs` Thing's Description, and `GET /jobs/running` in the OpenAPI document.
- **Imports,** the command `import`, the first job: a file the session uploaded, `{"upload": "<its handle>", "format": "ply"}`, or `stl` or `obj`, becomes a `mesh` entity ([ADR-0002](https://github.com/lucaswewa/tetera2/blob/main/docs/adr/0002-the-control-and-data-planes.md), decisions 2 and 8). Its output is the job's id, and the version its start made.
  - **The formats,** in `tetera2-io`: PLY 1.0, ASCII and binary in either byte order; STL, binary and ASCII; and Wavefront's OBJ. A polygon becomes a fan of triangles, and what a mesh doesn't need is read past: colours, texture coordinates, groups, materials.
  - **A file that isn't a mesh of its format fails the job,** with why and where, such as `not a PLY mesh: its face 6 of 6: vertex 8, but the file has 8`, and changes nothing else. So does a file that isn't the session's upload.
  - **The normals are the file's,** or computed: each corner's from the triangles around its vertex that face within 30° of its own, VTK's `vtkPolyDataNormals`'s feature angle, weighted by their areas. A smooth surface stays smooth, and a cube's edges stay sharp. Triangles of no area are left out.
  - **The mesh is tetera2-protocol's,** of one level of detail, the file's: clusters of at most 8,192 triangles, meshoptimizer's spatial clusters, so that each is a compact part of the mesh, with its box. Each is compressed with the protocol's codecs, some 50 KB.
  - **It's kept near its origin,** as its positions are `f32`: a mesh farther from the origin than it is long is moved there, and the entity's transform puts it back where the file has it.
  - **The entity's data names its mesh,** `{"mesh": "…"}`, whose frame lists its clusters' handles, and its material is a light grey. The document refers to the mesh and to each cluster before the job's finish commits the entity, so a client can fetch them as soon as it sees it: on the data socket, or at `/data/{hash}`.
  - **The store's references are in memory,** so at each start, before the server listens, the document refers again to its entities' content, and the server logs how many blobs.
  - **Parsed off the async threads,** so that commands go on as a file is read.
  - **The contracts** have `import`, its input's schema and its output.

### Changed

- **The `system` Thing's `api_version` is `"0.2.0"`,** as the API has grown by the Things and routes above.
- **tetera2-protocol 0.1.1,** from 0.1.0: a change may carry its job, and a snapshot the jobs running. Without jobs, the core's changes and snapshots are as they were.

### Known limits

- **`--listen` asks for no token:** whoever can reach its address can use it, as one anonymous session, until tetera2's sessions (C8.1).
- **serde_json 1.0.151 has three advisories** that 1.0.157 fixes: RUSTSEC-2026-0649, -0650 and -0659. They're ignored in `deny.toml`, with their reasons, until 1.0.157 is two weeks old, on 2026-12-21.
  - This release's commands take a JSON body, and its sockets a JSON first message.
  - JSON nested 100,000 deep in a body, or 32,000 deep in a message, is refused by serde_json's recursion limit, and the server carries on.
- **chrono is unmaintained** (RUSTSEC-2026-0543), and teta-wot depends on it. The advisory is ignored until teta-wot replaces it.
- **One core per data root:** a second core on the same data root stops at start, with exit code 1. So a second instance of tetera2's desktop app, on the default data root, gets no ready line from its sidecar.
- **No checkpoints:** each start replays the whole journal, before the server listens. C2.4 measured 300,000 commands replayed in 0.41 s.
- **Nothing is collected yet:** snapshots, uploads and imported chunks stay in the content store until garbage collection comes (C4.7).
- **An upload is its session's only while the core runs:** after a restart, a file is uploaded again before it's imported.
- **An import has no bound but the upload's 1 GiB,** and can't be cancelled until C4.1. At its peak, the server's working set was some 12 times the file: 905 MB, the store's memory included, for a 72.5 MB PLY of 4 million triangles.
- **A mesh has one level of detail,** the file's.
- **A command's base is kept, not checked:** stale commands are refused from C3.3.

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

[Unreleased]: https://github.com/lucaswewa/tetera2-core/compare/v0.2.0...HEAD
[0.2.0]: https://github.com/lucaswewa/tetera2-core/releases/tag/v0.2.0
[0.1.0]: https://github.com/lucaswewa/tetera2-core/releases/tag/v0.1.0
