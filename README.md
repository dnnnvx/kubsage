# kubsage

An SRE colleague for the homelab: when someone sends `!debug` in an alert's thread, kubsage collects the evidence (the pod's status, its recent events, the previous container's log), and a small language model running in the cluster explains in two or three sentences what broke, the likely cause, and what to check next, citing that evidence. [kubbot](https://github.com/dnnnvx/kubbot) says *when* something breaks; kubsage says *why*, on demand rather than on every alert, so repeats during the night don't keep the model busy. It also answers questions about the homelab's documentation (`!ask`).

Everything stays inside the cluster: the model runs on llama-server next to it, and no alert, log or question leaves the network.

It's also a learning project, so the docs explain why each piece is the way it is, not only what it does.

## Run it locally

You need Rust (the version in `rust-toolchain.toml`), a running llama-server, and a kubeconfig context for the cluster.

```sh
scripts/fetch-models.sh   # the embedding model for docs search, into models/
kubectl --context homelab -n llama-cpp port-forward svc/llama-cpp 8080:8080
```

In another terminal:

```sh
KUBSAGE_LLAMA_URL=http://localhost:8080 KUBSAGE_DOCS=eval KUBSAGE_POTION=models/potion-base-8M \
  KUBSAGE_LISTEN=127.0.0.1:8090 KUBSAGE_KUBE_CONTEXT=homelab cargo run --release
curl -N localhost:8090/ask -H 'content-type: application/json' -d '{"question":"How do I roll back a release?"}'
```

`eval/docs` is an invented homelab, so its answers are about that, not about your cluster. In the cluster, kubsage reads the real docs (see [Deployment](docs/deployment.md)).

## Docs

[`docs/`](docs/README.md), also published at [docs.marcods.dev/kubsage](https://docs.marcods.dev/kubsage).

Licensed under Apache-2.0.
