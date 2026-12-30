# Why smithay is here

`vendor/smithay` is [smithay](https://github.com/Smithay/smithay) 0.7.1 as it is on crates.io, with about 250 changed lines.
`[patch.crates-io]` in [Cargo.toml](../Cargo.toml) makes cargo use it. 0.7.1 is the newest release; these are what uwc
needs on top of it:

| Where (in `src/`) | What | Why |
|---|---|---|
| `wayland/shell/wlr_layer/handlers.rs` | no size check on a layer surface that was destroyed | a bar, overlay or menu that closes in the usual way was disconnected (smithay's master has the same change) |
| `wayland/session_lock/lock.rs` | the same for lock surfaces | Quickshell's lock screen was disconnected when it unlocked |
| `wayland/shm/mod.rs` | `==` for `!=` when a destruction hook is removed | a program that frees the picture of its icon was disconnected: Chromium could not start |
| `xwayland/xwm/mod.rs` | `_NET_FRAME_EXTENTS`: X11 windows hear that they have no frame | the windows of Java programs stayed empty |
| `xwayland/xwm/surface.rs` | `lend_input_focus` | `send-key` to an X11 program that does not have the keyboard |
| `backend/drm/surface/` | page flips that do not wait for the monitor (`tearing.rs`, and what says `uwc:`) | tearing for games |
| `backend/renderer/utils/wayland.rs` | a buffer of another size makes the surface forget its damage | the driver refused to upload a picture that was large and then small again before the next frame |

and a `[lints]` table in its `Cargo.toml`: cargo hides the warnings of registry crates only.

The changes as a patch:

```sh
curl -L https://static.crates.io/crates/smithay/smithay-0.7.1.crate | tar xz -C /tmp
diff -ru -x Cargo.lock -x .cargo-ok -N /tmp/smithay-0.7.1 vendor/smithay
```

For a newer smithay: unpack that release here, apply the patch without what it has by then, and run everything
(`make check-all`): `tests/real.py` has the programs that showed these bugs. Once a release has all of it, this directory and the
`[patch.crates-io]` go.
