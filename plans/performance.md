# Trellis compositor: making it cheap to run

What of this is still open: [PUNCHLIST.md](../PUNCHLIST.md).

Implementation plan, 2026-12-23. Read-only analysis; nothing was built, run or profiled.

- Repo: `~/Projects/TrellisDesktop`, branch `dev` (f928d09).
- "After the look change" means the worktree `.claude/worktrees/agent-a0d7712dd4fcf4981`
  (called **W** below). Unless marked `dev:`, every `file:line` is in
  `W/crates/trellis-comp/`.
- Smithay API facts were read in `~/.cargo/registry/src/*/smithay-0.7.0/` (called **S**).
- **[C]** = confirmed by reading code. **[E]** = estimate, not measured.

---

## 0. Headline findings

1. **The suspected cause is half right, and the look change already removes that half.** [C]
   A `wl_shm` commit does *not* go through `take_surface_dirty`. It sets
   `redraw_hints.gpu` (`dev: src/wayland_headless.rs:3014`, W `src/wayland_headless.rs:1873`)
   and takes the light path on both branches. What rebuilds the base frame on `dev` is
   everything that sets `surface_dirty`: focus, layout, **window title changes**
   (`dev: src/wayland_headless.rs:3279`), commits of non-bar layer surfaces, popups, the clock.
   On `dev`, `mark_scene_dirty` drops `base_tex` (`dev: src/wayland_drm.rs:346-349`) and the
   next frame draws the desktop on the CPU, upscales it and uploads 24 MB
   (`dev: src/wayland_drm.rs:491-531`). A terminal program that animates its *title* with its
   spinner would hit this on every tick. Whether the measured terminal did so is **not
   known**; section 6 has a one-minute test.
   In W, `mark_scene_dirty` only sets `dirty` (`src/wayland_drm.rs:343-345`) and the base is
   re-uploaded only when `BaseFrame` compares unequal (`src/wayland_drm.rs:487-515`,
   `src/wayland_headless/base_frame.rs:26-32`). With a bar client running and every window
   backed by a client, that is once per session.

2. **What remains after the look change is three whole-surface, whole-screen costs per small
   commit.** [C] for the mechanism, [E] for the times.
   - a full copy of the client buffer, one pixel at a time with volatile byte reads
     (`src/wayland_headless.rs:1692-1757`);
   - a full upload into a *new* texture (`src/gles_composite.rs:64-88`; `import_memory`
     always calls `glGenTextures` + `glTexImage2D`, `S/src/backend/renderer/gles/mod.rs:936-1021`);
   - a full-output composite and page flip with no damage, buffer age ignored
     (`src/wayland_drm.rs:626-667`: `(mut dmabuf, _age)`, `queue_buffer(Some(sync), None, ())`).

3. **Client damage is never read, and it leaks.** [C] `SurfaceAttributes::damage` is
   appended to on every commit (`S/src/wayland/compositor/handlers.rs:143`,
   `into.damage.extend(self.damage)`) and Smithay expects the compositor to drain it.
   Trellis never touches it (`grep '\.damage'` over `src/` finds only capture code). Each
   live surface therefore grows a `Vec<Damage>` by one entry (20 bytes) per damage request
   for as long as it lives. Step 1 fixes this as a side effect.

4. **The loop polls.** [C] A 16 ms calloop timer runs `on_frame_tick`
   (`src/wayland_drm.rs:1005-1013`) and `dispatch` has a 16 ms timeout
   (`src/wayland_drm.rs:1463-1465`). The Wayland display fd, the listening sockets and the
   XWayland loop are not event sources: clients are only read on the tick
   (`src/wayland_headless.rs:4304`). Every tick calls `wm_state()` (one
   `getsockopt(SO_PEERCRED)` per Wayland window: `src/wayland_headless.rs:3109-3118`,
   `3432-3447`, `wayland-backend-0.3.17/src/rs/server_impl/client.rs:312-317`), one
   `waitpid` per spawned child, two `accept`s and several zero-timeout polls.

5. **Frame callbacks go to every surface after every rendered frame**, hidden tags and
   windows behind the lock included (`src/wayland_headless.rs:1198-1219`), and a commit from
   a hidden window requests a redraw (`src/wayland_headless.rs:1873`). A spinner on a tag
   that is not shown costs the same as a visible one. [C]

---

## 1. What one small `wl_shm` commit costs

Reference case: `foot`, tiled on half of the 3000x2000 output, changes one character cell.
The surface is about 1500 x 1944 physical pixels = 2.92 MP = **11.7 MB** of RGBA. A terminal
on the whole output is 23.3 MB. The output is 6 MP = 24 MB.

### 1.1 After the look change (W) [C]

