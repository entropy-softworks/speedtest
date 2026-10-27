# Footprint and measurements

Measured 2026-10-27 on Entropy's gateway (4 × Cortex-A57, 8 GB) and an
Apple M2 Max laptop running Asahi Linux.

## Binaries (aarch64-unknown-linux-musl, static, stripped)

| | size | gzip |
|---|---:|---:|
| `entropy-speedtestd` | 1,315,304 B | 657,850 B |
| `entropy-speedtest` (rustls, webpki roots) | 2,626,312 B | |

Web page, gzipped, for a cold load (fonts excluded):

| file | size |
|---|---:|
| wasm | 108.5 KB |
| JS | 7.2 KB |
| plinth CSS | 17.2 KB |
| page CSS | 1.6 KB |
| **total** | **134.5 KB** |

## Memory on the gateway

| | |
|---|---:|
| RSS, idle, after three full tests | 1.2 MB |
| cgroup `memory.current` | 2.2 MB |
| unit limits | `MemoryHigh=48M`, `MemoryMax=96M` |

## Accuracy (loopback, `cargo test --test accuracy`)

| shaped to | down p50 | down mean | up p50 | up mean |
|---:|---:|---:|---:|---:|
| 200 Mbit/s | 199.86 | 199.90 | 199.75 | 199.88 |
| 800 Mbit/s | 799.99 | 799.94 | 800.06 | 800.06 |

Unshaped, against a naive benchmark (16 streams, total bytes over wall time):

| build | benchmark | client mean |
|---|---:|---:|
| debug | 8,994 Mbit/s | 9,018 Mbit/s |
| release | 59,302 Mbit/s | 53,113 Mbit/s |

## Live, through Traefik on the gateway

These are on-net tests, so they measure the LAN and Traefik's TLS, not the
ISP.

| from | path | down p90 / p50 | up p90 / p50 | idle | loaded down / up |
|---|---|---:|---:|---:|---:|
| the gateway itself | LAN name | 1415 / 1243 | 2021 / 1894 | 1.7 ms | 37.5 / 14.7 ms |
| laptop, Wi-Fi + tailnet | LAN name | 381 / 328 | 436 / 402 | 5.0 ms | 45.2 / 87.2 ms |
| laptop, Wi-Fi | public name (hairpin through the WAN) | 545 / 520 | 488 / 468 | 3.8 ms | |

All figures are Mbit/s. In the gateway's own run, the client, Traefik's TLS
and the server share the same four cores.
