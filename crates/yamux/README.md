# yamux 0.14.1

A copy of [yamux](https://crates.io/crates/yamux) by Parity Technologies, with a few changes of ours. Its source is at
[paritytech/yamux](https://github.com/paritytech/yamux/tree/cc3d0e89f615ef4f329f7a246c95a8ff1e8cc12d/yamux). Its licenses are next to this file, and come from there too.
The published one also has a `Cargo.lock`, which only counts for working on it by itself.

`crates/protocol` carries many streams over one connection with it.

**What differs:** commit `62872924` has the original. The tests are in `crates/protocol/src/streams.rs`, unless it says otherwise.

- **Small pieces:** in `src/chunks.rs`, `Chunks::push` puts them together, so that they take as much memory as they have bytes. The original
  keeps each piece as it came until somebody reads it. See `small_pieces_wait_together`.
- **Dropped streams:** `src/connection.rs` sends a reset for a stream that is dropped after its end, once the other side has used up its room.
  Our worker has only so many places for streams, so none may stay after its reader has left. Before the reset, the other side gets room for
  one more window. Otherwise copying in both directions could stop before it has passed on what arrived. See
  `whoever_still_sends_hears_that_the_other_side_left` and `a_refusal_arrives_while_much_is_still_sent`.
- **Slow readers:** in `src/connection/stream/flow_control.rs`, the sender also hears what was read if that is less than half a window, but only
  if it heard nothing for 10 seconds. That doesn't change how windows grow. See `a_slow_program_gets_all_of_a_long_answer` in
  `crates/server/src/web/sandbox_models.rs`.
- **Streams without a byte:** in `src/connection/stream.rs`, `poll_close` also says that the stream is new, if nothing was sent on it before.
  In the original, the other side ignores the end of a stream that it never heard of, and whoever reads the answer waits for ever. See
  `a_stream_without_a_byte_ends_on_both_sides`.
- **`Stream::remote`:** in `src/connection/stream.rs`, it tells that the other side is done before everything is read.

The other side can be the original, which is in all workers and servers from before these changes. It knows resets, and window updates of any
size. In its `on_data`, a first frame that is also the last one makes a new stream that is over, and the connection goes on. We tried that once
with the original from crates.io on either side, with 100 such streams and 100 usual ones in turn.

Nothing tells us about new versions of a copy, so look for them now and then.
