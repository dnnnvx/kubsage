# Debugging

Symptoms, their causes and fixes. kubsage logs to stderr: `kubectl -n kubsage logs deploy/kubsage -c kubsage`.

## Reading the log

| Line | Meaning |
|---|---|
| `request endpoint=ask outcome=done ms=24000` | one request, how it ended, and how long it took from the caller's side |
| `work endpoint=diagnose prepare_ms=3000 model_ms=28600 prompt_tokens=... answer_tokens=... cut_off=false` | where the time went: collecting or searching, then the model; `cut_off=true` means the answer hit the 300-token limit |
| `backend error: ...` | the real cause behind a `failed: unavailable` event |
| `docs loaded revision=...` | new docs were indexed |
| `docs not loaded: ...` | the docs couldn't be read; logged once per distinct error |

Questions, evidence and answers are never logged (see [Security](security.md#logs)).

## `/ask` fails with `unavailable`, log says `docs not loaded yet`

The sidecar hasn't published the docs. Check its log: `kubectl -n kubsage logs deploy/kubsage -c artifluxync`. It should show `kubsage/infra: published main@sha1:...`. A repeated `sync failed` names the cause: usually the network policy between the pod and source-controller (both sides need a rule), or the `GitRepository` not being ready (`kubectl -n kubsage get gitrepository infra`).

## Every request fails with `unavailable`, log says connection refused or timed out

llama-server isn't answering: `kubectl -n llama-cpp get pods`. If it runs, check that its network policy admits kubsage on port 8080; a missing rule looks like a timeout, not a refusal.

## Diagnoses fail with `unavailable`, log mentions `403` or `Forbidden`

The ServiceAccount lacks a permission the code uses. Compare `src/collect.rs` with the ClusterRole in the infra repo's `apps/kubsage/rbac.yaml`, and test with `kubectl auth can-i get pods/log --as=system:serviceaccount:kubsage:kubsage -A`.

## Requests fail with `timeout`

The three-minute deadline passed, usually because the queue was long and the model slow. `model_ms` in the `work` lines shows how long answers take; a few queued diagnoses at 30 seconds each fill the deadline.

## `503 busy`

Eight requests are already waiting. That's backpressure working as intended: retry later. If it happens often, the model is too slow for the alert volume.

## Flux reports `dry-run failed: admission webhook ... denied the request`

Kyverno refuses any workload whose `registry.local.casasulgorgo.net` image isn't signed by the CI, and it checks the pod template inside a Deployment, not only pods. Flux dry-runs the whole Kustomization before applying it, so this one refusal blocks every resource in `app-kubsage` (only the namespace gets through, in an earlier stage): there's no pod to look at, the cause is in the Kustomization's status (`flux get kustomization app-kubsage`).

The usual case is the very first deploy, while the image entry still holds its placeholder digest. The CI Trigger is part of the same Kustomization, so it isn't applied either, and a push builds nothing: the first deploy has to leave the Deployment out until a signed build exists (see [Deployment](deployment.md#first-deploy)).
