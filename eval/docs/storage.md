# Storage

Volumes come from Piraeus (DRBD), which copies each volume to other nodes.

## Storage classes

| Class | Copies | For |
|---|---|---|
| `replicated` (default) | 3 | app data |
| `local` | 1 | caches and build workspaces you can lose |

A volume on `local` is lost with its node. A `ReadWriteOnce` volume can only be mounted by one pod,
so its Deployment needs `strategy: Recreate`; with the default rolling update the new pod waits
forever for the volume.

## Backups

Velero backs up every namespace's volumes every night at 02:00 to the Backblaze B2 bucket
`example-homelab-backups`, and keeps 14 days. The CNPG databases are also backed up by CNPG itself
to the same bucket, with their WAL streamed continuously, so a database can be restored to any
point in time in the last 14 days.

## Restoring a volume

1. Suspend the app's Flux Kustomization and scale it to 0.
2. Find the backup: `velero backup get`.
3. Restore only that namespace: `velero restore create --from-backup <backup> --include-namespaces app-00N`.
4. Resume the Kustomization.

## Snapshots are not backups

Piraeus can take volume snapshots, but they live on the same disks as the volume. They help undo a
bad migration quickly; they don't survive losing the disks. Only the B2 backups do.