| # | Where | What happens | Bytes |
|---|---|---|---|
| 1 | `wayland_headless.rs:4304` | Nothing until the next 16 ms tick: `pump_once` → `dispatch_clients`. | - |
| 2 | `wayland_headless.rs:2195-2206` `commit` | `unmap_toplevel_on_null_buffer`, `ingest_surface_tree_buffers`, `popups.commit`, `note_window_commit`. | - |
| 3 | `wayland_headless.rs:1805-1830` | Walk of the surface tree; `send_surface_state` and `output.enter` per surface; `current.buffer.take()`. Damage is left in place (finding 3). | - |
| 4 | `wayland_headless.rs:1692-1757` `capture_shm_buffer` | `Vec::with_capacity(w*h*4)`, then per pixel four `read_volatile` and one `extend_from_slice`. Volatile reads cannot be vectorised. | 11.7 MB allocated, 11.7 MB read, 11.7 MB written |
| 5 | `wayland_headless.rs:1868-1870` | New global revision; `shm_buffers.insert` drops the previous copy. | 11.7 MB freed |
| 6 | `wayland_headless.rs:1875` | `buf.release()` at once (we own a copy). | - |
| 7 | `wayland_headless.rs:1873` | `redraw_hints.gpu = true`, whether or not the surface is visible. | - |
| 8 | `wayland_drm.rs:280-304` `on_frame_tick` | `wm_state()` + `publish_if_changed`, `take_surface_dirty`, `take_light_redraw` → `dirty`, `fulfill_captures`, `apply_screen_power`, `render_all_outputs`. | small allocations |
| 9 | `wayland_drm.rs:571-582` | `wm_state()` and publish a second time, `tick_look`, `base_texture()`: clock formatted, `base_frame()` built and compared (one more `WmState` clone). No upload in the normal case. | - |
| 10 | `gles_composite.rs:276` | `state.scene()`: every node rebuilt, `WmState` cloned again. | small |
| 11 | `gles_composite.rs:64-88` | Revision differs → `import_memory`: new GL texture, full `glTexImage2D`. The old texture is deleted at unbind. | 11.7 MB uploaded, 11.7 MB of GPU memory allocated and freed |
| 12 | `gles_composite.rs:280-311` | Whole frame: base texture over all 6 MP, then every node (shadow, surfaces, border), privacy ring, cursor. Nothing is skipped under opaque windows. | GPU writes at least 24 MB + 11.7 MB per visible window, and reads as much |
| 13 | `wayland_drm.rs:661-665` | `queue_buffer(Some(sync), None, ())`: full-screen flip, no damage clips for the panel. | - |
| 14 | `wayland_drm.rs:621` | `send_frame_callbacks()` to all surfaces, immediately, not at vblank. | - |

For a change of about 20 x 40 pixels (3.2 KB) the CPU moves about 35 MB (copy read + copy
write + upload) and the GPU about 70 MB. [E] 3-5 ms for step 4, 1.5-2.5 ms for step 11,
under 1 ms of CPU for the rest. That is consistent with the measured 7 ms per frame, but it
is arithmetic, not a profile.

### 1.2 On `dev` today [C]

Steps 1-8 and 10-14 are the same (the scene collectors differ, the costs do not). Step 9
differs only when something set `surface_dirty` since the last frame; then
`dev: src/wayland_drm.rs:491-531` runs:

| What | Bytes |
|---|---|
| `render_desktop_snapshot` at logical 1500x1000 | 6 MB drawn |
| `upscale_integer(2)` | 24 MB allocated and written |
| `upload_base_texture` | 24 MB uploaded, 24 MB of GPU memory replaced |

So a commit that comes with a title change costs about 54 MB more CPU traffic on `dev`
(about 90 MB in all) than in W. A commit without one costs the same on both.

### 1.3 With nothing happening [C], times [E]

62.5 ticks per second. Each: `waitpid` per child (`wayland_headless.rs:4241-4247`,
`4259-4260`), two `accept` (`4279-4302`), `dispatch_clients`, `poll_stay_awake_trigger`,
`flush_clients`, an XWayland loop dispatch (`xwayland_bridge.rs:85-88`), `wm_state()` with one
`getsockopt` per window, a `WmState` comparison. Roughly 15-25 syscalls and 50-150 µs per
tick: under 1% of a core, but the CPU never reaches a deep idle state.

Pointer motion sets `dirty` (`wayland_drm.rs:1143-1157`), so each motion frame is steps 8-14:
a full 6 MP composite for a cursor that moved.

---

## 2. Target design and what Smithay 0.7 gives us

### 2.1 Verified Smithay 0.7.0 API

| Need | API | Where in S |
|---|---|---|
| Partial upload into an existing texture | `ImportMem::update_memory(&tex, data, region)`; `data` is the **whole** image, `region` selects (`UNPACK_ROW_LENGTH` = texture width, `SKIP_PIXELS/ROWS` = region origin) | `src/backend/renderer/gles/mod.rs:1023-1075` |
| Upload straight from client memory with damage | `ImportMemWl::import_shm_buffer(buffer, Some(states), damage)`; keeps one texture per surface in `data_map`, `TexSubImage2D` per damage rect, full upload when the size changed or damage is empty | same file, `765-910` |
| Buffer and damage bookkeeping per surface | `on_commit_buffer_handler`, `RendererSurfaceState::{damage_since, buffer, texture, view}`, `import_surface_tree` | `src/backend/renderer/utils/wayland.rs:369, 275, 316, 544` |
| Damage history | `CommitCounter`, `DamageBag::{new, add, damage_since}`, `DamageSet::from_slice` | `src/backend/renderer/utils/mod.rs:19, 62, 242-292, 311` |
| Element contract | `Element { id, current_commit, src, geometry, damage_since, opaque_regions, alpha, kind }`, `RenderElement<R>::draw(frame, src, dst, damage, opaque_regions)` and `underlying_storage` | `src/backend/renderer/element/mod.rs:343-402` |
| Output damage with buffer age | `OutputDamageTracker::new(size, scale, transform)`, `render_output(renderer, &mut framebuffer, age, &elements, clear)` → `RenderOutputResult { sync, damage: Option<&Vec<Rectangle>>, states }`; elements **front to back**; `damage == None` means nothing was drawn; draws only damage minus opaque regions above | `src/backend/renderer/damage/mod.rs:243, 316-455` |
| Age and damage on the current surface type | `GbmBufferedSurface::next_buffer() -> (Dmabuf, u8 age)`, `queue_buffer(sync, damage: Option<Vec<Rectangle<i32, Physical>>>, user_data)`, `reset_buffer_ages()` | `src/backend/drm/surface/gbm.rs:253, 290-314, 411` |
| Planes and direct scanout | `DrmCompositor::{new, render_frame(renderer, &elements, clear, FrameFlags), queue_frame, frame_submitted, reset_buffer_ages}`; `FrameFlags::{DEFAULT, ALLOW_CURSOR_PLANE_SCANOUT, SKIP_CURSOR_ONLY_UPDATES, empty()}`; `RenderFrameResult { is_empty, states, cursor_element, .. }`; `GbmFramebufferExporter::new(gbm, node)` | `src/backend/drm/compositor/mod.rs:1022-1040, 1117, 1684, 2433, 2604, 2625`; `frame_result.rs:40-56`; `exporter/gbm.rs:34-47` |
| Scanout needs the client buffer | `UnderlyingStorage::Wayland(&Buffer)`, `Buffer::with_implicit(WlBuffer)` (releases on drop) | `element/mod.rs:101-109`, `utils/wayland.rs:83-99` |
| Custom shaders as elements | `PixelShaderElement::new`, `TextureShaderElement::new`; the look shaders are already `GlesTexProgram` / `GlesPixelProgram` | `gles/element.rs:29, 146`; W `src/look/shaders.rs:29-34` |
| Throttled frame callbacks | `send_frames_surface_tree(surface, &output, time, throttle: Option<Duration>, primary_scan_out_output)`: sends if the closure names this output, or if the surface is overdue by `throttle` | `src/desktop/wayland/utils.rs:217-267` |
| Event sources | `EventLoop: AsFd` (calloop 0.14.5 `src/loop_logic.rs:760`), `Display::backend().poll_fd()` (wayland-backend 0.3.17 `src/server_api.rs:581`) | - |

