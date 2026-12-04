# Overview

The example homelab is a four-node Kubernetes cluster running Talos Linux. Everything in it is
declared in the Git repository `git.example.com/homelab/cluster` and applied by Flux: nobody runs
`kubectl apply` by hand.

## Nodes

| Node | Role |
|---|---|
| node-1 | control plane, Tailscale subnet router |
| node-2 | control plane |
| node-3 | control plane |
| node-4 | worker, runs the CI builds |

## Apps

| App | What it is | Data |
|---|---|---|
| app-001 | recipe manager | CNPG Postgres cluster `app-001-db` |
| app-002 | book tracker | one `replicated` volume |
| app-003 | bird sound recorder | one `replicated` volume for recordings |
| app-004 | identity provider (OIDC) for the other apps | CNPG Postgres cluster `app-004-db` |
| app-005 | public website | none |

Each app has its own namespace and its own Flux Kustomization, also called `app-00N`.

## How changes reach the cluster

Commit to `main`. Flux checks the repository every 10 minutes and applies what changed. To skip the
wait, run `flux reconcile kustomization app-00N --with-source`.

Flux also undoes manual changes: if someone edits a Deployment with `kubectl edit` or
`kubectl set image`, Flux puts it back to what Git says at the next reconcile. Fix things in Git.

## Pausing an app

To stop Flux from touching an app while you work on it, run `flux suspend kustomization app-00N`.
Its pods keep running. Run `flux resume kustomization app-00N` when you're done, or Flux stays
paused for that app forever. To stop the pods as well, scale the Deployment to 0 after suspending.
