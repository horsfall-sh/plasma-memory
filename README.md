# Plasma Memory

A shared memory for software agents. Agents save what they learned and find it again in a
later session, over MCP (HTTP). It runs on one computer, in containers or in a Kubernetes
cluster, and it needs no message bus.

- **Records with a kind.** Rules that always hold, decisions with their reason, traps with their
  cause, the state of things now, and components. A newer state of the same subject and relation
  replaces the old one and keeps it as history.
- **Search by meaning and by words**, with an embedding server you run. Without one, search goes
  by words.
- **Rights as rows.** Every caller has its own token. A caller with no row can do nothing.
- **A brief for a new session**, cut to a size in tokens, with no model asked.
- **Session history** (optional): hooks for Claude Code keep each turn of your sessions.
- **One encrypted file** (SQLite with SQLCipher), held by a small store process.

Version 0.1.0. The first release.

## Parts

| Part | What it is |
|---|---|
| `service/` | the memory service: a WebAssembly component that Spin serves |
| `store/` | the store process: the only one that opens the encrypted file |
| `hooks/` | the session hooks for Claude Code |
| `deploy/` | images, a compose file and plain Kubernetes manifests |

[docs/how-it-works.md](docs/how-it-works.md) says what happens on a save and on a search.
[docs/FEATURES.md](docs/FEATURES.md) lists each feature with the test that shows it.

## Quick start with containers

You need Docker with Compose, `openssl` and `sha256sum`. The first build compiles the service, the store and
OpenSSL, so it takes a while. The first start downloads the embedding model (EmbeddingGemma),
which has its own terms of use.

```bash
bash deploy/compose-setup.sh                                  # once: keys and the first caller
docker compose -f deploy/compose.yaml build
docker compose -f deploy/compose.yaml run --rm store make     # once: the encrypted file
docker compose -f deploy/compose.yaml up -d
```

The service listens on `127.0.0.1:3000`. The first caller is `me`; its token is in
`deploy/state/caller-token`.

**Keep a copy of `deploy/state/store-key` somewhere else.** Without it the records are gone.

### Try it

```bash
token=$(cat deploy/state/caller-token)
curl -s http://127.0.0.1:3000/mcp -H "Authorization: Bearer $token" \
  -H 'content-type: application/json' -d '{"jsonrpc":"2.0","id":1,"method":"tools/call",
  "params":{"name":"memory_remember","arguments":{"scope":"notes","entity_type":"decision",
  "text":"The greenhouse vents open at noon","rationale":"the plants wilt later in the day"}}}'

curl -s http://127.0.0.1:3000/mcp -H "Authorization: Bearer $token" \
  -H 'content-type: application/json' -d '{"jsonrpc":"2.0","id":2,"method":"tools/call",
  "params":{"name":"memory_recall","arguments":{"scope":"notes","query":"when do the vents open"}}}'
```

### List the tools, replace a record, erase one

The service says which tools it has and what each one takes. `entity_type` is one of
`invariant`, `decision` (needs a `rationale`), `gotcha` (needs a `root_cause`), `current_state`,
`component` and `project_state`.

```bash
call() {  # call METHOD PARAMS
  curl -s http://127.0.0.1:3000/mcp -H "Authorization: Bearer $token" \
    -H 'content-type: application/json' \
    -d "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"$1\",\"params\":$2}"
}

call tools/list '{}'

# A current_state or project_state with a subject and a relation: one live record for that pair.
for colour in green red; do
  call tools/call '{"name":"memory_remember","arguments":{"scope":"notes",
    "entity_type":"current_state","subject":"greenhouse","relation":"door colour",
    "text":"The greenhouse door is '"$colour"'"}}'
done

# The old one is shown too. Each line ends with its [key=...]; the replaced one has
# (superseded_by ...) behind that.
call tools/call '{"name":"memory_recall","arguments":{"scope":"notes",
  "query":"greenhouse door","include_history":true}}'
```

To erase a record for good, delete it and then purge it (copies of the store made before still
hold it). `KEY` is what stands after `key=` on its line:

```bash
KEY='mem:notes:...'
call tools/call '{"name":"memory_delete","arguments":{"scope":"notes","key":"'"$KEY"'"}}'
call tools/call '{"name":"memory_purge","arguments":{"scope":"notes","key":"'"$KEY"'",
  "reason":"saved by mistake"}}'
```

### Connect Claude Code

```bash
claude mcp add --transport http plasma-memory http://127.0.0.1:3000/mcp \
  --header "Authorization: Bearer $(cat deploy/state/caller-token)"
```

Claude Code keeps the header, and so the token, in its own settings file. Any other MCP client
that can send this header works the same way.

## Quick start without containers