### 2.2 What the mature compositors do

- **Anvil** (MIT, the Smithay example; `anvil/src/udev.rs` at tag v0.7.0, read today). No
  repaint timer. The DRM vblank handler (`frame_finish`) calls `frame_submitted` and schedules
  the next render. `render_frame` with `FrameFlags::DEFAULT`; if the result `is_empty`, no
  frame is queued and a one-shot timer one refresh ahead renders again; `post_repaint` sends
  frame callbacks either way. MIT: code may be adapted with an ATTRIBUTION.md row.
- **niri** (GPL-3.0: ideas only, no code; `src/niri.rs` on `main`, read today). Per output a
  redraw state: idle, queued, waiting for vblank (with a "redraw again" flag), waiting for an
  estimated vblank, and that plus queued. Redraws run once at the end of an event-loop
  iteration, before clients are flushed. When a frame has no damage nothing is submitted and a
  timer for the estimated vblank fires instead, so that clients cannot spin on frame
  callbacks. A per-output sequence number ensures a surface gets at most one callback per
  refresh cycle. Surfaces that are not shown get callbacks about once a second (value
  recalled, not re-read today).
- **cosmic-comp** (GPL-3.0: ideas only; from memory, not re-read today). `DrmCompositor`
  per output with Smithay elements, one render thread per output, throttled callbacks for
  hidden surfaces. The thread is not worth copying for one laptop panel.

### 2.3 Adopt Smithay's element pipeline, or improve the current one?

| | A. Full adoption | B. Hybrid (recommended) | C. Hand-rolled |
|---|---|---|---|
| Buffers | `on_commit_buffer_handler` owns them; no CPU copy | Trellis keeps `shm_buffers`, made damage-aware | same as B |
| Scene | `WaylandSurfaceRenderElement` (+ wrappers for corners) or `desktop::Space` | `scene()` and `SceneNode` stay; nodes are wrapped in a `TrellisElement` that implements `Element` / `RenderElement<GlesRenderer>` | `scene()` stays |
| Output damage, age, occlusion | `OutputDamageTracker` | `OutputDamageTracker` | own diffing of nodes, own age ring |
| Planes, scanout | `DrmCompositor` | `DrmCompositor` later, same elements | not available |
| CPU reference path | must read live `wl_buffer`s; 19 uses of `shm_buffers` / `shm_for` / `.rgba` to rewrite | unchanged | unchanged |
| Layout transactions, ghosts | hold old `Buffer`s unreleased or render to textures; `layout_txn.rs` rewritten | unchanged (buffers are moved, `layout_txn.rs:187, 363`) | unchanged |
| Size | [E] 1.5-2.5k changed lines, one large landing | [E] five landings of 100-600 lines | medium, and we own a damage tracker forever |

**Recommendation: B.** Take Smithay's *output side* (element traits, `OutputDamageTracker`,
later `DrmCompositor`) and keep Trellis's *input side* (its own buffer store, layout
transactions, `scene()`). Reasons:

- The damage tracker and the plane logic are the parts that are hard to get right and that
  Smithay has tested. The buffer store is the part every Trellis guarantee hangs on: the CPU
  path that the tests check pixels with, captures, saved transaction buffers, closing
  snapshots.
- The look change already draws through `GlesFrame` with element-relative damage lists
  (`src/look/shaders.rs:113-127, 183-204`). `RenderElement::draw` hands over exactly that.
- What A would add over B is skipping the CPU copy when a client repaints its whole window
  (fast scrolling: [E] 1-2 ms per frame for a half-screen terminal) and 12-23 MB of RAM per
  `wl_shm` surface. That can be done later inside B (step 8) without changing the design.

C is rejected: it re-implements `OutputDamageTracker` and still cannot reach planes.

### 2.4 Target, in one paragraph

A client message wakes the loop. The commit copies only the damaged rectangles into the
surface's stored frame and records them. If the surface is on screen, a redraw is queued for
the output. The redraw, once per loop iteration and never while a flip is pending, builds the
scene, wraps it in elements, and the damage tracker draws only what differs from the buffer
it is about to reuse. If nothing differs, nothing is drawn or flipped. Frame callbacks go out
at vblank to surfaces that are shown, about once a second to those that are not. The cursor
lives on its own plane, a fullscreen GPU client is scanned out directly, and with nothing
happening the process sleeps in `epoll_wait`.

---

## 3. Guarantees that must survive

