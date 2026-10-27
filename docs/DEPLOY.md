# Deployment (Entropy's gateway, us-west-1)

```
client ──TLS──▶ WAN :443 ──forward──▶ Traefik websecure (10.200.20.1:18443)
                                       │  existing wildcard certificates (DNS-01)
                                       ▼
                         entropy-speedtestd 127.0.0.1:17580 (uid 2998)
```

- **Names.** Both are DNS-only (`deploy/opentofu`, state key
  `speedtest/gateway.tfstate`):
  - `speedtest.entropysoftworks.com` is a CNAME to
    `edge.us-west-1.entropysoftworks.com`, the WAN address.
  - `speedtest.us-west-1.entropysoftworks.com` is an A record to
    10.200.20.2, Traefik's service address on the LAN and tailnet.

  A CDN proxy would end the client's connection at the CDN's edge, so the
  test would measure the client's path to the CDN, not to this server.
- **Ingress.** The gateway already forwards TCP 443 to Traefik and accepts
  it in WAN_LOCAL. HTTP/2 needs no further port forward or firewall rule.
  HTTP/3 would need UDP 443 forwarded, a WAN_LOCAL rule, and `http3` on
  websecure. The last would add `Alt-Svc` to every hostname on the gateway,
  so it waits for a dedicated entry point.
- **Route.** The role writes `traefik/dynamic/speedtest.yml`, a router on
  `websecure` with the `cloudflare` resolver and `secure-headers-framed`.
  The server sets its own CSP: only `/widget` may be framed.

## Deploy

```sh
scripts/build-gateway.sh
ANSIBLE_PRIVATE_KEY_FILE=~/.ssh/ansible ansible-playbook \
  -i deploy/ansible/inventory/gateway.yml deploy/ansible/playbooks/gateway.yml
scripts/build-gateway.sh clean
```

DNS, once:

```sh
cd deploy/opentofu
tofu init -backend-config=bucket=opentofu-600881993343-us-east-2-an \
  -backend-config=key=speedtest/gateway.tfstate \
  -backend-config=region=us-east-2 -backend-config=use_lockfile=true
CLOUDFLARE_API_TOKEN=… tofu plan -out=dns.tfplan && tofu apply dns.tfplan
```

## Limits on the gateway

The WAN is shared with every estate service. The role sets the defaults in
PROTOCOL §3:

- two concurrent tests in total;
- one concurrent test per address, and 12 per hour;
- 4 GiB per direction per test;
- 200 GiB per day in each direction, after which the server answers `503`
  until 00:00 UTC.

The unit runs at `Nice=5`, `CPUWeight=50` and `CPUQuota=200%`, with
`MemoryMax=96M`. All of these are role variables.

On-net covers 10.200.0.0/16, the tailnet 100.64.0.0/10 and the WAN address,
which is read on each run. A client inside the site measures the LAN, not
the ISP. celcius must use an off-net server (PROTOCOL §7).

## Server list

`servers/servers.payload.json` is the source. `servers/servers.json` is
that file signed with the Ed25519 key `es-2026-10`. The private key is kept
offline, and no server holds it. To re-sign, at least every 30 days, or to
add a server:

```sh
# edit servers/servers.payload.json: bump serial, set issued_at/expires_at (≤ 90 days)
entropy-speedtest sign --key <seed file> --key-id es-2026-10 \
  servers/servers.payload.json > servers/servers.json
entropy-speedtest verify servers/servers.json
```

Then commit the change and run the deploy on every server.

### Adding a server (for example, us-east-1 in Cleveland)

1. Deploy `entropy-speedtestd` there with its own `server_id`, `site`, and
   `on_net` (that site's LAN, tailnet and WAN), behind TLS.
2. Give it a DNS-only name.
3. Add it to the payload, re-sign, and deploy the new list to **all**
   servers. Clients pick by lowest ping and skip on-net servers.
