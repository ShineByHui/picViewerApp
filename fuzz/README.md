# Decoder fuzzing

`decode` feeds arbitrary bytes to `ImageDocument::load_from_bytes` and
`sniff_image`. The path hint is chosen from the container magic, so one corpus
exercises the image crate, APNG/GIF, SVG, HEIC/AVIF, JXL and JP2 paths.

`cargo-fuzz` needs nightly; the repository itself stays pinned to stable.

```bash
cargo install cargo-fuzz          # once, needs network access
cargo +nightly fuzz run decode -- -max_total_time=60 -max_len=1048576
```

Useful seeds:

```bash
cargo +nightly fuzz run decode -- docs/demo.jpg
```

Longer campaigns are manual (CI is not scheduled): run an overnight
`-max_total_time` locally before a release. Findings are saved under
`fuzz/artifacts/decode/`; add a minimized input as a normal regression test in
`crates/core/src/image_document/` before deleting it.