| Guarantee | Today | How it is kept |
|---|---|---|
| **Session lock fails closed**: only the lock surface over black | `scene()` returns only lock nodes (`scene.rs:220-224`); base not drawn, frame cleared black (`gles_composite.rs:283-300`); `lock()` ends the transaction and animations (`wayland_headless.rs:2505-2537`) | Element list while locked = lock nodes, clear colour black: the same data. **New invariant R1**: a buffer that still holds pre-lock pixels must never be reused partially. `HeadlessWaylandState` gets `repaint_epoch: u64`, incremented at lock, unlock, blackout start and end, output resize, theme change. When the backend sees a new epoch it replaces the `OutputDamageTracker` and calls `reset_buffer_ages()`, so *every* swapchain buffer is fully redrawn the next time it is used. From step 7: no plane scanout while locked. |
| **Privacy Blackout frame in the final pass** | `draw_plain_ring` after the scene (`gles_composite.rs:305-309`) | Four solid elements at the *front* of the list. From step 7: `FrameFlags::empty()` while blackout is active, so no client buffer can reach a plane without the frame over it. |
| **Screenshots** refused in blackout or lock, checked before and after rendering; whole scene rendered offscreen | `take_pending_captures` / `complete_capture` (`capture_protocol.rs:557-610`), `render_output_capture_gles` (`gles_composite.rs:403-437`) | Unchanged checks. Captures render the same element list into their own texture through a **throwaway** tracker (age 0 = everything). They never touch the output's tracker (**R2**), and they never depend on planes. A capture also forces a wake (step 3 keeps the fast tick while captures are pending). |
| **Layout transactions**: old frame stays whole until all members answered or 200 ms passed | saved buffers and ghosts are *moved* out of `shm_buffers` (`layout_txn.rs:187, 363`); every path draws `shm_for` / `dmabuf_for` | **R3**: a damage-limited copy only ever writes into the *live* entry of `shm_buffers`. A saved or snapshot buffer is never written again. Because saving removes the live entry, the member's next commit finds none and makes a full copy. **R4**: every stored frame has a unique `instance` number; the GPU cache updates a texture in place only for the same instance. The 200 ms timeout keeps a wake source (step 3: fast tick while `layout_transaction_pending()`). |
| **CPU reference path** (`composite_shm_overlays`, `composite_shm_windows_only`, `look_gles.rs` GLES == CPU) | reads `CapturedShmBuffer::rgba` | `rgba` stays a complete, tightly packed RGBA frame at all times (**R5**); only how it is filled changes. `scene()` stays the one list both paths draw. The GLES side of `look_gles.rs` moves to the element path with the screen, so the comparison keeps covering what ships. |
| **Animations** come after transactions, are dropped on lock/blackout | `tick_look` (`motion_state.rs:44-93`) sets `redraw_hints.gpu` while moving | Unchanged. The tracker sees the geometry of an element change and damages old and new places itself. `motion_active()` keeps the fast tick (step 3) and later requests a redraw at each vblank (step 6). |

---

## 4. Steps

Ordered by gain for effort. Each lands alone with `verify.sh` green. Line counts are [E].
"Smoke" means the hardware checklist in section 6.3, because `wayland_drm.rs` has no
automated coverage beyond its pure helpers.

### Step 0. Counters, so that every later step can be measured (60-90 lines)

- **New** `src/perf_stats.rs` (pure, unit-tested): `PerfStats { wakes, ticks, frames_drawn,
  frames_skipped, shm_commits, shm_bytes_copied, shm_bytes_uploaded, base_uploads,
  tick_ns_total, frame_ns_total, frame_ns_max }`, `fn take_report(&mut self) -> String`
  (resets), saturating adds only.
- `HeadlessWaylandState` owns one (`pub(crate) perf`); `ShmTextureCache` gets
  `pub fn take_uploaded_bytes(&mut self) -> u64`.
- `wayland_drm.rs` `handle_one_second_tick` (`1030`): every 10th call, if
  `TRELLIS_PERF_LOG` was set at start, `info!(target: "trellis_perf", "{report}")`.
- Tests: counters saturate; report resets them.
- Saving: none. Risk: none (one `Instant::now()` pair per tick).

### Step 1. Damage-limited, fast `wl_shm` ingest (180-250 lines with tests)

The biggest CPU item. Also fixes the leak (finding 3).

- **New** `src/wayland_headless/shm_store.rs`, pure Rust (unit tests, Miri, mutants):
  ```rust
  /// A rectangle in buffer pixels, already clamped to the buffer.
  pub struct BufRect { pub x: u32, pub y: u32, pub w: u32, pub h: u32 }

  /// Which parts of a stored frame changed at each of its last updates.
  pub struct BufferDamage { seq: u64, recent: VecDeque<(u64, Vec<BufRect>)> } // at most 8 entries
  impl BufferDamage {
      pub fn record(&mut self, rects: Vec<BufRect>);          // seq += 1
      pub const fn seq(&self) -> u64;
      /// `None`: `seen` is too old (or from the future): treat everything as changed.
      pub fn since(&self, seen: u64) -> Option<Vec<BufRect>>;
  }

  /// Client damage → clamped buffer rectangles. `None` = copy everything.
  pub fn resolve_damage(raw: &[RawDamage], buf_w: u32, buf_h: u32, buffer_scale: u32,
                        plain_mapping: bool) -> Option<Vec<BufRect>>;
  ```
  Rules for `resolve_damage`: no damage requests → `None` (same as Smithay, and it keeps
  every existing test that attaches without damage unchanged); `Damage::Buffer` used as is;
  `Damage::Surface` multiplied by `buffer_scale`, and only if `plain_mapping` (buffer
  transform `Normal`, no `wp_viewport` source or destination), otherwise `None`; every
  rectangle intersected with the buffer (negative origins, `i32::MAX` sizes); empty ones
  dropped; more than 16 → one bounding box; all dropped although some were given →
  `Some(vec![])` (nothing changed).
- `CapturedShmBuffer` (`wayland_headless.rs:174-187`) gains `pub instance: u64` (the global
  counter that `revision` uses today: unique per stored frame, kept through in-place updates),
  `pub opaque: bool` (the format was `Xrgb8888`) and `pub damage: BufferDamage`. `revision`
  stays and is bumped on every update, so anything keyed on it keeps working.
