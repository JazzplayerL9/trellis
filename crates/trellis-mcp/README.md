# trellis-mcp

A Model Context Protocol client in Rust: version negotiation from `2025-*` to `2026-07-28`, bounded
messages, and nothing a server asks of the client is granted except `ping`. With the `launch`
feature it reads `mcp.toml` and runs each server inside `trellis-sandbox`, with only the files and
network you granted.

```sh
cargo run -p trellis-mcp --no-default-features --example list_tools -- SERVER [ARG]..
```

stdio only, no HTTP. The `trellis-mcp` program (feature `desktop`, default) asks Trellis whether
Privacy Blackout is on before it starts a server; without a Trellis session it just starts it.
Part of [Trellis Desktop](https://github.com/JazzplayerL9/trellis), usable without it. MIT. Not
API-stable: pin the version.
