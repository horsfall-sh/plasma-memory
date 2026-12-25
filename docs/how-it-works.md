# How Plasma Memory works

## 1. The pieces

```text
agent ──MCP over HTTP, bearer token──► service (Wasm on Spin) ──SQL over HTTP, its own token──► store ──► encrypted file
                                          │
                                          └──HTTP──► embedding server (Ollama)
```

- The **service** holds no state. It reads who may call from three files in `config/`, anew on
  every call. It can reach the store and the embedding server, and no other host.
- The **store** is one process and the only one that opens the file. It runs only the statements
  on its list (`service/src/statements.rs`, compiled into both programs), answers no call without
  a token but `/health`, and does not start without its token file.
- The **embedding server** turns text into vectors. It sees the text of records and questions, so
  run it where that is acceptable.

## 2. One call

Each call goes the same way, and stops at the first step that says no:

1. **Who.** The `Authorization` header holds a token; `config/callers` holds its SHA-256. No
   match: 401.
2. **What.** The tool and the scope must exist.
3. **May this caller do it?** A row in `config/rights.rows` must allow it. A caller with no row
   can do nothing. For a change or a delete, the author of the record is judged, inside the same
   transaction.
4. **Does it look like a secret?** Text to be stored, and a reason to be kept, are read against a
   pattern list first.
5. **The tool.**

A body over 1 MiB is refused.

## 3. Records

| Kind | For |
|---|---|
| `invariant` | what must always hold |
| `decision` | a choice, with its reason |
| `gotcha` | a trap, with its cause |
| `current_state` | how things are now |
| `component` | what a part is |
| `project_state` | where a paused piece of work stands |

The key of a record comes from its scope, kind and text, so the same save sent twice stores it
once.

A `current_state` or `project_state` with a `subject` and a `relation` is **keyed**: there is one
live record for that pair. A new one replaces it, and the old one is kept as history
(`include_history`, `as_of`). If an invariant speaks of the same pair, the new record does not
take its place: it waits as a candidate and the answer says that a review is needed.

**Delete** hides a record from every read. `memory_restore` brings it back. **The text stays in
the store's encrypted file until a purge.** A **purge** removes one deleted record for good and
rewrites the file, so that no free page keeps the text. It leaves one audit line with the caller
and the reason. Copies of the file made before keep the record.

## 4. Candidates

`memory_distill_candidate` queues something drawn from sessions. A candidate is not seen by an
ordinary recall. `memory_promote` makes it a live record, `memory_resolve_candidate` closes it,
and `memory_rollback_promotion` undoes a promotion. A candidate of kind `invariant` or
`project_state` cannot be promoted by any call. (A caller with the right to save can still save
such a record directly with `memory_remember`.)

Nothing in Plasma Memory makes candidates by itself.

## 5. Saving

The text is stored first. The vector follows: the service waits up to `save_wait_ms` for the
embedding server. If it is slow or gone, the record is saved all the same and is found by its
words; a later save, or the check job, fills the vector in.

A long record also gets a vector for each piece of about 400 characters, so that one sentence in
it can be found.

## 6. Searching

`memory_recall` searches one scope two ways and joins the two lists by rank:

- **by words**, with the store's full-text index;
- **by meaning**, comparing the question's vector with the stored ones. It waits `near_wait_ms`
  for the embedding server; past that the search goes by words only, and the answer says so.

Then: a replaced record goes behind the live ones; records about the same thing are ordered
newest first; of two that share most of their words the older is left out; a long record is cut
to the pieces nearest the question. Age lowers no score by default: what is outdated goes by being
replaced, not by being old.

Session history (episodes) is searched only with `include_episodes`.

## 7. The start of a session

`memory_session_brief` gives the newest records of a scope by kind (rules, state, decisions), cut
to a size in tokens. No search and no model is asked. `context_pack` gives what others know about
a task: records of the scope and entries of the page index. Stored text in a pack is made harmless
first (it can add no line and close no fence) and is marked as data, not as orders.

The **page index** (`artifact_index_put`, `artifact_search`) holds, for a note or page a caller
keeps in its own files, its path, title, tags, hash and a short summary. Never the text.

## 8. What the secret check misses

It is a net, not a proof. It refuses known token shapes, key headers, `name=value` secrets and
long mixed strings. It does **not** catch:

- a key written as 64 or fewer hex digits (commit ids and checksums look the same);
- a long token of lower-case letters and digits only;
- a password in plain words;
- a password that reads like a place to put one, such as `$NAME`, `<name>` or `{name}`, which
  is let through because notes are full of those;
- a secret split over two arguments.

Do not save secrets. If one was saved, change it: a delete and a purge do not reach copies.

## 9. The store and its backup

The file is SQLite with SQLCipher, free pages included, and OpenSSL's FIPS provider does the
page encryption ([store/README.md](../store/README.md)). The store never creates a file by itself
(`make` does), so a lost disk is not taken for a memory with no records.

With a second token set (`MEMSTORE_BACKUP_TOKEN_FILE`) the store hands out whole, encrypted
copies of its file while saves go on, and `plasma-memory-store check` proves that a copy opens and
matches. The job that asks for the copy and keeps it is yours to write. Keep the store key
somewhere else than the copies.

## 10. Session hooks

`hooks/harvest.sh` runs when a Claude Code turn ends. From the transcript it takes, for each
turn, the prompt, what the assistant wrote, and the names of the actions (tool names, file paths,
the first line of a command). Tool results are never sent. It masks what looks like a secret,
looks up the scope of the folder in your scopes file, and stores the turn as an episode. It keeps
its place in each transcript, so a run that was cut goes on where it stopped. With no scopes file,
or no line for the folder, nothing is sent. Setting `PLASMA_MEMORY_SCOPE` gives every folder
that scope, with or without a scopes file; only a `-` line still keeps a folder out.

A transcript line that cannot be read as JSON is set aside in the hook's own folder (`dlq` under
its state folder, readable by you alone). It is kept as it was, with nothing masked: read and
delete it yourself.

`hooks/session-brief.sh` puts the brief of the folder's scope into a new session.

## 11. Settings of the service

Set with `spin up --variable name=value` (see `spin.toml`).

| Setting | Default | What |
|---|---|---|
| `embed_url` | `http://127.0.0.1:11434` | the Ollama server |
| `embed_model`, `embed_dim` | `embeddinggemma`, `768` | the model and the length of its vectors |
| `query_prefix`, `doc_prefix` | EmbeddingGemma's | what the model wants before a text; a change of `doc_prefix` makes the stored vectors those of another model |
| `near_from` | `pieces` | search by meaning over whole records and pieces, or `store`: whole records only |
| `near_wait_ms`, `save_wait_ms` | `300`, `2000` | how long a search and a save wait for a vector |
| `call_wait_ms` | `10000` | how long a read of the store may take; a write gets twice that |
| `check_door` | empty | SHA-256 of the token of a job that fills in missing vectors; empty: there is no such door |
