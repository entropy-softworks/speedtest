# Entropy speed test protocol, version 1

Status: **v1, stable for clients** (2026-10-26). Additive changes only within v1;
anything incompatible becomes `/v2`.

This document is normative for the server (`entropy-speedtestd`), the CLI
(`entropy-speedtest`), the web page, and any other client such as celcius.
The key words MUST, SHOULD and MAY are used as in RFC 2119.

## 1. Transport

- HTTPS only on the public internet. Servers speak **HTTP/2** (ALPN `h2`) and
  HTTP/1.1. A server that also speaks HTTP/3 lists `"h3"` in its
  `protocols` (§6); v1 servers do not yet.
- One origin per server, e.g. `https://speedtest.entropysoftworks.com`. All
  API paths are under `/v1/`.
- Every API response carries `Cache-Control: no-store`,
  `Access-Control-Allow-Origin: *` and `Timing-Allow-Origin: *`, so a page on
  any origin (the embeddable widget, §9) can run a test. `OPTIONS` preflights
  are answered with `204` and `Access-Control-Max-Age: 86400`.
- Bodies are never compressed. Clients MUST NOT send `Accept-Encoding` other
  than `identity` on `/v1/download`; servers ignore it anyway.
- Units: bytes are bytes; throughput is **megabits per second, 10^6 bit/s**
  (`mbps`); times are milliseconds (`_ms`) or microseconds (`_us`) as named.

## 2. Endpoints

| Method | Path | Purpose | Limited by |
|---|---|---|---|
| GET | `/v1/ping` | Latency probe, empty `204` | per-IP ping rate |
| GET | `/v1/info` | Server identity, limits, the caller's address | per-IP ping rate |
| GET | `/v1/servers` | Signed server list (§6) | per-IP ping rate |
| POST | `/v1/tests` | Start a test; returns its id and limits | per-IP test rate, global caps, budget |
| GET | `/v1/tests/{id}` | The test's server-side counters (upload samples) | — |
| DELETE | `/v1/tests/{id}` | End the test, free its slot | — |
| GET | `/v1/download?test={id}&bytes={n}` | `n` random bytes | the test's limits |
| POST | `/v1/upload?test={id}` | Body is discarded and counted | the test's limits |
| GET | `/healthz` | Liveness (`200 ok`), not for clients | — |

### 2.1 `GET /v1/ping`

`204 No Content`, no body. Headers:

- `Speedtest-Server: <server id>`
- `Speedtest-On-Net: 1` when the caller is inside the server's own site (§7).

`?test={id}` MAY be added during a test; it is ignored by v1 servers but
lets future servers exempt in-test pings from the per-IP ping rate.

### 2.2 `GET /v1/info`

```json
{
  "protocol": 1,
  "version": "0.1.0",
  "server": { "id": "us-west-1", "name": "Phoenix, AZ", "site": "us-west-1" },
  "client": { "ip": "203.0.113.7", "on_net": false },
  "limits": {
    "max_test_duration_ms": 45000,
    "max_bytes_down": 4294967296,
    "max_bytes_up": 4294967296,
    "max_streams": 16,
    "max_download_request_bytes": 268435456,
    "max_upload_request_bytes": 67108864
  }
}
```

`client.ip` is the address the server attributes the caller to (after
trusted-proxy processing). IPv6 callers are rate limited per /64.

### 2.3 `POST /v1/tests`

Request body is optional JSON: `{"client": "celcius/0.4.0"}` (free text,
≤ 64 bytes, logged as-is for abuse triage).

`201 Created`:

```json
{
  "id": "k3V9q2xQ7mH1cR0aZ5eW8g",
  "expires_in_ms": 45000,
  "limits": { "...": "as in /v1/info" }
}
```

The id is 128 random bits, base64url without padding. It is the only
credential a test has: it goes in the query string (not a header) so a
browser on another origin needs no preflight for downloads.

A test **ends** at `DELETE` or `expires_in_ms` after creation, whichever is
first; transfer requests after that get `410`. A direction whose byte budget
is spent answers `410` for that direction only; the other still works. A
client MUST `DELETE` its test when done; the slot it holds counts against
the per-IP and global concurrency caps until then.

### 2.4 `GET /v1/download?test={id}&bytes={n}`

