# Changelog

## 0.1.0 (not released)

First version, taken from LumeGX-RDNA1 1.0.17 (commit 36f05f5). The pictures are the same as LumeGX's.

- `FrameGenerator` makes up to 4 pictures between two frames, for any moments, into the caller's command list.
- `Pacer` says which moments: 1.1x to 4x in steps of 0.1, or a number of pictures a second.
- An example with a synthetic scene, and tests that need neither a game nor a graphics card.

Left out of LumeGX's version: its hooks, menus, logs and environment switches, presenting, the view through a rifle scope,
and finding a cutscene's black bars (the caller gives them: `Frame::letterbox_rows`).
