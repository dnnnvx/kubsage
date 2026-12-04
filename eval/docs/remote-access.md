# Remote access

Away from home, use Tailscale. node-1 runs the Tailscale subnet router and advertises the home
network `10.20.0.0/24` to the tailnet, so a laptop or phone on Tailscale reaches the cluster as if it
were at home.

## What works over Tailscale

- `kubectl` and `talosctl`, using the node IPs as usual.
- Everything on the `internal` Gateway: `hubble.lan.example.com`, `grafana.lan.example.com` and
  the other `*.lan.example.com` pages. Tailscale's DNS settings forward `lan.example.com` to the home
  DNS server, so the names resolve.

## Who can connect

The tailnet's access rules allow only the admin's own devices to reach `10.20.0.0/24`. A new device
must be approved in the Tailscale admin console before it can connect.

## If node-1 is down

The subnet router lives only on node-1, so with node-1 down nothing at home is reachable remotely.
The public apps keep working, because they go through the Cloudflare Tunnel, not through Tailscale.
