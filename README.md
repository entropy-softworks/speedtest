# Entropy speed test

A free, public speed test server and client from Entropy Softworks.

- **Server** `entropy-speedtestd`: HTTP/2 download, upload and latency endpoints.
  A single static binary of about 1.3 MB, with per-address rate limits,
  per-test byte and time caps, global concurrency caps, and a daily transfer
  budget.
- **CLI** `entropy-speedtest`: chooses the nearest server from a signed list,
  then measures download, upload, idle and loaded latency, and jitter.
  `--json` prints the result document.
- **Library** (crate `entropy-speedtest`): the same measurement, for programs
  such as celcius.
- **Web page** (`web/`): Leptos/WebAssembly, served by the server itself, with
  an embeddable widget at `/widget`.

Public server: <https://speedtest.entropysoftworks.com>.

The protocol is [`docs/PROTOCOL.md`](docs/PROTOCOL.md). It is normative, so
any client that follows it gets comparable numbers.

## Use

```sh
cargo install --path crates/client
entropy-speedtest                 # nearest server
entropy-speedtest servers         # the list, with latency from here
entropy-speedtest --server https://speedtest.entropysoftworks.com --json
```

```
Server    Phoenix, AZ (us-west-1)
Latency   12.0 ms  jitter 0.6 ms
Download  941 Mbps  p50 936 Mbps  loaded 31 ms
Upload    938 Mbps  p50 934 Mbps  loaded 19 ms
```

The headline is the 90th percentile of 1-second rates after a 2-second
warm-up. Use `mbps_p50` when you need a sustained rate, for example to size a
shaper (PROTOCOL §4.3).

## Run a server

```sh
cargo build --release -p entropy-speedtestd
entropy-speedtestd --config deploy/speedtest.example.toml
```

The server speaks plain HTTP/1.1 and h2c, so put a TLS-terminating reverse
proxy in front and list it in `trusted_proxies`. Every limit is in the
example config.

`shape_mbps` paces all transfers to a fixed rate. It exists for the accuracy
tests.

Entropy's own deployment is in `deploy/`: an Ansible role for the gateway
and an OpenTofu stack for the DNS-only records. See
[`docs/DEPLOY.md`](docs/DEPLOY.md).

## Develop

```sh
cargo test                     # unit, limits and accuracy tests (about 30 s)
cargo test --release --test accuracy -- --nocapture
```

The accuracy tests run a server on loopback:

- **Shaped:** the server is shaped to 200 and 800 Mbit/s. Every figure, in
  both directions, must land within 5 % of the shaped rate. Measured: within
  0.1 %.
- **Unshaped:** the client's mean must be within 25 % of a naive
  total-bytes-over-wall-time benchmark of the same path.

The web page builds against `plinth-web`, Entropy's Leptos design system, from
a sibling checkout. That checkout is not public yet. See
[`web/README.md`](web/README.md). The server, CLI and library build without
it.

## Licence

BSD 3-Clause. See [LICENSE](LICENSE).