You need Linux, Rust 1.101.0 or newer with the `wasm32-wasip2` target, [Spin](https://spinframework.dev)
4, `openssl`, `curl`, `sha256sum`, and the build tools for OpenSSL (a C compiler, `make`, `perl`).
In a checkout, `rustup` picks the version `rust-toolchain.toml` names: the one the checks run.

```bash
ci/fips-provider.sh .plasma-memory/fips   # once: builds the OpenSSL FIPS provider
./start.sh make                           # once: builds, makes the keys and the encrypted file
./start.sh run                            # store and service, until Ctrl-C
```

The service listens on `127.0.0.1:3000`. The token of `me` is in `.plasma-memory/caller-token`:
in [Try it](#try-it) and [Connect Claude Code](#connect-claude-code), read that file in place of
`deploy/state/caller-token`. For search by meaning, run [Ollama](https://ollama.com) on
`127.0.0.1:11434` and `ollama pull embeddinggemma`.

## Kubernetes

`deploy/kubernetes/make-file.yaml` and then `deploy/kubernetes/plasma-memory.yaml`. The steps are
written at the top of the first file, from building the images to pulling the embedding model;
without the model, search goes by words only. The network rules in the second file need a network
plugin that enforces them.

The caller is `me`, and its token is the `caller-token` file you made and kept in those steps.
Kubernetes keeps a Secret unencrypted in its own database unless
[encryption at rest](https://kubernetes.io/docs/tasks/administer-cluster/encrypt-data/) is switched
on for the cluster, and these Secrets hold the store key.

From your own computer:

```bash
kubectl -n plasma-memory port-forward svc/plasma-memory 3000:3000   # then http://127.0.0.1:3000/mcp
```

Inside the cluster, a pod in another namespace with the label `plasma-memory-caller: "true"`
calls `http://plasma-memory.plasma-memory:3000/mcp`.

## Callers, scopes and rights

Three files in `config/` (in Kubernetes: one ConfigMap). The service reads them anew for every
call.

| File | Holds | Example |
|---|---|---|
| `callers` | `name\|sha256-of-the-token`, one a line | `config/callers.example` |
| `scopes` | the names of the scopes; `closed` behind a name shuts one | `config/scopes.example` |
| `rights.rows` | who may do what, and where | `config/rights.rows.example` |

The examples hold no caller. With no `config/callers` the service refuses every call.

## Session hooks for Claude Code (optional)

The hooks give a new session a short brief of the folder's scope, and store each finished turn
as history. Tool results are never sent. What looks like a secret is masked first; that is a net,
not a proof.

**Nothing is stored until you name your folders** in your own file.

```bash
mkdir -p ~/.claude
( umask 077; cp deploy/state/caller-token ~/.claude/plasma-memory-token )   # or .plasma-memory/caller-token
hooks/install-session-hooks.sh --dry-run    # shows the settings it would write
hooks/install-session-hooks.sh
$EDITOR ~/.claude/plasma-memory-scopes      # for example:  work/garden   notes
bash ~/.claude/plasma-memory-hooks/harvest.sh --stats
```

A scope named there must be in `config/scopes`, with a right for your caller. The installer needs
`jq` and `curl`. It keeps your other hooks and copies `settings.json` aside before it changes it.

## Deleting

`memory_delete` hides a record from every read, and `memory_restore` brings it back. **The text
stays in the store's encrypted file until a purge.** `memory_purge` removes for good one record that was deleted first;
copies of the text in other records, and backups made before, keep it. If a secret was saved,
change the secret.

## Security

Read [SECURITY.md](SECURITY.md) before you put this where others can reach it. In short: the
port speaks plain HTTP and is meant for your own computer or a private network; the file is
encrypted at rest, and a caller with a right reads what that right covers.

The store uses the FIPS 140-3 validated OpenSSL FIPS Provider 3.5.9 (CMVP #5586), operated
outside its tested environment, and does not start without it. Plasma Memory itself is not
validated.

## Checks

```bash
ci/fips-provider.sh /some/folder
PM_FIPS_ENV=/some/folder/env.sh bash ci.sh      # everything; or one part: lint, clippy, test, ...
git config core.hooksPath .githooks             # once per clone: the commit hook
```

`ci.sh` is what the commit hook (`.githooks/pre-commit`, a part of it), the build service and
public CI (`.github/workflows/ci.yml`) run. It says at the start which tools are missing.

The checks were taken from [Plasma Core](#where-parts-come-from) at commit `99946d81`: formatting,
clippy with warnings denied, tests, build, dependency advisories and licences, a licence lint, a
leak and secret lint over the tree and the history, static rules, shell and manifest checks,
decision records and the feature list. `tests/faults.sh` plants one fault for each check and
requires that the check catches it. The end-to-end run starts both programs and calls them.

Checks of Plasma Core that have nothing to check here are left out:

| Left out | Why |
|---|---|
| console checks (format, web, clippy, tests, MSRV of the UI) | there is no console |
| testkit feature graph, sidecar release build | there is no testkit and no sidecar |
| crypto, storage and wire-format test vectors and their independent checkers | there is no wire protocol and no cryptography of its own |
| wasm probe of the protocol core | there is no protocol core; the service itself is built and linted for `wasm32-wasip2` |
| knowledge-store tests | there is no knowledge store |

The check of the minimum Rust version needs that toolchain; `SKIP_MSRV=1` skips it and the run
then ends with status 78, which is not a release pass.

## Where parts come from

A few files are adapted from Plasma Core (AGPL-3.0-only, same author). Each names its source in
its header; [store/README.md](store/README.md) lists the parts of the store. Nothing here depends
on Plasma Core's code.

## What it does not do

No import from another memory, no automatic distilling of sessions into records, no console.

## Licence

AGPL-3.0-only ([LICENSE](LICENSE)).
Copyright 2026 James Horsfall.
Commercial licences are available from the copyright holder; see
[NOTICE](NOTICE) for the contact.
