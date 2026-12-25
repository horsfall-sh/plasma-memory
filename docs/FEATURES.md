# What plasma-memory does

## How to read this

One row per feature. IMPLEMENTED names at least one test, PARTIAL names a path and the gap,
PLANNED names where it is described. `tools/features/check.py` fails when a named file or test
is not there. It shows that the evidence exists, not that it covers the row.

## Store

| Feature | Status | Evidence | Notes |
|---|---|---|---|
| The file is encrypted, free pages too | IMPLEMENTED | `store/src/file.rs::nothing_readable_reaches_the_disk` `store/src/file.rs::a_changed_page_is_refused` | SQLCipher |
| No start without the FIPS validated OpenSSL provider | IMPLEMENTED | `store/tests/start_check.rs::an_empty_config_is_refused` `store/tests/start_check.rs::with_the_provider_in_force_it_says_so_in_one_line_and_goes_on` | operated outside its tested environment; the second test needs the provider and fails, never skips, without it |
| Only listed statements run | IMPLEMENTED | `store/src/allow.rs::anything_else_is_refused` | |
| A token on every call but health | IMPLEMENTED | `store/src/server.rs::the_token_and_nothing_near_it` | |
| A whole, sealed copy while saves go on | IMPLEMENTED | `store/src/backup.rs::a_copy_is_whole_sealed_and_good` | |
| A purged record leaves no readable byte | IMPLEMENTED | `store/src/file.rs::a_rewrite_leaves_nothing_of_a_hidden_record_in_any_page` | |

## Memory tools

| Feature | Status | Evidence | Notes |
|---|---|---|---|
| Save, and replace by key | IMPLEMENTED | `service/src/sqlstore.rs::a_keyed_save_keeps_what_it_replaces` | |
| Recall by words | IMPLEMENTED | `service/src/sqlstore.rs::the_question_reaches_the_engine_as_words_only` | |
| Delete hides and can be undone | IMPLEMENTED | `service/src/sqlstore.rs::a_delete_hides_and_never_removes` `service/src/guard.rs::a_record_comes_back_for_thirty_days` | the text stays in the encrypted file until a purge |
| Context pack and session brief | IMPLEMENTED | `service/src/pack.rs::a_pack_keeps_its_budget_and_closes_its_fence` `service/src/brief.rs::the_brief_ends_at_the_first_record_that_does_not_fit` | |
| Index of pages and files | IMPLEMENTED | `service/src/artifacts.rs::a_page_in_order_is_taken` | |

## Rights and guard

| Feature | Status | Evidence | Notes |
|---|---|---|---|
| A caller with no row does nothing | IMPLEMENTED | `service/src/guard.rs::a_caller_with_no_row_is_refused_every_tool_before_it_runs` | |
| Each caller changes its own records only | IMPLEMENTED | `service/src/rights.rs::every_listed_agent_reads_and_writes_only_its_own` | |
| Saves that hold a secret are refused | IMPLEMENTED | `service/src/secretscan.rs::a_save_is_refused_for_a_value_and_not_for_a_word_or_a_count` `service/src/tripwire.rs::every_kind_is_refused_and_named` | a net, not a proof |
| No call promotes a candidate into an always-applying rule | IMPLEMENTED | `service/src/sqlstore.rs::what_is_not_promoted_stays_out_of_search` | a caller with the right to save can still save such a rule directly |

## Search by meaning

| Feature | Status | Evidence | Notes |
|---|---|---|---|
| Recall by meaning, with vectors | IMPLEMENTED | `service/src/sqlstore.rs::a_fact_is_found_by_meaning_in_its_lane_only` | the vectors come from an embedding server you run |
| Long facts are found by their nearest piece | IMPLEMENTED | `service/src/pieces.rs::a_long_fact_is_found_by_its_nearest_piece` | |
| A vector of an older text is never used | IMPLEMENTED | `service/src/sqlstore.rs::a_vector_of_an_older_text_is_not_written_over_the_new_one` | |

## Deploy

| Feature | Status | Evidence | Notes |
|---|---|---|---|
| The store image installs the module at each start | IMPLEMENTED | `store/tests/start_script.rs::the_install_runs_on_the_module_with_no_configuration_and_the_store_gets_the_new_one` | |
| Container images and a compose quick start | PARTIAL | `deploy/compose.yaml` | not exercised by a test |
| Plain Kubernetes example with network rules | PARTIAL | `deploy/kubernetes/plasma-memory.yaml` | an example, not exercised by a test |

## Session hooks

| Feature | Status | Evidence | Notes |
|---|---|---|---|
| Every turn of a Claude Code session is stored whole | IMPLEMENTED | `hooks/test-harvest-lossless.sh::no clipping` `hooks/test-harvest-lossless.sh::every turn and helper of the transcript is stored, whole` | tool results are never sent |
| What looks like a secret is masked before it is sent | IMPLEMENTED | `hooks/test-harvest-lossless.sh::token and PEM key redacted in every part` | a net, not a proof |
| A folder you keep out is never sent | IMPLEMENTED | `hooks/test-harvest-lossless.sh::a never-stored line wins over a line before it` | with no scopes file nothing is sent |
| A short brief at session start | IMPLEMENTED | `hooks/test-session-hooks.sh::the brief of the folder's scope` | |
| One command installs the hooks, and keeps yours | IMPLEMENTED | `hooks/test-session-hooks.sh::a second run changes nothing` | |