`200` with `Content-Type: application/octet-stream` and
`Content-Length: g`, where `g = min(n, max_download_request_bytes,
remaining test download budget, remaining daily egress budget)`. `g < n`
is normal; it is never `0` (that case is `410`/`503` instead). The body is
pseudo-random (§5).

The server reserves `g` bytes when the request starts and refunds what was
not sent if the client cancels the stream (`RST_STREAM`, or closing an
HTTP/1.1 connection). Cancelling mid-body is the normal way to end a phase.

### 2.5 `POST /v1/upload?test={id}`

Any body; it is read and discarded. `Content-Length` SHOULD be sent; a body
larger than `min(max_upload_request_bytes, remaining test upload budget)` is
refused with `413` before it is read when the length is known, and cut off
with `413` when it is not. Browsers send `Content-Type: application/octet-stream`
from a `Blob`; that triggers a CORS preflight, which servers answer.

`200`:

```json
{ "bytes": 8388608, "elapsed_us": 70412 }
```

`elapsed_us` is first body byte to last body byte, server side.

### 2.6 `GET /v1/tests/{id}`

```json
{
  "id": "k3V9q2xQ7mH1cR0aZ5eW8g",
  "state": "active",
  "age_ms": 18312,
  "down": { "bytes": 1520435200 },
  "up": {
    "bytes": 1189085184,
    "first_byte_ms": 14021,
    "samples": [[100, 9437184], [200, 21495808], "..."]
  }
}
```

`up.samples` are `[t_ms, cumulative_bytes]`, `t_ms` measured from
`up.first_byte_ms` (the first upload byte the server received for this
test), one sample per 100 ms bucket that saw data, cumulative across all of
the test's upload requests. At most 600 samples (60 s) are kept. This is the
**authoritative** upload measurement (§4.4): a client's own count of bytes
written includes whatever sits in socket and flow-control buffers.

A test can be read for 60 s after it ends (`state` = `"ended"`), then `404`.

### 2.7 `DELETE /v1/tests/{id}`

`204`. Idempotent; an unknown or already-ended id also gets `204`.

## 3. Errors and abuse controls

Every error is JSON:

```json
{ "error": "rate_limited", "detail": "12 tests per hour per address", "retry_after_s": 214 }
```

| Status | `error` | When | `Retry-After` |
|---|---|---|---|
| 400 | `bad_request` | Malformed query or body | — |
| 404 | `unknown_test` | No such test id (or expired > 60 s ago) | — |
| 410 | `test_ended` | Test ended, expired or out of bytes | — |
| 413 | `too_large` | Upload body over the limit | — |
| 429 | `rate_limited` | Per-address limit: tests per hour, concurrent tests per address, pings per second, streams per test | yes |
| 503 | `busy` | Global concurrent-test cap reached | yes (short, seconds) |
| 503 | `budget_exhausted` | Daily egress or ingress budget spent | yes (until 00:00 UTC) |

Clients MUST honour `Retry-After` and MUST NOT retry a `429`/`503` sooner.
A client choosing among servers (§7) treats `503` as "try the next server".

Server-side limits (all configurable; defaults in brackets):

- Per address (IPv4 /32, IPv6 /64): tests per hour [12, burst 3];
  concurrent tests [1]; pings per second [20, burst 50].
- Per test: lifetime [45 s]; bytes down [4 GiB]; bytes up [4 GiB];
  concurrent transfer requests [16]; bytes per download request [256 MiB];
  bytes per upload request [64 MiB].
- Global: concurrent tests [2]; daily egress budget [200 GiB]; daily ingress
  budget [200 GiB]. Budgets reset at 00:00 UTC and survive restarts.
- Addresses in `exempt` CIDRs skip the per-address limits only; global caps
  and budgets always apply.

## 4. Measurement method

A conforming client measures as follows so that every client reports
comparable numbers. Defaults in brackets; a client MAY expose them.

### 4.1 Phases

1. **Select** a server (§7) unless one is given.
2. **Start** a test (`POST /v1/tests`).
3. **Idle latency** (§4.2).
4. **Download** with loaded latency alongside (§4.3, §4.5).
5. **Upload** with loaded latency alongside (§4.4, §4.5).
6. **Report**: read `GET /v1/tests/{id}` for upload, then `DELETE` it.

### 4.2 Latency and jitter

