# The core's contract

The control plane's contract (tetera2's [ADR-0002](https://github.com/lucaswewa/tetera2/blob/main/docs/adr/0002-the-control-and-data-planes.md)), as the server writes it:

- `openapi.json`, the OpenAPI document: `tetera2-server --print-openapi`;
- `thing-descriptions.json`, every Thing's Description, by the Thing's name: `tetera2-server --print-thing-descriptions`.

Both describe the server as the desktop app meets it, managed: every interaction needs the token, as a bearer token. Nothing in them is the machine's: the descriptions' `id`s are those of a server named `tetera2-core`, and their `base`, `http://localhost:5000/`, stands for wherever a client finds the core.

**Never edit them by hand.** `cargo xtask contracts` writes them again, and the gate fails until the committed ones are what the server writes. A change to them is a change to the API: say so in the pull request. Each release adds them to its assets, from its own build, and tetera2 commits them from there ([ADR-0003](https://github.com/lucaswewa/tetera2/blob/main/docs/adr/0003-repositories-pins-and-deliverables.md)).
