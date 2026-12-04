# Secrets

Secrets are stored in Git as SealedSecrets: encrypted with the public key of the Sealed Secrets
controller in `kube-system`, which is the only thing that can decrypt them.

## Adding or changing a secret

1. Write a normal Secret to a file outside the repository.
2. Seal it: `kubeseal --format yaml < secret.yaml > apps/app-00N/sealed-secret.yaml`.
3. Delete the plain file and commit the sealed one.

You can't edit one value inside a SealedSecret: to change a token, seal the whole Secret again with
the new value and replace the file.

## The controller's key

The controller makes a new sealing key every 30 days and keeps the old ones, so old SealedSecrets
still decrypt. If the cluster is rebuilt without these keys, no SealedSecret in Git can be decrypted
any more. A copy of the keys is kept in the password manager, entry "sealed-secrets keys"; restore
it before installing the controller on a new cluster.
