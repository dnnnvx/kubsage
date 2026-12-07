# Architecture

How an alert becomes an explanation, which steps are plain code and which are the model, and why the line is drawn there.

## The idea in one paragraph

A language model is good at reading text it has never seen and putting it into words; it's bad at knowing facts it wasn't given, and a small one is easily confused. So kubsage never asks the model "what's wrong with my cluster?". Code finds the facts (the evidence), cuts them to what matters, removes secrets, and hands the model a short numbered list; the model's only job is to explain that list. The same split applies to docs questions: code finds the three most relevant doc sections, the model answers from them. This pattern, retrieving facts first and generating from them, is called **retrieval-augmented generation** (RAG).

## From an alert to an answer

```mermaid
flowchart LR
  A[kubbot: !debug on an alert] -->|POST /diagnose| Q[queue]
  Q --> C[collect: pod, events, previous log]
  C --> E[evidence: trim, redact, notes]
  E --> P[prompt: numbered blocks]
  P --> L[llama-server]
  L --> S[sanitize, check citations]
  S -->|NDJSON events| A
```

1. **The problem** arrives from kubbot as typed fields, not text: for a container, its namespace, pod, container and waiting reason (`src/diagnosis.rs`, `Problem`). Kyverno, Cilium and Flux problems carry their message.
2. **Collect** (`src/collect.rs`) reads the pod, its events and the log of the previous container from the Kubernetes API. The previous container's log is the one that matters: in a crash loop, the current container has only just started.
3. **Evidence** (`src/evidence.rs`) keeps only what helps: the container's state and last exit (code, reason, how long ago), its probes, limits and requests, the five newest events that aren't routine (`Scheduled`, `Pulled`, `Started`… say nothing), and the end of the log within a 2,000-character budget. Secrets are removed before anything is cut (see [Security](security.md#redaction)).
4. **Notes** (`src/diagnosis.rs`, `notes`) add facts the model would otherwise have to know or work out, such as "exit code 137 means the process was killed with SIGKILL". The rule for adding one is below.
5. **The prompt** (`src/prompt.rs`) puts each piece of evidence in a numbered `<evidence id="n">` block and asks for two or three sentences citing them as `[1]`, `[2]`.
6. **The model** (llama-server, a 4-bit quantized Qwen model) answers at temperature 0, so the same evidence always gives the same answer.
7. **The answer is checked in code** before it's returned: citations to evidence that doesn't exist are dropped, the length is capped, and anything that could render as a link, image, mention or HTML is neutralised (see [Security](security.md#the-answer-is-untrusted-too)).

## Code notes, and the rule that keeps them honest

Notes are the most effective lever on a small model (see [Evaluation](evaluation.md)), which makes them tempting: every wrong answer could be "fixed" with one more note. That would turn kubsage into a pile of hand-written rules, and the model would add nothing.

So a note may only state **a general Kubernetes fact, or a comparison between two typed fields**: "137 is SIGKILL", "the probe's port isn't one of the container's ports", "a 1 s liveness timeout with ≤ 250m CPU". Never anything about a specific app, error message or incident. Reading the log lines it has never seen is the model's job; if a problem needs a note of its own, the model is too small, and that's a finding, not something to patch.

## Docs questions

`/ask` searches the docs and answers from the best three sections.

- **Chunks**: each page is split at its `#`, `##` and `###` headings into sections of up to 250 words (`src/chunk.rs`), each named by its headings (`Storage > Backups`), so a source can be cited precisely.
- **Two searches, merged**: a keyword search (SQLite FTS5, good at exact names, flags and paths) and a semantic search (a small embedding model, Potion, good at paraphrases that share no words with the docs). They fail on different questions, so their rankings are merged with **reciprocal rank fusion** (RRF): a section ranked high by either, or fairly high by both, wins (`src/fusion.rs`). Rejected: a large embedding model, which would need far more memory for little gain on a few dozen pages.
- **Fitting the context**: the question and sources must fit the model's 4,096-token window with room for a 300-token answer; sources that don't fit are dropped, lowest rank first (`src/llm.rs`).
- **Fresh docs**: in the cluster, a sidecar publishes the infra repo's `docs/` and a `.revision` file. kubsage checks `.revision` every 30 seconds and rebuilds the index when it changes (`src/docs.rs`). A question in progress keeps the revision it started with, because search results are positions in one revision's list of sections: mixing two revisions would cite the wrong sections without any error.

## One request at a time

llama-server answers one request at a time on the cluster's CPUs, and an answer takes tens of seconds. So kubsage has one worker and a queue of eight (`src/service.rs`):

- **Full queue**: a ninth request is refused at once with `503 busy`, instead of waiting for minutes. Refusing early is called **backpressure**: the caller learns the system is overloaded while it can still do something about it.
- **Deadline**: each request has three minutes from the moment it's queued. The model's HTTP timeout is whatever is left, so a request nobody waits for doesn't keep llama-server busy.
- **Abandoned requests**: if the caller disconnects while queued, the worker skips the job.
- **Progress**: the caller gets events as the work advances ("queued", "reading the previous logs", "asking the model"), so a 30-second answer doesn't look stuck. See [API](api.md).

The answer itself isn't streamed token by token: it has to be complete before it can be checked and sanitised.

Blocking work (the search, the HTTP call to the model) runs on tokio's blocking thread pool, so the HTTP server keeps answering health checks while the model thinks.
