# Patched dependencies

## symphonia-codec-vorbis 0.6.1

The crate as published on crates.io (MPL-2.0, `LICENSE` kept; Cargo's own `Cargo.lock` and
`Cargo.toml.orig` left out) with two one-line fixes, each marked `Totems patch` in the source.
Vorbis with three or more channels, `.ogg` or WebM, decoded to garbage without them; mono and
stereo were right and are unchanged.

| Where | Was | Now | Garbled |
|---|---|---|---|
| `src/lib.rs`, inverse coupling | pairs undone first to last | last to first, as the Vorbis specification says (4.3.5) | 5.1 |
| `src/residue.rs`, `read_residue_inner_type_0_1` | a channel's last classword could run on into the next channel's classes | it stops at the channel's own | 3.0, quad, 5.0, 7.1 |

`Cargo.toml` puts it in place of the published crate (`[patch.crates-io]`), and `surround_vorbis.rs`
here checks it against ffmpeg's decoder (a `[[test]]` in `Cargo.toml`).

**Drop it when upstream has fixed both:** delete `vendor/`, the `[patch.crates-io]` and
`[[test]]` entries, and run `cargo update -p symphonia-codec-vorbis`. A symphonia update to another
version makes Cargo ignore the patch, with a warning.
