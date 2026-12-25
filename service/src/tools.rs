// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall

//! What `tools/list` answers.

use serde_json::{Value, json};

/// The tools and what each takes; `scopes` are the names of the open ones.
pub fn list(scopes: &[&str]) -> Value {
    json!({ "tools": [
        {
            "name": "memory_remember",
            "description": "Persist a durable memory (Invariant/Decision/Gotcha/CurrentState/Component). Decisions need a rationale; Gotchas need a root_cause.",
            "inputSchema": {
                "type": "object",
                "required": ["scope", "entity_type", "text"],
                "properties": {
                    "scope": {"type":"string","enum":scopes},
                    "entity_type": {"type":"string","enum":["invariant","decision","gotcha","current_state","component","project_state"],"description":"project_state is where a paused piece of work stands; key it with subject=project:<scope>, relation=checkpoint"},
                    "text": {"type":"string"},
                    "rationale": {"type":"string"},
                    "root_cause": {"type":"string"},
                    "source": {"type":"string"},
                    "source_ref": {"type":"string"},
                    "commit_sha": {"type":"string"},
                    "repo": {"type":"string"},
                    "paths": {"type":"array","items":{"type":"string"}},
                    "confidence": {"type":"number","description":"0.0–1.0"},
                    "transformation": {"type":"string","enum":["verbatim","distilled","summarized","inferred"]},
                    "supersedes": {"type":"string"},
                    "subject": {"type":"string"},
                    "relation": {"type":"string"},
                    "entities": {"type":"array","items":{"type":"string"}},
                    "derived_from": {"type":"array","items":{"type":"string"},"description":"the episodes or sessions this was drawn from"},
                    "route": {"type":"string","enum":["add","update","delete"],"description":"what this does to what is there"}
                }
            }
        },
        {
            "name": "memory_session_brief",
            "description": "The first thing to read in a scope: what must always hold, the state of things now, then recent decisions, cut to a size in tokens. No search and no model is asked. Each line starts with its [key], for a replace or a delete.",
            "inputSchema": {
                "type": "object",
                "required": ["scope"],
                "properties": {
                    "scope": {"type":"string","enum":scopes},
                    "token_budget": {"type":"integer","description":"approx token budget; default 700, clamped to [300,1500]"}
                }
            }
        },
        {
            "name": "memory_recall",
            "description": "Retrieve relevant memories for a scope by semantic + full-text search. The date after the kind is the day the record is from. Of a record over 1600 characters you get the parts nearest to the query, ending in \" […]\"; ranking {\"record_chars\":6000} gives more of it.",
            "inputSchema": {
                "type": "object",
                "required": ["scope", "query"],
                "properties": {
                    "scope": {"type":"string","enum":scopes},
                    "query": {"type":"string"},
                    "limit": {"type":"integer","description":"default 6, max 50"},
                    "include_episodes": {"type":"boolean","description":"also search session-history episodes (default false)"},
                    "include_keys": {"type":"boolean","description":"append [key=...] to each line, needed to delete or supersede (default true; pass false to omit)"},
                    "include_history": {"type":"boolean","description":"also return replaced versions, annotated (superseded_by …) (default false)"},
                    "as_of": {"type":"integer","description":"epoch seconds: the version of each keyed fact that was live then"},
                    "ranking": {"type":"object","description":"for measuring: ranking settings. Leave out in ordinary use.",
                        "properties": {"text_weight":{"type":"number"},"knn_weight":{"type":"number"},"piece_weight":{"type":"number"},"rrf_k":{"type":"number"},"half_life_days":{"type":"number"},"decay_floor":{"type":"number"},"confidence_weight":{"type":"number"},"stopwords":{"type":"boolean"},"pool":{"type":"integer"},"depth":{"type":"integer"},"same_thing":{"type":"number"},"drop_older":{"type":"boolean"},"older_out":{"type":"number"},"far_out":{"type":"number"},"first_words":{"type":"integer"},"record_chars":{"type":"integer"},"answer_chars":{"type":"integer"}}}
                }
            }
        },
        {
            "name": "memory_ingest_episode",
            "description": "Keep one turn of a session in the lane of episodes, which an ordinary recall does not search. Meant for the harvester.",
            "inputSchema": {
                "type": "object",
                "required": ["scope", "session_id", "created_at", "text"],
                "properties": {
                    "scope": {"type":"string","enum":scopes},
                    "session_id": {"type":"string"},
                    "created_at": {"type":"integer"},
                    "text": {"type":"string"}
                }
            }
        },
        {
            "name": "memory_delete",
            "description": "Delete one memory by its key, as recall and remember print it. It is hidden from every read and can be brought back; its text stays in the store's encrypted file until a purge. Another caller's record needs a right and a reason.",
            "inputSchema": {
                "type": "object",
                "required": ["scope", "key"],
                "properties": {
                    "scope": {"type":"string","enum":scopes},
                    "key": {"type":"string","description":"exact record key, e.g. mem:garden:0123abcd4567ef89"},
                    "reason": {"type":"string","description":"why, for the audit line (kept to 200 characters; never a secret). Needed when the record is not your own."}
                }
            }
        },
        {
            "name": "memory_restore",
            "description": "Bring one deleted memory back by its key, as the delete found it. Under the rights rows: a caller brings back what it wrote itself; any other record needs a right.",
            "inputSchema": {
                "type": "object",
                "required": ["scope", "key"],
                "properties": {
                    "scope": {"type":"string","enum":scopes},
                    "key": {"type":"string","description":"exact record key, e.g. mem:garden:0123abcd4567ef89"},
                    "reason": {"type":"string","description":"why, for the audit line (kept to 200 characters; never a secret). Needed when the record is not your own."}
                }
            }
        },
        {
            "name": "memory_purge",
            "description": "Remove one deleted memory for good by its key: no way back. A live record is refused, so delete it first. Only with the purge right, and always with a reason. The one record named goes: other records with the same text, copies and backups made before keep it.",
            "inputSchema": {
                "type": "object",
                "required": ["scope", "key", "reason"],
                "properties": {
                    "scope": {"type":"string","enum":scopes},
                    "key": {"type":"string","description":"exact record key, e.g. mem:garden:0123abcd4567ef89"},
                    "reason": {"type":"string","description":"why, for the audit line (kept up to 200 characters; never the secret itself)"}
                }
            }
        },
        {
            "name": "memory_stats",
            "description": "How many records a scope holds in each lane, with the oldest and newest time. No search and no model.",
            "inputSchema": {
                "type": "object",
                "required": ["scope"],
                "properties": {
                    "scope": {"type":"string","enum":scopes}
                }
            }
        },
        {
            "name": "memory_episodes_since",
            "description": "The episodes of a scope from a time on, oldest first. No search and no model. A long reply stops at about 4 MiB and says from where to ask again.",
            "inputSchema": {
                "type": "object",
                "required": ["scope", "since"],
                "properties": {
                    "scope": {"type":"string","enum":scopes},
                    "since": {"type":"integer","description":"lower bound (inclusive) on created_at, epoch seconds (the watermark)"},
                    "limit": {"type":"integer","description":"max episodes to return (default 40, hard max 500)"},
                    "include_text": {"type":"boolean","description":"return JSON lines with each episode's text (default false)"}
                }
            }
        },
        {
            "name": "memory_nn",
            "description": "The nearest records to a text by meaning alone, with the distance: for finding what says the same already. It asks the model once.",
            "inputSchema": {
                "type": "object",
                "required": ["scope", "text"],
                "properties": {
                    "scope": {"type":"string","enum":scopes},
                    "text": {"type":"string"},
                    "k": {"type":"integer","description":"neighbours to return (default 5)"},
                    "lane": {"type":"string","enum":["curated","candidate"],"description":"curated (default) or open candidates (to see what already backs a claim)"}
                }
            }
        },
        {
            "name": "memory_distill_candidate",
            "description": "Queue a candidate: something drawn from sessions that waits, unseen by an ordinary recall, until it is promoted or closed. It keeps where it came from and the words that back it.",
            "inputSchema": {
                "type": "object",
                "required": ["scope", "entity_type", "text", "confidence", "derived_from", "route", "evidence"],
                "properties": {
                    "scope": {"type":"string","enum":scopes},
                    "entity_type": {"type":"string","enum":["invariant","decision","gotcha","current_state","component","project_state"]},
                    "text": {"type":"string"},
                    "confidence": {"type":"number","description":"0.0–1.0, how sure the one who drew it is"},
                    "derived_from": {"type":"array","items":{"type":"string"},"description":"the episodes or sessions this was drawn from"},
                    "route": {"type":"string","enum":["add","update","delete"]},
                    "evidence": {"type":"string","description":"verbatim span from the segment backing the claim"},
                    "rationale": {"type":"string"},
                    "root_cause": {"type":"string"},
                    "supersedes": {"type":"string","description":"target curated key for update/delete"},
                    "subject": {"type":"string"},
                    "relation": {"type":"string"},
                    "transformation": {"type":"string","enum":["verbatim","distilled","summarized","inferred"]},
                    "entities": {"type":"array","items":{"type":"string"}}
                }
            }
        },
        {
            "name": "memory_candidates",
            "description": "The candidates of a scope, one line of JSON each. resolution is open (the default: nothing decided), promoted, rejected, duplicate, rolled_back or all.",
            "inputSchema": {
                "type": "object",
                "required": ["scope"],
                "properties": {
                    "scope": {"type":"string","enum":scopes},
                    "resolution": {"type":"string","enum":["open","promoted","rejected","duplicate","rolled_back","all"]},
                    "limit": {"type":"integer","description":"default 100, max 500"}
                }
            }
        },
        {
            "name": "memory_promote",
            "description": "Make one open candidate a live record. A candidate of a kind only a person may set is refused, and so is one that would replace a rule. What it replaces needs a right and a reason when another caller wrote it. memory_rollback_promotion undoes it.",
            "inputSchema": {
                "type": "object",
                "required": ["scope", "key", "run_id", "gate"],
                "properties": {
                    "scope": {"type":"string","enum":scopes},
                    "key": {"type":"string"},
                    "run_id": {"type":"string","description":"[A-Za-z0-9._:-]{1,64}"},
                    "gate": {"type":"string","description":"compact gate-result audit string"},
                    "merge_derived_from": {"type":"array","items":{"type":"string"},"description":"lineage of corroborating candidates merged into this one"},
                    "reason": {"type":"string","description":"why this promotion retires an older record of another author; needed then, kept to 200 characters"}
                }
            }
        },
        {
            "name": "memory_resolve_candidate",
            "description": "Close an open candidate without promoting it, as rejected or as a duplicate. It is kept.",
            "inputSchema": {
                "type": "object",
                "required": ["scope", "key", "run_id", "resolution", "reason"],
                "properties": {
                    "scope": {"type":"string","enum":scopes},
                    "key": {"type":"string"},
                    "run_id": {"type":"string"},
                    "resolution": {"type":"string","enum":["rejected","duplicate"]},
                    "reason": {"type":"string"},
                    "duplicate_of": {"type":"string"}
                }
            }
        },
        {
            "name": "memory_rollback_promotion",
            "description": "Undo one promotion (by key) or every promotion of a run (by run_id): the record is a candidate again and what it replaced is live again. Nothing is deleted.",
            "inputSchema": {
                "type": "object",
                "required": ["scope", "reason"],
                "properties": {
                    "scope": {"type":"string","enum":scopes},
                    "key": {"type":"string"},
                    "run_id": {"type":"string"},
                    "reason": {"type":"string"}
                }
            }
        },
        {
            "name": "artifact_index_put",
            "description": "Index one note a caller wrote somewhere else: title, path, tags, hash and a summary of 300 characters or fewer. Never the text: the file is the truth and the index says where it is. The same note sent again changes nothing.",
            "inputSchema": {
                "type": "object",
                "required": ["scope", "path", "title", "hash", "summary"],
                "properties": {
                    "scope": {"type":"string","enum":scopes},
                    "path": {"type":"string","description":"repo-relative, [A-Za-z0-9._/-], ≤200"},
                    "title": {"type":"string","maxLength":120},
                    "kind": {"type":"string","enum":["note","gotcha","runbook","decision","journal","ledger","spec","adr","finding","skill-signal"]},
                    "tags": {"type":"array","items":{"type":"string"},"maxItems":8},
                    "status": {"type":"string","enum":["current","superseded"]},
                    "supersedes": {"type":"string","description":"path of the note this one replaces"},
                    "hash": {"type":"string","description":"content hash (git blob sha or sha256), 7-64 hex"},
                    "commit": {"type":"string","description":"7-40 hex"},
                    "verified": {"type":"string","description":"YYYY-MM-DD or YYYY-MM-DD@<sha>"},
                    "summary": {"type":"string","maxLength":300}
                }
            }
        },
        {
            "name": "artifact_search",
            "description": "Search the index of notes by title and summary, with filters. Each line gives where the note is; read it there.",
            "inputSchema": {
                "type": "object",
                "required": ["scope"],
                "properties": {
                    "scope": {"type":"string","enum":scopes},
                    "query": {"type":"string"},
                    "agent": {"type":"string"},
                    "exclude_agent": {"type":"string"},
                    "tags": {"type":"array","items":{"type":"string"}},
                    "kind": {"type":"string"},
                    "include_superseded": {"type":"boolean","description":"default false"},
                    "limit": {"type":"integer","description":"1..=50, default 10"}
                }
            }
        },
        {
            "name": "context_pack",
            "description": "What others know about a task, for the start of a session: memory of the scope and notes of other callers, cut to a size in tokens and marked as data, not orders. It still answers when the model cannot be asked.",
            "inputSchema": {
                "type": "object",
                "required": ["scope", "task"],
                "properties": {
                    "scope": {"type":"string","enum":scopes},
                    "task": {"type":"string","maxLength":500},
                    "budget": {"type":"integer","description":"tokens, 300 to 2000, default 1000"}
                }
            }
        },
    ]})
}
