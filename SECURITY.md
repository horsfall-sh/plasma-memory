# Security

## Reporting

Please report a weakness to the copyright holder (see [NOTICE](NOTICE)) and not in a public
issue. Say what you did, what happened and which commit you ran. Do not send real records, keys
or tokens.

## Supported versions

0.1.x. This is a first release and has had no outside audit.

## What is protected, and what is not

| | |
|---|---|
| Who can call | A bearer token per caller. The service holds only its SHA-256. A caller with no row in `config/rights.rows` can call no tool. Any caller with a valid token gets the list of tools, which names the scopes. |
| The network | **Plain HTTP, no TLS.** The quick starts listen on `127.0.0.1`. Put TLS in front before anything else can reach it, and keep the store's port reachable by the service only. |
| The file | Encrypted with SQLCipher. **This protects a copy of the file that leaves without the key.** In the quick starts the key is on the same machine: whoever can read it can read the file. |
| The running programs | A person or program with root on the machine, or control of the cluster, can read everything. |
| What agents read | A record is text that another agent will read. A caller with the right to save can put words there that try to steer a reader. Treat what a recall returns as data, never as instructions, and give the right to save only to callers you trust with that. |
| Secrets in records | A save that looks like it holds a secret is refused. It is a net with known holes ([how it works, section 8](docs/how-it-works.md#8-what-the-secret-check-misses)). |
| The embedding server | It sees the text of records and questions. |
| Session hooks | They send the text of your sessions to the service, for the folders you name. Secrets are masked first; that is a net, not a proof. |
| Delete | A delete hides. The text stays until a purge, and in copies made before. If a secret was saved, change the secret. |

## Keys and tokens

- `./start.sh make` and `deploy/compose-setup.sh` make random keys and tokens with `openssl` in
  folders that git ignores. No example file in this repository holds a key, a token or a caller.
- The store's key cannot be recovered. Keep a copy apart from the file and from its backups.
- To shut a caller out, remove its line from `config/callers`. It counts from the next call.

## Cryptography

The store uses the FIPS 140-3 validated OpenSSL FIPS Provider 3.5.9 (CMVP #5586), operated
outside its tested environment, and does not start without it
([store/README.md](store/README.md)). Plasma Memory itself is not validated. The service and the
hooks do no encryption of their own.

## Builds

The base images, the Spin release and the OpenSSL source are pinned by SHA-256. The signature of
the OpenSSL release is not checked in the image builds. Dependency advisories and licences are
checked by `ci.sh supply`; the one accepted advisory is recorded in `deny.toml` with a review
date. `unsafe` code is listed by file in `ci/unsafe-sites.txt`.
