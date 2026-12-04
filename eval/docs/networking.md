# Networking

Cilium is the network plugin. It also provides the load-balancer IPs (pool `10.20.0.10` to
`10.20.0.30`) and the Gateway API.

## Network policies

Every namespace denies all traffic by default. A new namespace needs a `CiliumNetworkPolicy` that
allows DNS to kube-dns and only the other traffic it needs. A pod that can't resolve names right
after deployment is almost always missing that policy.

## Gateways

There are two Gateways:

- `public` (`10.20.0.10`) serves `*.example.com`. Nothing reaches it from the internet directly: a
  Cloudflare Tunnel (`cloudflared` in the `cloudflared` namespace) forwards the public hostnames to it.
- `internal` (`10.20.0.11`) serves `*.lan.example.com`, for the home network only. The Hubble UI,
  the Grafana dashboards and the registry UI are here.

## Publishing an app on the internet

1. Add an HTTPRoute for the app on the `public` Gateway, with its `*.example.com` hostname.
2. Add the hostname to the tunnel's ingress list in `infrastructure/cloudflared/config.yaml`.

Both are needed: without the tunnel entry Cloudflare answers 404. Never put a `*.lan.example.com`
hostname in the tunnel config: those are meant to stay off the internet.
