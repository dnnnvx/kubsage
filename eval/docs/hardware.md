# Hardware

node-1 to node-3 are fanless mini PCs with 32 GB of RAM and one 1 TB NVMe each. node-4 is an older
desktop with 64 GB of RAM, kept for CI builds because it has the most memory.

## Power

node-1 and node-2 are on the UPS. node-3 and node-4 are not, so a power cut stops them at once.

node-1 to node-3 power on by themselves when the power comes back (BIOS: "Restore on AC power
loss: Power on"). node-4's BIOS has no such setting: after a power cut it stays off until someone
presses its power button. Until then, CI builds wait in the queue.

## node-3's network card

node-3's built-in network card (a Realtek chip) dropped its link several times a day when the node
was busy, and the node went `NotReady` for a minute each time. Updating Talos didn't help.

node-3 now uses a USB 2.5 GbE adapter, and the built-in card is turned off in the BIOS so Talos
doesn't pick it up again. We never confirmed whether the chip or its driver was at fault.

## Disks

Each NVMe holds Talos and the Piraeus storage pool. A failing disk shows up first as I/O errors in
`talosctl dmesg -n <node>`; replace it and let Piraeus rebuild the replicas (see the storage page).
