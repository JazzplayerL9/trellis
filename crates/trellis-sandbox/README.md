# trellis-sandbox

Runs a program so that it cannot reach your files, desktop sockets or network beyond what you
grant. Landlock and seccomp, no privileges, no daemon, no container. It fails closed: a kernel
that enforces too little is an error, never a weaker sandbox.

```sh
cargo run -p trellis-sandbox --example run_confined -- ls ~    # permission denied
```

Use the library in your own process, or start programs through `trellis-sandbox-exec`. It sets no
limits on memory, processor time or the number of processes.

Needs Linux 6.12 or newer (Landlock ABI 6) on x86-64. Part of
[Trellis Desktop](https://github.com/JazzplayerL9/trellis), usable without it. MIT. Not API-stable:
pin the version.