- `ingest_surface_tree_buffers` (`1805-1887`): in the tree walk also
  `std::mem::take(&mut current.damage)` (always, buffer or not: this is the leak fix) and read
  `buffer_transform` and the viewport. In the `wl_shm` branch (`1866-1875`):
  ```text
  rects = resolve_damage(...)
  if let (Some(live), Some(rects)) = (self.shm_buffers.get_mut(&surf_id), rects)
     && live.same_layout(width, height, buffer_scale, opaque)   // else full copy
  { copy_rects(&buf, live, &rects); live.revision = next(); live.damage.record(rects) }
  else { full copy → new instance, damage history empty }
  ```
  `self.shm_buffers` only: never `saved_buffers`, never a snapshot (R3).
- `capture_shm_buffer` (`1692-1757`) becomes `copy_shm_rows(buffer, dst: &mut [u8], rects)`
  plus the bounds checks it has now. Per row of a rectangle: one
  `ptr::copy_nonoverlapping` from the pool into our row (no reference to client memory is
  created, which is what the volatile reads were for), then safe, vectorisable code on our
  own bytes: `for px in row.chunks_exact_mut(4) { px.swap(0, 2); if opaque { px[3] = 255 } }`.
  A full copy allocates with `vec![0; n]` (zeroed pages from the kernel, no extra pass).
- **Invariants**: R3, R4, R5. After any commit, `rgba` equals what a full copy would give,
  provided the client's damage covers what it changed (the same trust every compositor
  places in clients).
- **Tests**: unit tests for `resolve_damage` (scale 1 and 2, negative origin, `i32::MAX`,
  zero size, out of bounds, 17 rectangles, viewport and transform → `None`) and
  `BufferDamage::since` (gap, wrap of the ring, future `seen`). Headless e2e with a real
  client: (a) a commit that changes pixels inside and outside its damage shows only the inside
  change (break check: this proves the partial path runs); (b) new size → full copy;
  (c) attach without damage → full copy; (d) during a layout transaction the saved frame is
  pixel-identical before and after the member's partial commit; (e) 10,000 damage-only
  commits leave `SurfaceAttributes::damage` empty. The existing
  `tests/floating_over_tiled_e2e.rs` (a foot-like client that commits its cursor cell as
  damage, `:257-287`) already checks exact pixels and now runs through the partial path.
- **Risks**: a client that under-reports damage shows stale pixels (standard behaviour);
  the `Eq` derive on `CapturedShmBuffer` needs `BufferDamage: Eq`.
- **Saving** [E]: copy per spinner frame 23 MB of traffic → a few KB; 3-5 ms → under 0.1 ms.
  Full-window repaints get the faster row copy: [E] 2x.
- **Measure**: `trellis_perf` line: `shm_bytes_copied / shm_commits` falls from about
  11,700,000 to the damage size; `pidstat` (6.1).

### Step 2. Partial texture upload (60-100 lines)

- `ShmTextureCache::surfaces` (`gles_composite.rs:44`) becomes
  `HashMap<ObjectId, CachedShm { instance: u64, seen: u64, texture: GlesTexture }>`.
- `get_or_upload` (`64-88`):
  - same `instance`, `buf.damage.since(seen) == Some(rects)` → `renderer.update_memory(&texture,
    &buf.rgba, rect)` for each (the data argument is the whole frame, see 2.1);
  - same `instance`, `None` → one `update_memory` over the whole texture (still no new texture);
  - other instance, or any `update_memory` error → `import_memory` as today.
  Then `seen = buf.damage.seq()`. Count uploaded bytes for step 0.
- **Invariant R4** is what makes this safe when a transaction swaps a surface's saved and
  live frames under one `ObjectId`.
- **Tests**: `tests/look_gles.rs` (software EGL): draw, commit a partial change, draw again
  with the same cache, compare with the CPU frame and with a fresh cache; a second case
  that skips several revisions between draws (history gap → full update).
- **Risk**: `update_memory` waits for GPU reads of that texture to finish
  (`sync_lock.wait_for_all`, S `gles/mod.rs:1046`); Smithay's own shm path does the same.
  Watch `frame_ns_max`.
- **Saving** [E]: 11.7 MB upload and a texture allocation per frame → the damage; 1.5-2.5 ms
  → under 0.1 ms. After steps 1 and 2 the spinner case should cost [E] 1-3% of a core
  instead of 15-18%, with the GPU still filling the whole screen.

### Step 3. Wake on events; tick once per wake; slow tick when idle (90-130 lines)

- `HeadlessWaylandServer::wake_fds(&self) -> io::Result<Vec<OwnedFd>>`: duplicates of
  `display.backend().poll_fd()`, the listener and the capture listener.
  `XWaylandRuntime::wake_fd(&self) -> io::Result<OwnedFd>`: duplicate of its loop's fd.
- `register_event_sources` (`wayland_drm.rs:936-1027`): one
  `Generic::new(fd, Interest::READ, Mode::Level)` per fd whose callback only sets
  `state.client_activity = true`. **Remove** the 16 ms timer (`1005-1013`).
- Main loop (`1463-1479`):
  ```text
  dispatch(Some(runtime.next_tick_delay()))
  if client_activity || last_tick.elapsed() >= 16 ms { on_frame_tick() }   // drains the fds
  else { render_all_outputs() }                                            // input, vblank
  ```
  The 16 ms floor matters: without it a 1000 Hz mouse would run the whole tick 1000 times a
  second. Level-triggered sources are safe because the tick that follows always reads them
  (`accept` loops and `dispatch_clients`).
- Pure, unit-tested: `fn tick_delay(a: TickActivity) -> Duration`: 16 ms if any of `dirty`,
  `layout_transaction_pending()`, `motion_active()`, captures pending, unlock pending,
  deferred launches pending, a supervisor message not yet queued, wallpaper loading;
  otherwise 250 ms. `SupervisorBridge` gets `has_unsent()` so the "privacy change retried
  within 16 ms" promise (`wayland_drm.rs:288-289`) holds.
- Also: `wm_state()` once per tick, not twice (`291` and `576`); cache the client pid in
  `TrackedToplevel` when the window maps instead of a `getsockopt` per window per tick.
- **Invariants**: nothing that has a deadline shorter than 250 ms may be left without a fast
  tick condition; that list above is the complete set found in `pump_once`
  (`wayland_headless.rs:4238-4318`). Idle notifications, the stay-awake trigger file and
  child reaping tolerate 250 ms.
