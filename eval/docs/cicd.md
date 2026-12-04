# CI/CD

Builds run on Forgejo Actions at `git.example.com`. The runner runs in the `ci` namespace on node-4.

## From a push to the cluster

1. A push to `main` runs the repository's `.forgejo/workflows/build.yaml`.
2. It builds the image and pushes `registry.example.com/<app>:<commit sha>`.
3. Flux's image automation sees the new tag, commits it to `apps/<app>/kustomization.yaml` in the
   cluster repository, and Flux deploys it.

## Adding a new app to CI

1. Copy `.forgejo/workflows/build.yaml` from an existing app's repository.
2. In the cluster repository, add an `ImageRepository` and an `ImagePolicy` for the image in
   `apps/<app>/`, and the `# {"$imagepolicy": "flux-system:<app>"}` marker on the image line.
3. Give the repository the runner label `node-4` in Forgejo's settings.

## Rolling back a release

Revert the image automation's commit in the cluster repository and push. Don't use
`kubectl set image` or `kubectl rollout undo`: Flux puts the new image back at the next reconcile.
Image automation picks a newer tag again only when a newer one is pushed.

## Builds running out of memory

Each build job gets 4 GiB of memory. A build killed with exit code 137 hit that limit: raise
`resources.limits.memory` in `infrastructure/ci/runner.yaml`, up to 16 GiB.
