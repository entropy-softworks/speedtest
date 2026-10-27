# Web page and widget

The public page (`/`) and the embeddable widget (`/widget`, frameable;
`/widget?auto=1` starts on load), in Leptos (client-side WebAssembly) on
plinth-web, the Entropy design system. Both call the API on their own origin,
so a page always tests the server that serves it. `entropy-speedtestd` serves
the built files from `web_dir` and adds the CSP (inline scripts admitted by
hash, `frame-ancestors *` on `/widget` only).

The method is PROTOCOL §4, with one stated difference: a browser puts every
same-origin request on one HTTP/2 connection, so the loaded-latency pings
share the loaded connection instead of using their own (§4.5). Upload figures
come from the server's samples (§4.4), as in the CLI.

## Build

```sh
rustup target add wasm32-unknown-unknown
cargo install trunk
scripts/build-web.sh            # into web/dist; prints the gzipped sizes
scripts/build-web.sh /some/dir  # elsewhere
```

About 134 KB gzipped for a cold load (wasm + js + css), fonts excluded.

## The plinth-web dependency

plinth-web (and keel, beneath it) are not public yet. The page builds against
a checkout beside this repository (`../plinth-web`, by path), as the estate's
other Leptos clients do. The server, the CLI and the protocol crate do not
need it.