- **Tests**: `tick_delay` table test. Headless tests drive `pump_once` themselves and are not
  affected.
- **Risks**: a missed condition shows as something happening up to 250 ms late, never as a
  hang. Smoke checklist, especially lock from idle, `Super+N`, X11 apps, screenshots.
- **Saving** [E]: idle wakeups 62/s → about 4/s; idle CPU under 0.1%; client requests are
  handled when they arrive instead of up to 16 ms later.
- **Measure**: context switches over 10 s (6.1) with the desktop idle: about 625 → under 60.

### Step 4. Hidden windows: no redraw, callbacks about once a second (80-120 lines)

- `HeadlessWaylandState::surface_tree_is_presented(&self, root) -> bool`: lock surface while
  locked; otherwise layer surface, popup, X11 menu, or a window on a selected tag, or a
  member, ghost or leaving window of the presented layout.
- `ingest_surface_tree_buffers` (`1873`, `1882`, and the `dmabuf` branch `1858`): set
  `redraw_hints.gpu` only if presented.
- `send_frame_callbacks` (`1198-1219`): use Smithay's `send_frames_surface_tree(surface,
  &self.output, elapsed, Some(Duration::from_secs(1)), |_, _| presented.then(|| output.clone()))`
  for every root. New `send_overdue_frame_callbacks()` (only the hidden, overdue ones) called
  from each tick, so a hidden client still advances when nothing is drawn.
- **Tests** (headless, real client): a window on a hidden tag that commits in a
  frame-callback loop gets at most `1 + elapsed seconds` callbacks and sets no redraw hint; a
  visible one gets one per `send_frame_callbacks`; a window behind the lock is throttled; the
  lock surface is not. `tests/headless_wayland.rs:1006-1021` and `tests/xwayland_e2e.rs:62`
  use visible windows and keep passing.
- Keep in mind: `send_frame_callbacks` also releases superseded GPU buffers
  (`wayland_headless.rs:1216-1218`, queued by `retire_dmabuf` at `665`). That release must
  keep running after every drawn frame and must not move into the throttled path.
- **Risk**: a client that is wrongly classed as hidden animates at 1 Hz. The e2e tests cover
  each kind of surface.
- **Saving**: a spinner, video or build log on another tag costs [E] under 0.5% instead of
  the full 15-18%; nothing behind the lock screen drives rendering.

### Step 5. Output damage with buffer age, through Smithay elements (450-650 lines)

The structural step. GPU work per frame drops from the whole screen to what changed.

- **New** `src/gles_elements.rs` (same feature gate as `gles_composite.rs`):
  ```rust
  pub enum TrellisElement {
      Base    { id: Id, commit: CommitCounter, texture: GlesTexture, size: Size<i32, Physical> },
      Surface { id: Id, commit: CommitCounter, texture: GlesTexture, src: Rectangle<f64, Buffer>,
                dst: Rect, clip: RoundedRect, alpha: f32, y_inverted: bool, opaque: bool,
                changed: Option<Vec<Rect>>,          // output px; None = all of it
                programs: Option<Programs> },
      Shadow  { id: Id, commit: CommitCounter, paint: ShadowPaint, programs: Programs },
      Border  { id: Id, commit: CommitCounter, paint: BorderPaint, programs: Option<Programs> },
      Solid   { id: Id, commit: CommitCounter, rect: Rect, color: Color32F },   // privacy frame
      Cursor  { id: Id, commit: CommitCounter, texture: GlesTexture, at: Point<i32, Physical> },
  }
  impl Element for TrellisElement { .. }
  impl RenderElement<GlesRenderer> for TrellisElement { .. }
  ```
  - `geometry`: `Surface` = `dst` ∩ bounds of `clip` ∩ output; `Shadow` = `paint.bounds()`;
    `Border` = `paint.rect`; `Cursor` = sprite rectangle; `kind()` = `Kind::Cursor` for it.
  - `draw(frame, _src, dst, damage, _opaque)`: translate `damage` (relative to `dst.loc`) to
    output pixels and call the existing `LookShaders::draw_texture / draw_shadow /
    draw_border / draw_plain_ring`, each given one more argument `only: &[Rect]`. Inside
    `look/shaders.rs`, `damage()` (`113-127`) additionally intersects every part with `only`.
    The corner split and the three shaders stay as they are.
  - `damage_since(scale, commit)`: `Surface` → `changed` mapped into the element if `commit`
    is the previous one, else everything; `Border` → `paint.regions()` (the ring, not the
    window); others default.
  - `opaque_regions`: `Base` everything; `Surface` with `opaque && alpha == 1.0` → the
    non-corner parts (`corner_split`); otherwise none. This is what lets the tracker skip the
    wallpaper under windows.
- `ShmTextureCache` gains stable identities, pruned together with the textures:
  `HashMap<ObjectId, Id>` for surfaces, `HashMap<(NodeKind, ObjectId), (Id, CommitCounter,
  ShadowPaint | BorderPaint)>` for decorations (keyed by the node's first surface; the counter
  is bumped when the paint compares unequal; both paints already derive `PartialEq`,
  `look/paint.rs:19, 44`), one each for base (bumped on re-upload), cursor and the four frame
  strips. `CommittedDmabuf` gets a `seq: u64` stamped at commit (a new GPU buffer = whole
  surface changed).
- `gles_composite.rs`: `composite_frame_gles` (`255-318`) splits into
  `build_elements(renderer, cache, state, base_tex, privacy, draw_cursor) -> Vec<TrellisElement>`
  (front to back: cursor, privacy frame, scene reversed, base) and
  `render_elements(renderer, target, tracker: &mut OutputDamageTracker, age, &elements)
  -> Result<Option<(SyncPoint, Vec<Rectangle<i32, Physical>>)>, String>` that calls
  `tracker.render_output(.., Color32F::BLACK)`. `render_output_capture_gles` uses a fresh
  tracker and age 0 (R2). `render_window_capture_gles` is unchanged.
- `wayland_drm.rs`: `ActiveDrmOutput` gets `damage: OutputDamageTracker`
  (`OutputDamageTracker::new((w, h), 1.0, Transform::Normal)`) and `seen_epoch: u64`.
  `render_one_output` (`626-667`): use the age from `next_buffer()`; on `None` do not queue
  (the same buffer is returned by the next `next_buffer()`), on `Some` call
  `queue_buffer(Some(sync), Some(damage), ())`. Epoch change → new tracker +
  `reset_buffer_ages()` (R1). The same on `reset_buffers()` in `apply_screen_power` (`331`)
  and on session activate (`957-961`).
- `render_all_outputs` (`571-623`): frame callbacks are sent whether or not something was
  drawn, but at most once per refresh interval (keep `last_callbacks: Instant`; if a tick
  comes earlier, leave `dirty` set so the next tick does it). This is the guard against a
  client that commits without changing anything and would otherwise loop without a flip to
  pace it.
- `wayland_nested.rs` (`296-322`): same two functions with age 0 (draws everything, as
  today). Winit's buffer age can follow later.
- **Invariants**: R1, R2; element ids are unique within a frame and stable across frames;
  the element list is a pure function of `scene()`, the base frame, the privacy state and
  the cursor.
- **Tests** (`tests/look_gles.rs`, software EGL; all must hold with exact equality because
  both sides use the same shaders):
  1. *incremental equals full*: for each change (partial commit, focus change, pointer move,
     animation step with `set_motion_clock`, window open and close, privacy on and off, lock
     and unlock), draw scene 1 into texture A, change, draw scene 2 into A with age 1, and
     compare A with scene 2 drawn fresh;
  2. the same with two targets used alternately (age 2);
  3. nothing changed → `None`;
  4. a one-cell commit → damage inside that cell's rectangle;
  5. after an epoch change the result equals a fresh draw even when the test passes age 1
     (proves R1 does not depend on the swapchain).
  Plus the existing GLES == CPU comparison, now through elements. Headless unit test: the
  epoch moves at lock, unlock, blackout on and off, resize.
- **Risks**: an element whose `commit` is not bumped when its look changes leaves stale
  pixels; test 1 is the net for that, and `TRELLIS_FULL_REDRAW=1` (pass age 0 always) is the
  field escape hatch and the A/B switch for measuring. Tracker rounding: we work in physical
  pixels at scale 1.0, so there is none.
- **Saving** [E]: for the spinner, GPU fill from about 12 MP to a few thousand pixels per
  frame; pointer motion likewise (two cursor rectangles); `frames_skipped` counts commits
  that changed nothing visible. KMS gets damage clips, which is what panel self-refresh
  needs for selective updates (whether this panel does that is not known).
- **Measure**: `intel_gpu_top` render busy and memory traffic with the spinner running, with
  and without `TRELLIS_FULL_REDRAW=1`.

### Step 6. Redraw state machine; callbacks at vblank; no tick at all (250-350 lines)

- **New** `src/redraw.rs` (pure, unit-tested; the idea is niri's and Anvil's, the code is
  ours): `enum Redraw { Idle, Queued, WaitingForVblank { again: bool },
  WaitingForEstimate { again: bool } }` with `queue()`, `drawn(submitted: bool)`,
  `vblank()`, `estimate_fired()`, each returning what the backend must do
  (`Draw`, `ArmEstimate(Duration)`, `SendCallbacks`, `Nothing`).
- `wayland_drm.rs`: replace `dirty` / `flip_pending` with one `Redraw` per output. Queued
  redraws run once after `dispatch` returns. A frame with damage → flip → callbacks in the
  `DrmEvent::VBlank` handler (`984-993`). A frame without damage → one-shot timer at the
  estimated vblank (last presentation + refresh interval) → callbacks then. While
  `motion_active()`, each vblank queues the next redraw.
- Replace the fast-tick conditions of step 3 by deadlines: `LayoutTransaction::deadline()`,
  next idle-notification deadline, next deferred launch; one calloop timer re-armed to the
  earliest. The 1 s housekeeping timer (`1015-1024`) stays for reaping, the trigger files and
  the clock.
- **Tests**: table tests of every transition; property: `SendCallbacks` is returned at most
  once per `vblank()` / `estimate_fired()`.
- **Risks**: a lost transition freezes an output. Guard: the 1 s timer queues a redraw if an
  output has been `WaitingForVblank` for more than a second, and logs it.
- **Saving**: latency (a commit right after vblank is drawn at once and shown at the next
  vblank), exact pacing, zero periodic wakeups besides the 1 s timer.

### Step 7. `DrmCompositor`: cursor plane and direct scanout (350-500 lines)

- `ActiveDrmOutput::surface` becomes `DrmCompositor<GbmAllocator<DrmDeviceFd>,
  GbmFramebufferExporter<DrmDeviceFd>, (), DrmDeviceFd>`; `create_drm_output_for_connector`
  (`712-786`) builds it (`DrmCompositor::new(OutputModeSource::Static{..}, drm_surface, None,
  allocator, exporter, SUPPORTED_SCANOUT_FORMATS, renderer.dmabuf_formats(), cursor_size,
  Some(gbm))`). Rendering: `render_frame(renderer, &elements, BLACK, flags)`; if
  `!result.is_empty` → `queue_frame(())`; vblank → `frame_submitted()`. The tracker of step 5
  moves inside it; `reset_buffer_ages()` exists there too.
- `flags`: `FrameFlags::empty()` while locked or in blackout (section 3); otherwise
  `ALLOW_CURSOR_PLANE_SCANOUT | SKIP_CURSOR_ONLY_UPDATES`, plus
  `ALLOW_PRIMARY_PLANE_SCANOUT` once the next point is done.
- Direct scanout needs `underlying_storage` on `Surface` elements for GPU buffers:
  `CommittedDmabuf::buffer` (`wayland_headless.rs:211-222`) changes from `WlBuffer` to
  Smithay's `Buffer` (`Buffer::with_implicit`), which releases the `wl_buffer` when the last
  clone is dropped. `retire_dmabuf` and `retired_dmabuf_buffers` (`1216-1218`) then become
  "drop the clone"; the compositor holds its own clone while the buffer is on a plane, so a
  buffer is never released while it is being scanned out. Only plain nodes (fullscreen, no
  corners, `scene.rs:402-409`) can ever qualify.
- **Tests**: element tests for `underlying_storage`; the release-ordering e2e tests that
  exist for `dmabuf` buffers must pass unchanged. The plane paths themselves are
  hardware-only: smoke checklist plus a game or video fullscreen.
- **Risks**: the largest of all steps (driver behaviour, VT switch, DPMS, hotplug paths all
  change type). Land the cursor plane first, primary-plane scanout as a second commit behind
  `TRELLIS_DIRECT_SCANOUT=1` until it has run for a few days.
- **Saving** [E]: pointer motion costs no rendering at all; a fullscreen GPU client costs no
  composite pass (a 6 MP copy per frame saved).

### Step 8 (optional). Skip the CPU copy when nothing needs it

Upload from client memory with `import_shm_buffer` and fill `rgba` lazily, only when the CPU
path, a capture or a transaction asks. Requires holding the `wl_buffer` unreleased. Worth
doing only if step 0's numbers show full-window `wl_shm` repaints still matter after steps 1-7.

---

## 5. What could land tonight (each under about 150 changed lines)

1. **Step 0** (counters).
2. **Step 3** (wake on events, slow idle tick). Largest effect on an idle desktop and on
   latency; confined to `wayland_drm.rs` plus two small accessors.
3. **Half of step 1**: drain `current.damage` (stops the leak) and replace the per-pixel
   volatile loop with row copies. No behaviour change, about 50 lines, [E] halves the copy
   cost. The damage-limited copy itself, with its tests, is closer to 200 lines: first thing
   after tonight, together with step 2.
4. **Clock no-op**: `handle_one_second_tick` (`wayland_drm.rs:1031-1035`) marks the scene
   dirty whenever the clock text changes, although the clock is only drawn in the stand-in
   bar. Compare `base_frame()` instead, or check that stand-ins are shown. About 10 lines.
5. **`wm_state()` once per tick and cached pids** (part of step 3; about 30 lines alone).

Not tonight: steps 5-7 change what reaches the screen and need the incremental-equals-full
tests first.

---

## 6. Measuring on the live machine

### 6.1 One minute, no code changes

Workload A (content only): in one terminal `while :; do printf '\r%s' "$RANDOM"; sleep 0.04; done`.
Workload B (title too): `while :; do printf '\033]0;%s\007' "$RANDOM"; sleep 0.04; done`.
Idle: nothing running, pointer still.

```sh
P=$(pidof trellis-comp)
pidstat -u -p "$P" 5 6                       # %CPU, six 5 s samples
grep ctxt /proc/$P/status; sleep 10; grep ctxt /proc/$P/status   # wakeups per 10 s
sudo intel_gpu_top -s 2000                   # Render/3D busy %, IMC read/write MiB/s
sudo turbostat --quiet --show Busy%,PkgWatt,GFXWatt,PkgTmp -i 5 -n 6
sudo perf top -p "$P"                        # which symbols: capture_shm_buffer? memcpy in iris?
```

**A against B on `dev` settles finding 1**: if B costs clearly more than A, title changes
were rebuilding the base frame, and the look change alone removes that part.

### 6.2 With step 0

Start the session with `TRELLIS_PERF_LOG=1`; every 10 s one `trellis_perf` line in the
compositor's log. Expected movement per step:

| Step | Counter | Before | After |
|---|---|---|---|
| 1 | `shm_bytes_copied / shm_commits` (workload A) | about 11.7 M | damage size, a few K |
| 2 | `shm_bytes_uploaded / frames_drawn` | about 11.7 M | damage size |
| 3 | `wakes` per 10 s, idle | about 625 | under 60 |
| 4 | `frames_drawn` with A on a hidden tag | about 250 | 0 |
| 5 | `frames_skipped`; GPU busy % under A | 0; whole-screen | above 0; near idle |
| 7 | `frames_drawn` while only the pointer moves | about 600 | 0 |

### 6.3 Smoke checklist for steps that touch `wayland_drm.rs`

Lock and unlock (key and idle), blackout on and off with a window animating, screenshot of
the screen and of a window, `Super+N` over a terminal, close a tiled window among three,
tag switch with a spinner on the hidden tag, an X11 app with a menu, VT switch away and
back, screen off by idle and wake by key, monitor hotplug, `trellis-reload`.

---

## 7. Not verified

- No profile was taken. All times and percentages are arithmetic from byte counts.
- Whether the measured terminal changed its title with the spinner (6.1 decides).
- Where the measured 24 frames per second come from. It may simply be the program's own
  rate; the timer's period is 16 ms plus the handler's run time, which also lowers the cap.
- glibc's behaviour for the repeated 11.7 MB allocation (fresh pages each time or reused).
- niri's exact throttle value and cosmic-comp's structure were recalled, not re-read.
- Whether the panel supports selective self-refresh, and how many planes i915 offers here.
- Step 7's constructor arguments were read from Smithay's signatures, not compiled.

## Measured 2026-12-30 (0.1.0.r604)
- Widgets: 4.8 % of one core before, 1.0 % after rectangles and chart lines stopped asking every pixel (45 s each).
- Compositor: 3 to 5 %. No hot spot: about 43 wake-ups a second while a terminal animates, about 1 ms each, spread over many
  small things. What every tick does although nothing changed: `stat` of two trigger files (`chat.trigger`, `awake.trigger`:
  inotify instead), formatting the clock, exporting the window state, preparing shaders. Belongs to plans/loop.md ("changed only").
- Finding names in a profile of the packaged program: the unstripped one of the same build has the same build id; `perf` gives
  file offsets, `nm` addresses (add the difference of the text segment).
