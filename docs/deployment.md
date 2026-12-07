# Deployment

How kubsage is configured, built into an image, and run in the cluster. The manifests live in the infra repo, in `apps/kubsage/`.

## Configuration

Everything comes from environment variables, checked at startup: a wrong value stops the process immediately, not on the first alert.

| Variable | Default | Meaning |
|---|---|---|
| `KUBSAGE_LLAMA_URL` | required | llama-server's base URL |
| `KUBSAGE_DOCS` | required | folder containing `docs/*.md`, and `.revision` when a sidecar publishes it; reloaded when `.revision` changes |
| `KUBSAGE_SEARCH` | `hybrid` | `keyword`, `semantic` or `hybrid` |
| `KUBSAGE_POTION` | set in the image | the embedding model's folder, needed unless `keyword` |
| `KUBSAGE_LISTEN` | `0.0.0.0:8080` | address to listen on |
| `KUBSAGE_KUBE_CONTEXT` | none | kubeconfig context, for runs outside the cluster; inside, the pod's ServiceAccount is used |

The docs folder may be empty at startup (the sidecar fills it a few seconds later); the model folder may not, because a missing model is a configuration mistake, not a timing issue.

## The image

`flake.nix` builds it with Nix, no Dockerfile:

- **crane** compiles the Rust code, with the dependencies in their own derivation so a source change doesn't rebuild them. Only the `kubsage` binary goes in the image; the eval and dev tools stay out.
- **nix2container** turns the result into an OCI image with one layer per store path, so an update only ships the layers that changed.
- **The embedding model** is fetched from Hugging Face at a pinned commit and checked against its SHA-256. A fetch with a known hash is a *fixed-output derivation*: Nix allows it network access precisely because the result is known in advance. Bumping the model means changing the hash, otherwise Nix keeps serving the old file.
- It runs as user 65532, not root, and carries a commit-timestamp label the release pipeline uses to never move a tag back to an older build.

The homelab CI builds it on every push to `main`, scans it, signs it, and Flux deploys the new digest. The infra repo's `docs/cicd.md` describes that pipeline.

## In the cluster

One pod with two containers, in the `kubsage` namespace (PodSecurity `restricted`):

- **kubsage**, read-only root filesystem, with `/tmp` for SQLite's temporary files.
- **artifluxync**, a sidecar that mirrors the infra repo's `docs/` from Flux into a shared `emptyDir`: kubsage reads `/docs/infra`. See [artifluxync](https://github.com/dnnnvx/artifluxync).

One replica, because there's one worker and an in-memory queue: a second replica would only split the queue in two, and llama-server answers one request at a time anyway.

The ServiceAccount's permissions and the network policy are described in [Security](security.md).

## First deploy

The first deploy is a chicken-and-egg problem. Kyverno admits only images the CI signed, so the Deployment can't be applied before the first build; but the CI Trigger that starts builds lives in the same Flux Kustomization, which can't be applied while the Deployment is refused. So it takes three steps:

1. Apply `apps/kubsage` without `deployment.yaml` (commented out in its `kustomization.yaml`). The Trigger, image automation, RBAC and policies get created.
2. Wait until the Trigger exists (`kubectl -n tekton-ci get trigger kubsage`), then push to this repo. A push before that reaches the EventListener with no Trigger to match it and is dropped: GitHub shows the delivery as failed, and you redeliver it from the repo's webhook settings. The CI builds, signs and tags the image, and Flux's image automation commits the real digest into `apps/kubsage/kustomization.yaml`.
3. Put `deployment.yaml` back. Kyverno now finds a signature for the digest.

## Check a deployment

1. The pod is ready: `kubectl -n kubsage get pods`.
2. The docs arrived: `kubectl -n kubsage logs deploy/kubsage -c kubsage` shows `docs loaded revision=main@sha1:...`.
3. A real answer, through a port-forward (the network policy admits only kubbot, but a port-forward enters through the kubelet):

```sh
kubectl -n kubsage port-forward deploy/kubsage 8090:8080
curl -N localhost:8090/ask -H 'content-type: application/json' -d '{"question":"How do I add a new app to CI?"}'
```

To roll back, revert the image update commit in the infra repo: Flux puts back whatever git says.
