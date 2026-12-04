# API

The HTTP endpoints, what they accept, and the stream of events they answer with. The server is `src/server.rs`; the queue behind it is `src/service.rs`.

## Endpoints

| Method and path | Body | Answer |
|---|---|---|
| `POST /diagnose` | a problem, as JSON (below) | NDJSON event stream |
| `POST /ask` | `{"question": "..."}`, at most 500 characters | NDJSON event stream |
| `GET /healthz` | none | `ok` |

There's no authentication: the network policy lets only kubbot reach kubsage (see [Security](security.md#network)).

`/healthz` doesn't check llama-server or the docs on purpose. It answers the question the kubelet asks ("should this container be restarted?"), and restarting kubsage would bring neither back.

## Problems

The `kind` field picks the problem; the other fields are its typed details.

```json
{"kind": "container", "namespace": "app", "pod": "app-7c9d5f6b8-x2k4p", "container": "app", "reason": "CrashLoopBackOff"}
```

| `kind` | Fields |
|---|---|
| `container` | `namespace`, `pod`, `container`, `reason` |
| `policy-report` | `namespace`, `policy`, `rule`, `resource`, `message` |
| `cilium-policy` | `namespace` (absent for a clusterwide policy), `name`, `message` |
| `flux-kustomization` | `namespace`, `name`, `message` |

Names must be valid Kubernetes names (lowercase letters, digits, `-`, `.`): they end up in an API field selector, where a `,` or `=` would let the caller add selectors of their own.

## The event stream

The answer is **NDJSON** (newline-delimited JSON, `application/x-ndjson`): one JSON object per line, sent as soon as it happens, so a client can show progress while it waits. Read it with `curl -N` (no buffering).

```json
{"event":"queued","position":1}
{"event":"step","step":"inspecting the pod and its events"}
{"event":"step","step":"reading the previous logs"}
{"event":"step","step":"asking the model"}
{"event":"done","text":"The container is killed for memory [1] ..."}
```

| Event | Meaning |
|---|---|
| `queued` | accepted; `position` 1 means next in line |
| `step` | work started on a step: `inspecting the pod and its events`, `reading the previous logs`, `searching the docs`, `asking the model` |
| `done` | the final answer, plain text with `[n]` citations (docs answers end with their sources) |
| `failed` | `reason` is `timeout` (the 3-minute deadline passed) or `unavailable` (the cluster API, llama-server or the docs couldn't be reached) |

The stream always ends with `done` or `failed`. The reasons are fixed words on purpose: error details stay in kubsage's log, where they can't leak anything to a chat room.

## Errors before the stream

| Status | When |
|---|---|
| `400` | malformed JSON, unknown fields, an empty or too long question, an invalid name |
| `413` | a body over 4 KiB |
| `503` `{"error":"busy"}` | the queue of eight is full: retry later |