On one connection that has already completed its TLS handshake (send one
warm-up `GET /v1/ping` first and discard it), send `GET /v1/ping`
sequentially, [20] times, [50 ms] apart. RTT = request sent → response
headers received.

Report `min_ms`, `median_ms`, `p90_ms` and `jitter_ms`, where jitter is the
mean absolute difference of consecutive samples,
`mean(|rtt[i] − rtt[i−1]|)` (the RFC 3550 idea without its smoothing).

### 4.3 Download

- Open [4] HTTP/2 connections and run [4] streams on each ([16] total, never
  more than `limits.max_streams`). Separate connections matter: one TCP
  connection is one congestion window.
- Each stream loops `GET /v1/download?test=…&bytes=[33554432]` (32 MiB),
  issuing the next request as soon as the previous body ends.
- Count bytes **as they arrive**, all streams together, into a cumulative
  counter `B(t)`, sampled every [100 ms].
- **Warm-up** [2 s] from the first byte: not measured (slow start).
- **Measure** for [10 s] after warm-up, then cancel every stream.
- Rate samples: for each sample time `t` in the measure window with
  `t − 1 s` also in it, `r(t) = (B(t) − B(t − 1 s)) × 8 / 1 s`. With the
  defaults that is 91 samples.
- Report `mbps_p90` (the headline), `mbps_p50`, `mbps_p10`,
  `mbps_mean` (bytes in the measure window × 8 / its length), `bytes`
  (whole phase), `streams`, `duration_ms` (measure window).

The headline is p90 because the question a speed test answers is "what can
this path carry", and short dips are scheduling noise, not capacity.
A consumer that needs a **sustained** rate, e.g. celcius sizing a shaper,
SHOULD use `mbps_p50`.

If the test's byte budget runs out before the measure window ends, the
client stops there and reports what it measured with `"truncated": true`.

### 4.4 Upload

Same shape as download: [4]×[4] streams, each looping
`POST /v1/upload?test=…` with a [8 MiB] body of client-generated random
bytes (§5), [2 s] warm-up, [10 s] measure. The rate samples come from the
**server's** `up.samples` (§2.6): `t = 0` is the server's first upload byte,
the warm-up is `[0, 2 s)`, the measure window `[2 s, 12 s)`. Interpolate
`B(t)` linearly between samples. A client that cannot read the report
(e.g. the test already expired) MAY fall back to its own count and MUST set
`"source": "client"` on the upload result.

### 4.5 Loaded latency

During each measure window, on a **separate** connection opened before the
phase began, send `GET /v1/ping?test=…` every [100 ms] (sequentially; skip a
tick while one is outstanding). Report the same four figures as §4.2 as
`loaded_down` and `loaded_up`. The difference to idle is the bufferbloat the
path suffers.

### 4.6 Result document

The CLI's `--json` and the library's `TestResult` serialise to this, and
celcius stores it as is:

```json
{
  "protocol": 1,
  "client": "entropy-speedtest/0.1.0",
  "server": { "id": "us-west-1", "url": "https://speedtest.entropysoftworks.com", "on_net": false },
  "started_at": "2026-10-27T03:14:15Z",
  "latency": {
    "idle":        { "min_ms": 11.2, "median_ms": 12.0, "p90_ms": 13.1, "jitter_ms": 0.6, "samples": 20 },
    "loaded_down": { "min_ms": 14.0, "median_ms": 31.5, "p90_ms": 48.2, "jitter_ms": 7.9, "samples": 98 },
    "loaded_up":   { "min_ms": 12.8, "median_ms": 19.4, "p90_ms": 27.0, "jitter_ms": 3.1, "samples": 99 }
  },
  "download": { "mbps_p90": 941.2, "mbps_p50": 936.0, "mbps_p10": 902.4, "mbps_mean": 930.1,
                "bytes": 1405091840, "duration_ms": 10000, "streams": 16, "truncated": false, "source": "client" },
  "upload":   { "mbps_p90": 938.7, "mbps_p50": 934.9, "mbps_p10": 911.0, "mbps_mean": 929.5,
                "bytes": 1398800384, "duration_ms": 10000, "streams": 16, "truncated": false, "source": "server" }
}
```

Fields are never removed within v1; new fields may appear.

## 5. Payloads

