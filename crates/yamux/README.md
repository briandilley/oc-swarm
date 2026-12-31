# yamux 0.14.1

A copy of [yamux](https://crates.io/crates/yamux) by Parity Technologies, with one change of ours. Its source is at
[paritytech/yamux](https://github.com/paritytech/yamux/tree/cc3d0e89f615ef4f329f7a246c95a8ff1e8cc12d/yamux). Its licenses are next to this file, and come from there too.
The published one also has a `Cargo.lock`, which only counts for working on it by itself.

`crates/protocol` carries many streams over one connection with it.

**What differs:** in `src/chunks.rs`, `Chunks::push` puts small pieces together, so that they take as much memory as they have bytes. The
original keeps each piece as it came until somebody reads it. The commit before this change has the original. The test
`small_pieces_wait_together` in `crates/protocol/src/streams.rs` shows it.

Nothing tells us about new versions of a copy, so look for them now and then.
