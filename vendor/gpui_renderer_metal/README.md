Modified by RLxMusic from GPUI b17388e. See NOTICE.
# gpui_renderer_metal

The Metal renderer draws [GPUI](https://gpui.rs) scenes on macOS and iOS.
Both Apple backends use it to manage GPU resources and draw primitives and sprites.

Applications normally use [gpui_platform](https://crates.io/crates/gpui_platform).
For Apple system services such as text layout and task dispatch, see
[gpui_platform_apple](https://crates.io/crates/gpui_platform_apple).

[API reference](https://docs.rs/gpui_renderer_metal)

## RLxMusic local changes

This directory vendors the Metal renderer from
[zed-industries/gpui at b17388e](https://github.com/zed-industries/gpui/tree/b17388eec520202445d1828b3f616aa64371f4ea/crates/gpui_renderer_metal).
Cargo.toml expands the upstream workspace dependencies. When updating GPUI,
refresh the source and manifest from the same revision, then reapply the
pipeline and texture changes in src/metal_renderer.rs.

Apple GPUs keep memoryless Depth32Float. Other GPUs try private Depth16Unorm.
The texture and all nine pipelines use the same format. A failed compact
pipeline or texture allocation, or a frame with at least 32768 quads,
selects Depth32Float for the remainder of the renderer lifetime.
The threshold follows GPUI's power-of-two quad_depth_scale.

Set LX_METAL_DEPTH32=1 to force the original format. LX_METAL_STATS=1 logs
the actual texture dimensions, bit depth, storage mode and allocation.
From a macOS desktop session in the project root, run
`python3 tools/mac-window-perf.py --size 1680x1025` after building Release.
Add `--before path/to/old/binary` for a three-way comparison or `--play`
for a local silent WAV. Compare only runs with matching viewport sizes.
Keep the window visible. Each run warms up for 20 seconds, then samples
for 10 seconds in a fresh temporary home directory.

RLxMusic also uses a 512×512 first packed color glyph page in
`src/metal_atlas.rs`. Additional pages, cover images, monochrome glyphs
and dedicated textures keep their upstream dimensions. LX_METAL_STATS=1
logs atlas allocations as well as depth allocations.
