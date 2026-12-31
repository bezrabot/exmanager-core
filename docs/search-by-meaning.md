# Search in one person's vault

Call MCP `search` with `{"text":"words or a question"}`. Exact title and
source matches keep their old behavior, including for visible shared
matters. GrepMesh searches the person's private Markdown for the literal
phrase, ignoring case. Exact results come first. The optional meaning worker
ranks titles and Markdown notes from the same person's **private** matters.
`meaning_matches` lists the IDs added as suggestions, not confirmed answers.
Use `read_matter` on an ID before relying on a suggestion. The worker does
not index shared matters, finds, raw messages, recordings, or undo history.

Until the vault's workers are deployed, MCP matches titles and sources
without worker warnings and reports both engines as \`disabled\`. A regular
file named \`.memory-search\` in the vault enables both engines. Once enabled,
MCP runs both concurrently without holding the data lock through inference. It gives the meaning worker 1.8 seconds and GrepMesh about one
second after loading the vault. On a timeout, stop, or bad reply it keeps
exact matches and reports `meaning_search: "unavailable"` with a warning.
If GrepMesh is unavailable it reports that separately and preserves the
title/source matches. An empty query does not call either worker.
MCP supplies the views; it never exposes engine snippets, paths, or output
for an ID or path outside the authenticated user's authorized snapshot.

## Run locally

Use an already-open vault and run these workers as that vault's authorized
account. Keep the vault and sockets inaccessible to other accounts. Both
socket paths must fit the Linux Unix socket limit (less than 108 bytes).
Only the trusted MCP service and the corresponding search workers should
be able to reach them. Do not mount anyone else's vault into a worker.

1. Run GrepMesh **v0.2.35**, with `root` and the named root `matters` both
   set to the absolute path of this vault's `matters/`, `peers: []`, and
   OCR disabled. Use a private network namespace or pod for each vault.
   Within it bind GrepMesh to `127.0.0.1:9419`; do not publish that TCP
   port. Put `HOME`, the XDG directories and `TMPDIR` inside the vault
   as in the [private folder trial](private-folder-trial.md). Expose it
   to MCP only through the vault socket, from inside that namespace:
   `socat UNIX-LISTEN:/absolute/vault/g.sock,mode=0600,fork TCP:127.0.0.1:9419`.
   After stopping the proxy, remove a stale `g.sock` before restarting it.
2. Install `deploy/meaning-search/requirements.txt` in a Python virtual
   environment and fetch the model artifacts before opening private data:

   ```sh
   # Use a public model directory outside the data root.
   mkdir -p "$MODEL_DIR"
   base=https://huggingface.co/Xenova/multilingual-e5-small/resolve/761b726dd34fb83930e26aab4e9ac3899aa1fa78
   curl -fL "$base/onnx/model_quantized.onnx" -o "$MODEL_DIR/model.onnx"
   curl -fL "$base/tokenizer.json" -o "$MODEL_DIR/tokenizer.json"
   ```

   Run the worker in the foreground under your vault supervisor:
   `python deploy/meaning-search/worker.py /absolute/vault "$MODEL_DIR"`.
   It only listens on `m.sock`, uses local CPU inference and does not
   download, transmit or log text. The first call can warm the index even
   if its answer times out. Further searches reuse unchanged vectors; a
   hit always comes from the current authorized snapshot. Title and notes
   are capped at the first 256 model tokens per matter, and the worker
   refuses requests above 4 MiB. No large-vault latency claim is made.

3. Once both workers are ready, create the empty marker in this vault:
   \`touch /absolute/vault/.memory-search\`. Leave it in place during a
   temporary outage so failures still show up as warnings. To undo
   enablement, remove the marker and then stop the workers; title and
   source search continues without worker warnings.

If only the meaning worker stops while the marker remains, GrepMesh exact
search continues with a warning. Remove
`.meaning-index.npz` and `.meaning-index.tmp` **with the worker stopped**
to discard its derived data. The index is atomically replaced inside the
vault and is rebuilt on demand from the live records. Marking a matter
shared or editing its text drops old vectors on the next search; there are
no search-cache copies in the common folders or undo history. Stop the
workers before closing a vault.

## Invented 30-question trial

The [fixture](../crates/mcp/tests/two_people/memory.tsv) gives one known
matter ID per query. There are ten literal queries whose phrases only occur
in Markdown notes, and twenty English, Russian, or cross-language
paraphrases. The trial reads the first and first five results of actual
MCP calls. It warms the engines, runs all 30 queries, then stops the
meaning process and repeats them. Each stopped answer must warn about the
missing worker, and the ten literal hits must still come from GrepMesh.

On Linux, point `GREPMESH_BIN` at the public v0.2.35 release,
`MEANING_PYTHON` at the virtual environment's Python, and `MEANING_MODEL`
at the model directory above. With `socat` and `ip` installed:

```sh
unshare -Urn sh -c 'ip link set lo up && cargo test -p exmanager-mcp --test two_people score_thirty_questions -- --ignored --nocapture'
```

These are invented records. The separate design measurement on real
questions is not part of this trial and must not go into the repository.

### Recorded on 31 December 2026

Server 100, CPU only, quantized multilingual-e5-small, public GrepMesh
v0.2.35, 30 invented Markdown records in a temporary vault. Latencies are
warm end-to-end MCP calls on loopback; the test does not measure a large
vault or an encrypted mount.

| Run | Correct first | Correct in first five | Median | p95 | Max |
| --- | ---: | ---: | ---: | ---: | ---: |
| Meaning + exact | 25/30 | 28/30 | 74 ms | 84 ms | 99 ms |
| Meaning process stopped, exact only | 10/30 | 10/30 | 72 ms | 81 ms | 83 ms |

With the worker stopped, all 30 requests returned a warning and all ten
literal GrepMesh hits remained first. Among the 20 paraphrases with meaning
enabled, 15 were first and 18 were in the first five. Cases 16 and 21 did
not make the first five; cases 26, 27 and 29 did, but were not first.