Download bodies are produced by a fast non-cryptographic generator
(xoshiro256++), freshly seeded per request from the OS RNG. The output is
statistically random, so no compressor — HTTP content coding, a VPN, a
middlebox or a WAN optimiser — can shrink it, and it costs well under 1 ns
per byte to produce (no pool to repeat, no crypto). Clients SHOULD generate
upload bodies the same way (or by any incompressible means); a constant body
would be compressed by some VPNs and inflate the result. Payloads are not
secret and carry no meaning; clients MUST NOT validate them.

## 6. Server list

### 6.1 Envelope

`GET /v1/servers` returns a list **signed offline** with Ed25519; servers
hold no signing key, they serve the file they were deployed with.

```json
{
  "format": "entropy-speedtest-servers/1",
  "key_id": "es-2026-10",
  "payload": "<base64url of the payload JSON bytes, no padding>",
  "signature": "<base64url Ed25519 signature, no padding>"
}
```

The signed message is the ASCII bytes `entropy-speedtest-servers/1\n`
followed by the decoded payload bytes. Signing raw bytes means no JSON
canonicalisation is needed; clients parse the payload only after the
signature verifies.

### 6.2 Payload

```json
{
  "serial": 1,
  "issued_at": "2026-10-27T00:00:00Z",
  "expires_at": "2027-01-25T00:00:00Z",
  "servers": [
    {
      "id": "us-west-1",
      "name": "Phoenix, AZ",
      "site": "us-west-1",
      "url": "https://speedtest.entropysoftworks.com",
      "location": { "city": "Phoenix", "region": "AZ", "country": "US", "lat": 33.45, "lon": -112.07 },
      "protocols": ["h2", "http/1.1"],
      "status": "active",
      "uplink_mbps": null
    }
  ]
}
```

`status` is `active` or `draining` (keep serving tests already started, do
not pick for new ones). Unknown fields are ignored.

### 6.3 Client rules

- Clients **pin** the public keys they trust (§6.4) and reject a list whose
  `key_id` is unknown or whose signature fails.
- Reject a list past `expires_at`, or whose `serial` is lower than the
  highest serial the client has accepted before (rollback). Lists are
  re-signed at least every 30 days with a 90-day expiry.
- Cache the last accepted list. If no server answers, use the cache; if
  there is no cache, use the list compiled into the client.
- Any server's `/v1/servers` is as good as any other's: try them in order.

### 6.4 Keys

| `key_id` | Ed25519 public key (base64url) | Valid |
|---|---|---|
| `es-2026-10` | `Hc6onfP27PMmyLzsnv0MbkgXkIuufJPZkIfffzzogOQ` (`keys/es-2026-10.pub`) | from 2026-10 |

Rotation: publish the new key in a client release, sign with the new key
once that release is out, and retire the old key in the release after.
The private key lives in the estate's secret store only.

## 7. Choosing a server

1. Take the `active` servers from the verified list.
2. In parallel, for each: open a connection, send one warm-up
   `GET /v1/ping` (pays for DNS, TCP and TLS; discarded), then [5]
   sequential pings. Score = the **minimum** RTT (the least queue-affected
   estimate of distance). A server that errors or times out [2 s] is out.
3. Drop **on-net** servers (any ping answered `Speedtest-On-Net: 1`) when the
   goal is to measure the internet path: a test against a server in your own
   site measures the LAN and the gateway, not the ISP. celcius on a gateway
   MUST drop them; a person on the web page is told instead.
4. Pick the lowest score. Ties within [1 ms] go to the earlier list entry.
5. If `POST /v1/tests` answers `503`, take the next-lowest server.

A server reports a caller as on-net when the caller's address is in the
server's configured `on_net` CIDRs (its site's LAN, tailnet and public
addresses).

## 8. Privacy

Servers keep no per-test log beyond the systemd journal line per test
(time, address, client string, bytes, duration) used for abuse triage, and
in-memory rate-limit state. Nothing is shared.

## 9. Embedding

`https://<server>/widget` is a frameable page (`frame-ancestors *`) that
runs a test against the server it is served from:

```html
<iframe src="https://speedtest.entropysoftworks.com/widget"
        width="360" height="220" style="border:0" title="Speed test"></iframe>
```

`/widget?auto=1` starts on load. Every other page refuses framing.
