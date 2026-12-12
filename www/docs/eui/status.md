# What works today

This page is the honest one. It is kept current by hand, and if it disagrees
with the repository, the repository is right.

Everything below is produced by a command you can run:

```
cargo test --workspace                                     # the client and protocol tests
cargo test -p eui-proto --test size_budget -- --nocapture  # the wire numbers
cargo run -p xtask -- conform                              # every vector of spec/09
cargo run --release -p xtask -- bench                      # the budgets; exits 1 on a miss
```

## Built and tested

**`eui-proto` — the wire format.** Encodes and decodes every construct in
[the wire format specification](/docs/wire-format): frames, batches, all twenty
ops (`DefGradient`, protocol 6, is the twentieth), the 64-byte style record, flat subtrees, values, handlers.

- No dependencies. Everything this crate touches came off a network socket, so a
  dependency here would be attack surface we did not write and cannot fuzz on
  our own schedule.
- `#![forbid(unsafe_code)]`.
- 102 tests: 13 round-trip, 8 byte-level vectors, 4 size budgets, 4 manifest,
  5 frame-walking, 1 that watches the allocator,
  **65 rejection cases**, plus two bulk tests that throw 40 000 mutated and random buffers at
  every entry point and require that none of them panic.
- Clean under `clippy` with `indexing_slicing`, `panic`, `unwrap_used`,
  `expect_used` and `arithmetic_side_effects` all denied — the decode path
  cannot panic by construction, not merely by inspection. The deny is written
  at the crate root of `eui-proto`, `eui-tree` and `eui-vm` (outside their
  tests), not left to the workspace's `warn` and a CI flag, because the
  platforms differ in what a panic costs: on the desktop the decoder, the tree
  and the VM run in the worker process, and a panic kills the worker; on iOS,
  Android, the web and under `EUI_SANDBOX=0` they run inside the application,
  under `panic = "abort"`, and a panic a server can reach closes the app.

**`eui-tree` — session state.** The five define-once tables (atoms,
styles, colours, chunks and, since protocol 6, gradients), the node arena
with a free list, and `apply` for every op in the wire format.

- Every reference — style, atom, colour, chunk, node id — is checked against
  the tables *before* anything is placed, so an invalid node deep in a subtree
  leaves nothing behind. So are an id used twice within one subtree and a
  node past the depth limit, which used to be found halfway through placing
  and left the placed half live with no parent — enough to have the resync's
  `Mount` refused as a duplicate and the session closed.
- Node, depth, atom-byte and chunk-byte quotas are checked before the memory
  they bound is allocated; inline chunks have one 8 MiB total for a page and
  all its islands. Subtree removal is an iterative walk, never a recursive
  drop, and a `Mount` that finds nothing live gives the arena's high-water
  slots back.
- A batch is applied by value: atom strings, prop values, inline chunks and
  subtrees are moved from the decoded frame into the tree, not copied. Atoms
  are held once, shared with the reverse index that used to keep a second
  copy of each. The node-id index hashes with a seeded folded multiply rather
  than SipHash — seeded because the ids are a server's to choose.
- A failed op poisons the session until the next successful `Mount` — the
  transport's own recovery — so no per-batch snapshot is needed.
- 49 tests, plus 2 of the hasher, including a random op stream that must keep the arena's live
  count equal to a fresh walk of the tree after every step.

**`eui-theme` — theme resolution.** Roles and scale indices to concrete
values, per `spec/05-theme.md`, which is now normative.

- OKLab/OKLCH conversions, gamut clipping by chroma reduction, WCAG contrast.
- Contrast is met **by construction**: after the per-mode lightness targets
  are assigned, each specified pair is nudged apart until it passes. A test
  drives 300 random seed pairs and the corner cases through all three modes
  and asserts every pair in the spec's table; none fail.
- The `EUIT` theme document, encoded and decoded; unknown keys are an error,
  because a content-addressed document has no version skew to be lenient
  about.
- `check_style` rejects a style record whose indices run off a scale, so a
  bad index is a rejected batch rather than a surprise at paint time.
- **The defaults are Tailwind UI's** (2026-09-24): the text scale is
  `text-xs` … `text-4xl` exactly (16 on 24 at `base`, where it was 15 on 22),
  `radius_md` is 8, each shadow is the two layers of `shadow-sm/md/lg` with
  their spread, and the seeds are indigo-600 and Tailwind's gray. Resolved,
  the light palette lands within ΔE 2.4 (OKLab ×100) of gray-50, white,
  gray-100, gray-200, gray-300, gray-500, gray-900 and indigo-600/500/700 —
  `border.strong` alone sits at 5.2 from gray-400, which fails the 3:1 the
  contract wants of it. A test holds each role to its tolerance and prints
  both palettes. The light `accent.hover` now lightens, and backs off until
  `accent.on` keeps 3:1 on it.
- 26 tests (25 in `tests/resolve.rs`, 1 unit).

**`eui-layout` — the layout engine.** One algorithm, `spec/04-layout.md`,
now normative.

- Flow (`row`/`column`) with wrap, grow, shrink, gap, every `justify` and
  `align` value including baseline; a bounded freeze loop for min/max
  conflicts, so a pathological set of constraints costs eight passes rather
  than a hang.
- `stack` with z ordering, a one-shape `grid`, `scroll` with clamped offsets,
  and a `list` that **does not measure rows it cannot see** — a thousand-row
  list shapes about a dozen.
- Two phases: `measure` is memoised per frame and pure, `arrange` runs once
  per node. Hit-testing honours stacking order and every clip the painter
  applies (`scroll`, `list`, `overflow: clip`), and skips what the painter
  culls — a node whose box misses its clip, with everything under it — so a
  hit visits what is on screen rather than the whole tree. A stack's paint
  order is kept from the layout rather than sorted per hit.
- A frame whose only change is a scroll offset moves the boxes under the
  scroller instead of laying the tree out again (`Layout::scroll`, 04 §7);
  a virtualised list, a popover under the scroller, or any other change
  falls back to the full layout, and a test compares the two box for box.
- The per-node maps (the measure memo, resolved styles, glides, placed
  rows) hash with a multiply-rotate hasher of the crate's own rather than
  SipHash; the painter's text cache uses it too. Still no dependency beyond
  the other EUI crates.
- Text shaping is behind a trait; tests use a fixed-pitch stand-in so the
  goldens pin exact pixels.
- 43 golden tests, and 2 unit tests for the hasher.

**`eui-text` — shaping and rasterisation.** Over `cosmic-text`, the one
third-party dependency on the CPU side of the client: shaping is the part of
text that must not be reinvented.

- Six faces embedded — Inter regular, medium, semibold and bold, JetBrains
  Mono, Noto Sans Symbols for the hearts and arrows a text face lacks — all
  OFL, the Inter faces all from the rsms/inter 4.1 release (4.001). Medium and
  semibold arrived on 2026-09-24; until then `font_weight` 1 and 2 matched the
  nearest of regular and bold, and the wire's four weights drew as two. They
  cost **837 044 bytes** embedded (417 300 + 419 744, `include_bytes!`, so
  the binary grows by exactly that), and **140 KB** more over the wire where
  the faces are brotli-compressed together (four faces 438 008 bytes, six 578 320,
  `brotli -q 11` on the concatenated files: most of a second Inter weight is
  the first one again). The embedded faces are now 2.17 MB of the binary. The
  font database is built by hand from those six files and **never touches
  the system's fonts** — a test asserts the count is exactly six. The first
  version of this code used the convenience constructor and loaded 779
  faces; the same text would have shaped differently on every machine, and
  the installed font list would have been visible to a server.
- **Font roles.** An application may supply faces of its own: `DefFont`
  binds a role — the `font_family` byte — to faces named by asset hash, and
  the client fetches them from its own origin, checks the bytes against
  their own name, reads the family out of the face's own tables and shapes
  the role in it. Roles 0 and 1 are sans and mono and may be replaced for
  the session; 2–9 are the application's. A role nothing bound, a face that
  has not arrived, and a face that will not parse all draw in sans, so a
  font is never what stops a page being drawn. Nothing about this widens
  what the client connects to: a face from a font service is fetched by the
  *server*, once, and re-served from the application's origin.
- A bounded shaping cache keyed by `(text, font, width, clamp)`; layout
  measures a run under several constraints per frame and shapes it once.
  The key holds the *role*, so rebinding one drops what was shaped under it.
- Glyph rasterisation at a device scale behind an opaque key, for the
  renderer's atlas. The atlas is the cache: the bitmap is made, lent to the
  packer and dropped, where `cosmic-text`'s own cache kept a second copy of
  every glyph at every scale the session had seen, and never let go of it.
- The pointer's shape is held while a hover is owed. It comes from the node's
  style, and a `local` hover handler is what puts a beam there — so every
  batch, which restores the style the server last sent before diffing against
  it, wiped the preview. The hover re-runs at the next paint, so between the
  two the node wore the server's style and the window drew the arrow: a beam
  flickering under a pointer that never moved, on every update of a page that
  updates. The pointer has not moved, so the shape has not changed; while the
  hover is unsettled the answer is the last one worked out. Focus already had
  this repair on the same path (`hover_relight` beside it), and the cursor did
  not.
- And the hover is anchored on the node's **name** rather than on its slot,
  which is the other half of the same symptom. Holding the shape while a
  hover is owed repaired the frame the client knew was unsettled; it left the
  one it did not know about. `pointer.over` was an arena index, and `replace`
  frees the subtree it replaces before grafting the new one back over the
  slots it freed — LIFO against a pre-order walk, so a row rebuilt in place
  hands its first child's old slot to the new row and moves every id along
  one. The pointer was then resting on a freed slot, where the walk up the
  tree found nothing and answered the arrow, or on a **sibling**, where it
  answered for a node the pointer was never on. Nothing re-settled either
  until the hand moved. The anchor is now 01 §2.7's owner and the server's
  id, re-found once per batch on the page's path and on an island's: found,
  the index is re-pointed and **nothing is emitted**, because the same node
  under a pointer that did not move owes no events — a `hover()` here would
  put a `pointer_move` on the wire per batch for any page that handles one,
  and a server that answers it with a batch is a loop with no bottom; gone,
  the hover is left owed and the last shape stands until the paint settles
  it. It took a wire-visible bug with it: the hover settled at the next paint
  used to send `pointer_leave` naming whichever node had taken the slot.
- Line clamping appends the face's own `…`, shaped at the text's size, and
  drops trailing glyphs of the last line so the mark fits inside the width it
  was given — otherwise the one line that says "there is more" would be the
  one line that overflows (04 §3).
- 27 tests (26 in `tests/shape.rs`, 1 unit), one of which lays out real
  glyphs through `eui-layout` and one of which shapes a word at each of the
  four weights and finds four faces.

**`eui-render` — the renderer.** One shape, one pipeline, one draw call per
scissor region.

- Everything on screen is a rounded rectangle: a box's fill and border, a
  divider, a glyph textured from the atlas. The fragment shader anti-aliases
  from the signed distance to the edge, so boxes, hairlines, borders and
  glyphs share one instanced pipeline over `wgpu`.
- Glyphs are rasterised on demand into a single R8 atlas, shelf-packed, grown
  once to 2048², and emptied and packed again when that fills — before, the
  next glyph was drawn as nothing until a rescale. The frame that empties it
  is painted once more, so no quad names where a glyph used to be.
- Pictures go into an RGBA atlas of their own, 2048², which tracks what
  changed as rectangles: a video's frame is uploaded, and sent across a
  worker's pipe, as its own texels rather than the 8 KiB rows it sits on.
- A blur's textures are made a multiple of 128 px a side and kept while
  the blurred region moves or resizes within that, with their views and
  bind groups; a sliding panel no longer makes all of them again each frame.
- Compiled scene modules are capped at 32 per window process, least
  recently drawn dropped first with its pipelines; the source is kept, so a
  scene that names one again compiles it afresh.
- Quads are snapped to device pixels at paint time; `scroll` and `list`
  become scissor rects; anything outside its clip is culled before it reaches
  the GPU; virtualised rows paint their box and shape no text.
- A `scene` renders into a target of its own, with a depth buffer of its own,
  and the list carries one textured quad that samples it. So the pipeline
  above keeps `depth_stencil: None` whatever an application draws, and the
  scene inherits the corner radius, the opacity, the scissor and the page
  transition from a quad its shader knows nothing about. An inlined 3D pass
  would have had to reimplement every one of those inside each shader a
  server wrote.
- Off-screen targets can be read back, so the renderer is **tested by its
  pixels** on a machine with no display: clear colour, box placement, corner
  radius and border, text ink confined to its rect in the text role's colour,
  scroll clipping at the pixel, stack z order.
- A shadow is one quad per layer of the scale, each grown by its spread and
  then its blur, the corner radius following the spread; a negative spread
  tucks the layer under the box, and a pixel test reads back that the row
  above a `shadow.lg` card is the bare surface and the row below is not.
- A canvas **fill** (03 §1.1, kind `5`, 2026-10-12) is the one thing not
  built from quads: the painter rasterises the outline with `zeno` — the
  scaler swash already brought into the client for glyphs, so it adds no
  crate to the binary — into the glyph atlas, cut to the canvas's clip and
  into tiles of at most 256 device px, each drawn as a textured quad like a
  glyph. Points are placed to the quarter device pixel relative to the
  mask's corner, so a row of noteheads is one rasterisation per phase rather
  than one per note. The binary's size was not measured before and after.
- 91 tests (17 unit, 74 in `tests/render.rs`). Shadows, images, canvas paths and canvas fills each have one now; what is
  still not covered is a scene's pixels, deliberately — `spec/09-conformance.md`
  §11 pins the verifier's verdicts and the frame's structure, and says in as
  many words that a scene's pixels are not a conformance surface.

**`eui-client` — the client.** Three parts kept apart so two can be tested
without the third.

- The **driver**: session, layout, input dispatch and painting, with no
  window and no socket. Dispatch is spec 06's one walk — the nearest handler
  on the path from the hit node to the root, no bubbling. Clicks are a press
  and a release resolving to the same handler; typing edits an `input`
  locally and commits on `Enter` or blur; the wheel scrolls the nearest
  `scroll` or `list` and clamps; dark mode re-resolves the theme with no round
  trip. 120 tests.
- **DevTools** records desktop driver snapshots on request. Run
  `python3 tools/devtools/record.py demo.euitrace eui https://eui.solisoft.net`
  with a client from this checkout. Load the result in
  `tools/devtools/index.html` to inspect bounds, focus, event categories
  and paint times, compare frames and generate a Rust assertion. The
  offline viewer uses the tree's owner and node IDs. The trace omits
  content and payloads, but contains interaction timing. It is local to
  the client and adds nothing to the wire protocol.
- The **transport**: a WebSocket over TLS on its own thread, binary frames
  only. `ws://` is refused unless the **host** is `127.0.0.1`, `localhost`
  or `[::1]` *and* somebody asked for it — `EUI_ALLOW_INSECURE_LOOPBACK=1`
  on a desktop, or, in a page, the browser's own answer to whether the
  document itself came from loopback, which nothing the document contains
  can forge. A host and not a prefix: `ws://localhost.evil.example/` passes
  a `starts_with` and is somebody else's server, which is what the check
  used to be and what `dial.rs` now refuses. 01 §1 used to add "in a debug
  build" and no client ever obeyed it — every measurement in this
  repository is a release binary on loopback — so the rule now says what
  bounds the risk instead.
- The **window**: winit in `ControlFlow::Wait` over a wgpu surface. There is
  no render loop; a redraw happens when a frame arrived, the viewer acted, or
  the OS asked. Compiled, not yet exercised on a display.
- **wgpu 30** (2026-10-13, from 23; naga with it, MSRV 1.87). Checked on
  x86-64 Linux: the workspace and the `wasm32` client pass `clippy -D
  warnings`, and the renderer's 74 pixel tests, the verifier's 46 vectors
  and `eui-client`'s 41 unit tests pass unchanged. macOS, Windows, Android
  and iOS have only CI's build to speak for them. On a display it has been
  run on Hyprland (Wayland, Vulkan): the demo gallery drew, played its
  video and sound, and was dragged through a resize — which is how a
  resize fault was found and fixed (CHANGELOG, Fixed). One vector changed
  and why: naga 30's parser now checks a return type itself, so `return
  1.0;` from a `vec4` function is a parse refusal rather than a validation
  one, and the "parses but is invalid" vector uses a constant index past
  an array's end instead. The upgrade also took `paste` out of the tree,
  and with it one of the four `cargo deny` exceptions. **It costs 0.79
  MB**: the client is 19.21 MB stripped (fat LTO, one codegen unit)
  against 18.42 MB for the same tree on wgpu 23. By symbol, naga grew from
  858 KB to 1.23 MB, wgpu-core by 154 KB, and `ash` and `gpu-allocator` by
  45 KB together, while `wgpu` itself shrank by 69 KB — 527 KB of GPU
  stack in all, the rest spread thin. Measured twice: the first pair read
  4.5 MB because a build beside it on the shared server relinked one
  binary with ThinLTO into the same `target/`, which its `.text` gave
  away.
- **End to end**, over a real socket against the example counter server:
  Welcome, Mount, a click leaving as an event of under 40 bytes, the new
  value coming back, a resync that restores the server's state, and a forged
  event that the server refuses; and an upload's backlog, counted against a
  server that stops reading until the socket drains. 3 tests.
- **Which build it is** (2026-09-27): `eui --version` prints
  `eui 0.7.1, protocol 7, commit 6563617`, from one stamp baked in by
  `build.rs` (the protocol read out of eui-proto's source, and held to the
  constant by `the_stamp_names_the_protocol_this_build_speaks`). The stamp is
  also one run of bytes in the file, so `scripts/install.sh` and
  `install-macos.sh` read it out of the build they replace and the one they
  fetched, and say old and new, without running a binary that might predate
  `--version` and open a window. 2 tests.
- **A resize is followed, not waited out** (2026-09-28): the size goes to
  the server at the next paint when none went in the last 32 ms, then every
  32 ms of a drag, one at a time until the server answers (01 §3). It used to
  go 50 ms after the resize *stopped*, so a view laid out from the width
  stood still for the whole drag; a server render of `site` is 4–7 ms, so
  that wait was the delay. 3 tests, and the worker test beside them.
- **A view can leave widths to the client** (2026-09-28). Two layout bugs
  had forced views to compute pixel widths on the server, which follow a
  resize one round trip at a time and so move in steps: `max_width` was
  applied after text was measured (a paragraph measured on one line, drawn
  on three), and a row stretched across a column was measured with its
  width only bounded, so a `flex-1` child in it was measured at 0 px and the
  row took a word-a-line height (8 578 px for `site`'s hero at 1 100 px).
  Both follow CSS now (04 §2, §4.1); `site` is written in `w-full`,
  `flex-1` and constant caps, and reflows on every frame. 3 tests; the first
  and the last fail on the 0.7.0 engine.

The end-to-end run found a protocol mistake on both sides: a re-mount after
`Resync` was repeating definitions, and the client was answering a rejected
batch with an `Error` frame — which is fatal. Both fixed; `spec/01` §4 now
says so explicitly.

**The Soli integration.** `lang/` gained a cargo feature, `eui`, off by
default. On, it adds the `router_eui(component, handler, view)` builtin and
the `/_eui/session/<component>` socket; off, none of it is compiled and the
binary builds exactly as before.

- An EUI component *is* a LiveView component — same registry, same frame
  lock, same worker channel, same `{event, params, state}` handler. The only
  additions: a view action returning a tree as plain data, a converter that
  interns atoms and styles per session, a tree diff, and a binary socket that
  validates every client event against the tree it last sent before it
  becomes a handler call.
- `examples/demo-app` holds three components as a Soli app — the counter,
  a todo list (keyed rows, a text field, checkboxes that report which item
  they belong to through the node's props), and a 10 000-row table sorted by
  `MoveChild` — plus `eui_builders.sl`, a catalogue of widgets composed from the
  primitives: buttons in four variants, checkbox, switch, badge, card, tabs,
  spinner, toast, dialog, field, form, table header and rows. Nothing native.
- Measured against a **debug** `soli`: ten thousand rows mount in about 2 s
  and paint in about 50 ms as 423 quads; a non-virtualised paint would be
  around 200 000.
- Forty end-to-end tests start the real `soli serve` and drive it through
  the real client transport: the counter's clicks leave the same nine nodes
  with the same ids and a resync carries Soli's state; the todo toggles a row
  in place by prop, adds a keyed row from a typed field, and clears three
  rows leaving the fourth's id intact; the table mounts ten thousand keyed
  rows and re-sorts them by moves.
- Touched in `lang/`: `Cargo.toml`, three `#[cfg(feature = "eui")]`
  insertions in `src/serve/mod.rs`, one builtin in `router.rs`, and the new
  `src/serve/eui/` module. `src/live/`, `src/template/`, `src/vm/` and
  `src/interpreter/` are untouched.

**Budgets, enforced.** `cargo run --release -p xtask -- bench` measures
what `spec/10` promises and exits non-zero on a miss. It found two: a
per-node byte budget that had been set without counting the cell text, and a
scroll step over ten thousand rows at 4.7 ms against a 2 ms budget. The
second was real, and the fix was structural — a virtualised list is now
placed arithmetically, so a row outside the window costs nothing: no style,
no measure, no rect. The step went from 4.7 ms to about 0.3 ms, and a
full layout of the table from 1.6 ms to about 0.15 ms. Along the way:
`clear_all_dirty` walks only dirty paths (760 µs → 60 ns), the shaping cache
no longer allocates on a hit, and the per-frame layout reset no longer
memsets a per-node style cache.

`cargo deny check` passes with three tracked exceptions — unmaintained
`ttf-parser`, `rustybuzz` and `instant`, under cosmic-text and notify (a
fourth, `paste`, left the tree with wgpu 23) — each with its reason and the condition that ends it in
`deny.toml`. It is a CI job now, and the first run of it earned its place:
a live advisory against `rustls` 0.23.43 (RUSTSEC-2026-0285, TLS 1.3
handshake messages accepted across encryption-level boundaries) had landed
in the stack that spec 01 §1 makes the whole client rest on, and the file
that would have said so was being run by whoever remembered. Fixed by the
bump it asks for.

Five `cargo fuzz` targets exist — frame decoding, session apply, theme
documents, layout, and the shader verifier — and want a nightly toolchain
to run. They had never run in CI either; `fuzz.yml` now gives each ten
minutes a night and twenty seconds on a pull request that touches the
crate under it, and carries the corpus between runs. The in-tree
hostile-input tests still run on every `cargo test`.

It was red every night from its first on 2026-09-21 to 2026-09-27, for two
reasons, and neither had been looked at. The four eui-proto targets never
built: their crate sits inside the repository's workspace without being in
it, and cargo refuses that, where eui-shader's crate had always declared a
`[workspace]` of its own; now both do. And the shader verifier's target had
found a real bug on 2026-09-25 — three thousand `(` overflowed the stack of
the thread verifying the module, because naga's WGSL parser descends once
per level and bounds only braces. In the client that thread is the worker,
so a hostile scene ended the session instead of being refused. The verifier
now measures expression nesting on the source before naga sees it and
refuses past 32 (11 §2.1); the fuzzer's input is a vector, and so are seven
shapes of nesting at 3 000 levels on a 256 KiB stack, which overflowed with
the check taken out, and the same seven at 32 levels inside 63 braces, which
still reach the parser.

**`eui-shader` — what a scene's module must be.** The second verifier, and
the second exception to "no code from the network".

- It proves three things before the window compiles anything, and claims no
  more: the module terminates in at most 4 096 steps per invocation — the
  same number as the VM's fuel, deliberately — it reaches nothing but the
  uniform block the client hands it, and it has the shape the client
  compiles.
- Every loop's trip count is read off its own constants. A bound taken from
  a uniform is refused, because a uniform is a number the server sends
  *after* verification.
- Around forty vectors and a fuzz target, all of which decide without a GPU.
- Expression nesting is capped at 32, counted on the source before naga
  parses it, because its parser recursed into a stack overflow on deep input.
  That is the point: a scene's pixels are not a conformance surface, and its
  verdicts are.
- What it does not prove is written down in `spec/11-shaders.md` §6 rather
  than left implied — chiefly that the driver's own shader compiler runs in
  the window process on input the server chose, and no arrangement of
  processes moves it.

**`eui-vm` — local handlers.** The only code a client runs that it did not
ship with, per `spec/07-bytecode.md`, now normative.

- A chunk is a tiny stack machine: integers, booleans, strings, the root
  node's props as local state, `set_text` and `set_prop` on nodes, `emit` to
  queue a server event. No I/O, no clock, no allocation beyond its operand
  stack. The `Host` trait has ten methods and nothing else is reachable:
  `atom`, `load`, `store`, `set_text`, `set_prop`, `set_style`, `emit`,
  `set_mode`, `go_back` and `set_scene_uniform`.
- The verifier decodes every instruction, checks that every jump lands on an
  instruction boundary, and proves the stack depth along every path before a
  chunk runs once. A run has 4 096 units of fuel; a type error or an
  exhausted budget aborts it and nothing is sent.
- Chunks arrive inline in the session (`DefChunkBytes`, ≤ 64 KiB), so no
  asset endpoint and no HTTP client were needed for this step.
- On the Soli side a local handler is a small statement language —
  `state.count += 1; value.text = str(state.count)`, `if … else`,
  `self.style = @hover`, `emit("…")` — compiled by the server to a chunk;
  the counter's `+` increments its local copy, rewrites the value, and *then*
  tells the server, which confirms or corrects on the next batch. Every
  catalogue button uses it for hover and pressed states, and the end-to-end
  test watches the style id change under the pointer with no frame sent.
- 16 VM tests; the driver runs a local handler with no round trip and stays
  silent when a chunk fails verification; the Soli end-to-end counter uses
  one.

**`eui-score` — the score engraver, native.** The catalogue's `score()`
engraver (`eui_builders_score.sl`, below) ported to Rust function for
function, so lang can call it instead of interpreting it: the same
Emmentaler outlines and TeX Gyre Schola letters (`data/`, the same
numbers the Soli tables were written from; the letters packed in
`letters-schola.bin`, with TeX Gyre Pagella's and Termes' beside them for
a source that names them, score #1028), the same spacing, breaking,
stem, beam, slur, tuplet, dynamic and page rules, the same MIDI and PDF
writers. 10 024 lines since protocol 11 (6 482 before it); `serde_json` its
one dependency, for the font data.

- Held to the Soli engraver, not to a description of it: the golden files
  (`tests/golden/`, 6.6 MB) are what the Soli engraver drew for the 26
  pieces of `tests/corpus/` — 5 455 paths on a 900 px screen and the 108
  bands they are cut into, 29 A4 pages and 5 462 paths on them, a MIDI
  file and a PDF each — and
  `the_corpus_draws_as_the_soli_engraver_drew_it` requires every path, and
  every band's top and height, to agree to the hundredth of a pixel and
  the MIDI and the PDF to the byte;
  `what_the_soli_engraver_refuses_this_refuses_in_the_same_words` holds its
  44 refusals to theirs, character position included. Both pass — but for
  four pieces where it follows LilyPond instead and five sources it now
  reads, named in the tests and in the protocol 11 entry below. The last
  difference to go was rounding: Soli's `round(2)` rounds the shortest
  decimal that reads back as the number, so 22.884999… is 22.88 there and
  22.89 under `(v * 100).round()`, and two PDFs differed by that digit.
- Measured 2026-10-13 on one machine, on the exposition of Beethoven's
  Fifth (12 systems, 10 518 paths at 900 px), best of ten
  (`examples/timing.rs`) against one run of the Soli engraver under the
  same `soli`: engraving **1.9 ms** against 338, drawing **2.4 ms**
  against 639, the MIDI file **1.4 ms** against 182, and the PDF of its
  A4 pages in 47 ms.
- What the playhead costs. A system of the full score is one canvas,
  **267 KB** of paths as JSON, and lighting a note used to recolour its
  paths inside it — so every tick that lit a new note (seven in eleven, at
  ten a second) sent the system again, and the window rasterized it again;
  the picture fell behind the sound and a Stop waited behind the ticks.
  Now a band is a stack of its plain canvas and, laid over it, a canvas of
  what is lit: a tick sends **3.5–8.9 KB** and the system none
  (measured 2026-10-13, Beethoven, full score). Screen pages are no longer
  numbered in the music — the pager says which page it is, and the text
  face's 4 lost its hairline diagonal at that size; A4 pages are
  numbered as LilyPond numbers them, and the PDF in its footer.
- What a drag costs. A note dragged on the first violins is an event per
  frame — one every 30 ms — and handling one is about 60 ms on the server
  (13 ms the handler, 25 ms the editor's view, the rest the state's 674 KB
  and the encoding). The socket is read one event at a time, so the moves
  queued: the note was still moving 1.1 s after the hand let go. lang now
  folds the moves already waiting into the last one (06 §2), and the last
  answer arrives **12–24 ms** after the release (measured 2026-10-13
  through a confined worker, a move every 8 ms for a second).
- In the score editor, on the same piece's flute part (handler, then view,
  in `soli` with and without the builtins, 2026-10-13): a drag step's view
  **13 ms** against 59–65 — the Soli engraver's band cache already spared
  it most systems — and a note written 42 + 18 ms against 101 + 63. What
  is left is the editor's own model in Soli: the drag's first step spends
  42 ms keeping an undo copy, with either engraver.
- Every public function runs under `catch_unwind`: the engraver indexes
  structures it has just built, and the workspace's no-panic lints are
  allowed at its root with that reason written there, so a fault is a
  refusal and not a dead worker.
- lang calls it through `eui_score_layout`, `eui_score_bands`,
  `eui_score_midi` and `eui_score_pdf` (lang's `serve/eui/score.rs`), and
  the catalogue takes that road when the builtins are there and engraves
  in Soli when they are not. That half is written and builds against this
  checkout through the local `[patch]`; lang's pin (`5bf0354`) predates the
  crate, so it is not in a released `soli` until the pin moves.

**A render with no session, and what a session costs.** `GET
/_eui/view/<component>` on the Soli side answers
`application/vnd.eui.frames` — the exact frames a fresh socket would have
sent, `Welcome` and the batches through the first `Mount`, with a strong
`ETag` over the body and the `Cache-Control` the component declared. A
component opts in with `router_eui(..., {"static": "public, max-age=60"})`,
which is refused alongside `{"session": "required"}` because a static view is
rendered for nobody.

The numbers behind it, measured against `examples/eui-site` on 2026-09-19:
a socket costs **50–60 kB of resident memory per reader who is doing
nothing**, linear to 400 sessions, and does not come back promptly when the
socket closes. The page is 4 799 B on the wire, so the server holds about
twelve times the page per reader — the previous tree plus the four interned
tables. Six hundred *distinct* one-shot renders of the same page, each at a
different viewport so nothing could be reused, moved resident memory by
**4 kB in total**. The bytes are the socket's own: compared frame by frame,
the batches are identical and only the `Welcome`'s session handle differs,
which is sixteen zeroes here because this body is everyone's.

**A session that adopts the tree instead of re-sending it.** 01 §2.6, and the
reason it exists: without it the first interaction on a fetched page
re-mounts it, and `start_over` takes the tree, the layout, focus, every
scroll offset and anything half-typed with it — a reader partway down a page
clicks something and is returned to the top. The client offers the BLAKE3 of
the batches it holds as a third `Hello` resume tag; Soli renders `connect` as
it would have anyway, compares, and either sends a `Welcome` and nothing else
or sends the frames it just rendered. One render either way. Verified against
a live server: 4 799 B fetched over HTTPS, the socket answers
`Welcome.start = Adopted` and no `Mount` follows. `PROTOCOL_VERSION` was 5
(6 since the space scale's half steps, below);
the six language SDKs need no change, because they negotiate `min(client,
ours)` and can only receive the offer if they serve §2.4, which none do.

**And the socket session got its pictures back.** The tab's `fetch` — the
half of a connection that goes and gets bytes, kept apart from the socket
because it outlives it — was made for the no-socket page above and for
nothing else: a session that dialled was left with `fetch: None`, so
`pump` found nothing to hand the hashes to and every picture on every live
page arrived as an empty box, from 2026-09-19 to 2026-09-22. It went
unnoticed for three days because the headless tool fetches for itself and
drew them all — and because the tool, driven through a scenario, did not
fetch either, so a mail opened by `SNAPSHOT_DRIVE` reported `assets=0/0`
and looked like the bug it was being used to find. Both are fixed: the
fetcher is the connection's from the moment the socket opens, and the
snapshot's drive loop asks for assets after every frame the way a window
does. Measured on the gallery, whose first paint names two pictures: the
window before, `EUI_TRACE=1`, zero `asset … fetched` lines; after, two.
`SNAPSHOT_DUMP` now prints a picture's `src` beside it, so an empty box can
be told from an asset that never came.

**And the shell now says when there is no session.** A typed `https://host`
is normalised to `wss://host` at one door, because somebody copying their
browser's address bar writes the first and it names the same origin; the
manifest's `entry` then completes the path. So a tab served entirely over
`GET /_eui/view/<component>` — no socket, nothing held for the reader —
showed `wss://eui-site.solisoft.test/_eui/session/site` in the bar and
nothing to say it was not connected. `Link::Static` existed and
`link_word` deliberately returned `None` for it, on the reasoning that there
was no fault to report: true, and not the question. It is `page` now, beside
where `reconnecting` and `offline` go, and it goes when a socket is dialled.
The rule moved out of the method into `link_word_of` so that all five states
are one vector rather than something only a standing tab can be asked.

**Session resume on the Soli side** (01 §4.1) is built, as of 2026-09-20.
`lang/src/serve/eui/` answered `Start::Fresh` on every reconnect, so a dropped
wifi hop was a fresh mount and the reader went back to the top with nothing
focused. It now mints a handle per EUI session, keeps the last sixty-four
unacknowledged batches, and answers `Resumed` with only what that client
missed — no `connect`, no resync, no tree.

Three things in it are worth keeping written down. The handle used to be a
digest of the cookie session, which names the **person**: two tabs of one
reader share a cookie, so nothing could tell them apart and there was nothing
to look up. It is minted per session now. The handle is also a bearer, so it
is not the whole of the check — a resume requires the same cookie and the same
component, or sixteen bytes would be enough to be handed somebody else's tree.
And the encoder is no longer dropped when the socket goes: that single line is
what made every reconnect a fresh mount, since the encoder holds the interned
tables and the tree the next batch diffs against. A sweep frees it when the
two-minute grace runs out. This paragraph said the work was blocked on the
pinned protocol revision long after that stopped being true.

**Islands** (01 §2.7) are specified and half built. A node carrying `island`
takes its content from a session of its own, so a page can be a cached
render with one corner that is not; the node's own children show until that
session speaks, which makes an older client, a failed session and a stale
cache all degrade the same way — to *out of date* rather than to a hole.
Nothing is added to the wire. Soli's half is done: a session address may
carry a query (`?for=1042`) and it arrives as `connect` params.

**The tree's half is done too, as of 2026-09-20**, and it is the half the
design turns on. `Node` carries an `owner`; `Session` holds one set of
interned tables per island beside the page's; `text_of`, `style_of` and every
reference checked while a batch is applied resolve through it; and the arena's
id index is keyed by `(owner, id)`. That last one is not a detail — it is the
enforcement. An island's encoder starts at 1 like any other, so a page and an
island both define atom 1, style 1 and node 1, and a shared table would answer
the second with `Redefined`. Keyed by owner, both live, and an island naming
one of the page's nodes finds nothing at all: 01 §2.7's "no id it sends can
name a node it did not create", held by the shape of a map rather than by a
check somebody has to remember. `apply_region(owner, batch)` grafts under the
node carrying the prop and touches nothing else, and puts `applying` back on
every road out, including the error ones — leaving it set would have the whole
session resolve the page's ops against an island's tables. Eight islands a
page (`MAX_ISLANDS`), and a batch for an owner nobody handed out is refused.
One arena, one layout, one paint: neither the layout engine nor the painter
learns that islands exist.

**And the client's half, the same day.** `Driver` finds the nodes carrying the
prop, refuses any path that is not an absolute one on this origin, opens one
session per *distinct path* — query and all, because the query is what tells
the application which island it is rendering — stops at eight, applies an
island's batches under its owner, and answers `owner_of` so that an event
raised inside an island goes to that island's socket rather than naming a node
the page's server never created. `island_ended` releases nothing: 01 §2.7's
"leaves the page alone" is the vector the whole feature rests on, since a live
part that could take a still page with it would make every island a liability.

`crates/eui-client/tests/islands.rs` exists now — it was the one file `spec/09`
named that did not — with fifteen vectors now, eight more in
`eui-tree/tests/apply.rs`. The refusal worth naming is `//host/path`: a
protocol-relative URL is a different origin *and* starts with a slash, which
is exactly how the obvious spelling of that check lets it through.

An island's events go to their own queue rather than the page's, tagged with
the owner that owes them — `take_island_pending()` beside `take_pending()`,
kept apart rather than tagged inside it so that an island's event cannot reach
the page's server by being forgotten about. Writing the vector for it found a
real bug three crates away: the **layout's** style cache was keyed by style id
alone, so an island's style `1` was served the page's, and a box asking for
80×20 came out 400×0 with nothing anywhere saying so. Both style caches take
the owner now.

**And the sockets, which is the rest of it.** A `Tab` holds an
`IslandSocket` per island beside the page's connection — which the page may
not even have, since this is exactly the case where it has none. `pump`
drains each one into `apply_region`, dials the ones the tree asks for that
are not open, shares a socket between two islands naming one path, and hands
`take_island_outbound()` back to the connection that owes it. The address is
built from the page's own origin plus the path, here rather than taken from
the tree: §2.7 allows a path and nothing else, so nothing the tree says can
decide where a socket connects.

It reaches the worker, so the protocol grew four requests — `IslandsWanted`,
`OpenIsland`, `IslandFrame`, `IslandEnded` — two payloads and one status
field — two since islands learned to close, below. `island_outbound` is a field of its own rather than a tag inside
`outbound`, for the same reason the driver keeps two queues: a separate field
has to be read to be sent, and so cannot become the page's by being
forgotten. `Backend::take_island_outbound()` is one drain rather than a
return value on each call, because an island's event can come out of an
`Input`, a `Paint` or its own frame, and a path that must be remembered at
three call sites will be forgotten at one of them.

§2.7's one `MAY` is taken: an island is not opened until its node has been
laid out **and is on the glass**, so a comment thread below the fold on a page
nobody scrolls costs what the rest of the page costs, which is nothing. Not
laid out is not the same as not there — a node the layout has not reached has
no rect at all, and opening a session for it would be guessing — so both wait,
and both are asked again on the next pump, because a scroll that brings one
into view is a frame and a frame is a pump.

**Islands close, and their slots come back.** An audit found that nothing
ever removed an island: `open_island` pushed a set of tables and a root and
nothing took either back, so the ninth island a long session ever opened was
refused however few were open, and each dead slot held a whole set of tables.
Worse, the window's socket outlived its host: after a page `Mount` the next
island frame was grafted under whatever node had been given the host's arena
index. Now `Session::close_island` releases what the island grafted (the
page's own children under the node stay), drops its tables and frees its
slot for the next; `prune_sets` does the same for an island whose host was
released, before anything can be grafted onto the host's index, and a frame
for it afterwards is refused. The driver closes an island the tree stops
asking for, and reports every island it ended on its own account through
`take_islands_ended()` — the second status field — so the window drops the
socket before it opens another that may be given the same owner. An island
whose socket ended keeps its slot while its node stands, since that is what
draws the content it left; it used to be offered straight back and redialled
on every pump.

What is left is an end-to-end run against a Soli server serving one, which
`soli_e2e` is the place for and which no CI has a server to do.

Interaction over plain verbs — a `POST` carrying one event — was specified in
an earlier draft and is deliberately **not** being built: it answers the same
question as islands from the other end, and two ways to do one thing is
worse than either.

**Assets and images.** `GET /_eui/asset/<blake3>` on the Soli side, from a
process-wide content-addressed store: an image in a view is a file path,
hashed and served immutable, so a client caches it forever and nothing on
the path can substitute it. On the client, a deliberately small HTTP/1.1
reader over TLS — status 200, one `Content-Length` body, no chunked
encoding — verifies the hash before anything is decoded, decodes PNG, JPEG
and WebP, and
packs images into an RGBA atlas beside the glyph atlas. An image with no
explicit size takes its intrinsic size the moment it arrives. Chunks defined
by hash go through the same path. The todo's header carries an avatar that
the end-to-end test fetches from the real server.

The store has a budget now, 128 MiB a session (spec 10, *Assets*): a
picture is held once, as the pixels the sheet takes — no more than 1024 on
a side — with its PNG or JPEG file let go once they are decoded, and past
the budget what the page no longer names goes, least recently used first. A
fetch is capped at what is left once the named assets are counted, and
abandoned on its `Content-Length` when it will not fit. Before, every
picture a tab had ever shown stayed resident twice, file and full-size
pixels. Decoded sounds and moving pictures are held only while a node names
them, under session totals of their own (256 MiB and 192 MiB).

Decoding is off the thread that paints: two threads, started before the
worker locks itself down, take pictures, sounds and moving pictures, and
what they make lands at the next tick with only the nodes that show it
measured again. Fetches go four at a time per origin, and a server that
goes quiet for 15 seconds is given up on and asked again.

**The catalogue, second half.** `eui_builders.sl` now composes 491 builders
widgets from the primitives: buttons in four variants with local states,
checkbox, switch, badge, chip, card, stat, tabs, segmented control,
accordion, stepper, breadcrumb, pagination, progress, skeleton, spinner,
toast, banner, empty state, dialog, sheet and drawer, popover, tooltip,
menu, toolbar, navbar, sidebar, tree view, code block, field and form,
table header and rows, avatar and image. A `gallery` component shows them
all on one page; its end-to-end test mounts it through Soli, moves the
segmented control, swaps accordion sections and opens and closes the sheet.

**A spinner that spins, and a button that shows it is working.** The
style record's next byte is `animation`: `spin` turns everything painted
for a node about its centre, one turn per 1.2 s, and the window wakes for
frames only while such a node is on screen; the catalogue's `spinner` is a
three-quarter arc on a canvas that spins. The feed's `Load 5 000 more` is a
`loading_button`: a local handler reveals the spinner and changes the label
the instant it is pressed — and the effects of a local-then-server handler
are **provisional** now (spec 07 §6): the client puts the old values back
the moment the server's answer arrives, before applying it, so a server that
confirms sends the change and one that does not sends nothing, and the
client agrees either way. What it keeps to put back is one entry per node
and field — the oldest value, which is the server's — and at most 4 096 of
them: it kept every step, a copy of the whole text per keystroke, until a
batch came, which against a server that sends none is never. The scrollbar's thumb fills its strip under the
pointer and while dragged.

**Memory, measured on the feed** (release client, the machine's 1.5×
window of 1230 × 1390): 131 MB resident, 104 MB proportional, at rest with
five thousand cards on the tree; the empty counter costs 85 MB resident,
32 MB proportional — Mesa, LLVM and the Vulkan driver are most of it, and
shared. The client's own data: 33 MB for the 96 000 nodes of five thousand
cards (about 345 bytes a node: 136 in the arena, the rest in the vectors
and strings each node owns), 5 MB more after the first paint, 3 MB after
scrolling through all of it, 35 MB more for the next five thousand. The
node is where the next frugality work goes.

**What fifteen thousand cards taught.** Loading the feed past 250 000
nodes made the client refuse the batch, ask for a fresh tree, refuse that
too, and show nothing. Three things changed: the node limit is a million
(136 bytes a node in the arena — a hostile server can cost a desktop about
140 MB, not more), a refused *resync* now ends the session with an `Error`
naming the reason instead of looping, and Soli says on its console when a
view exceeds what a client accepts. A big update also streams now: the
server sends slices of a thousand ops and the client paints between them.
Measured at the server, the seconds of "Load 5 000 more" are Soli itself:
building ten thousand cards in the interpreter (cached now, per card),
converting the tree and diffing it; the client applies a thousand cards in
30 ms.

**Why a like cost half a second.** Three things in the Soli side of a
render were proportional to the whole tree, not to what changed: the view's
value was serialised to JSON before conversion, the previous tree was
cloned before the diff, and the keyed diff searched the sibling list for
every child — quadratic in five thousand cards. Now the value is converted
directly, the previous tree is diffed in place, keys go through a map, and
a keyed child whose view value is *the same hash object* as last render
(the feed keeps its cards in a cache) is kept behind an `Arc` — neither
walked nor compared, its subtree size cached so even counting the tree
costs only the fresh part. A like on 5 000 cards: convert-and-diff 520 ms
→ 21 ms in a debug build, 2.2 s → 44 ms on 10 000; the round trip is now
mostly the view (130 ms debug, about a tenth of that in release). The
contract, documented with `router_eui`: a keyed node hash returned
unchanged is assumed unchanged.

**A feed, for the performance check.** `examples/demo-app`'s `feed`
component: ten posts to start with (`Load 5 000 more` adds five thousand), a
third with a picture, in a virtualised list whose rows now carry their own
`item_height` — two card heights, one addition per row per layout, only the
visible cards measured. 96 000 nodes; a scrolled frame is half a
millisecond of layout and paint in a debug build. Scrollers overflowing
their box wear a real scrollbar now: a thumb to drag, a track that pages.
Along a row, a paragraph's automatic minimum is its longest word, so it
wraps before it squeezes an avatar; a `width: 100%` obeys its `max_width`.

**Seen on glass.** On 2026-09-07 the gallery opened in a real window for
the first time — Hyprland on Wayland, an AMD GPU at 1.5× — and every widget
answered: segmented control, select, slider, pickers, accordion, typing
into fields, scrolling. Two things only a screen could show: the renderer
asked wgpu for downlevel limits, whose 2048 px texture cap a high-DPI
window exceeds on its first frame (now the adapter's own limits); and a
page taller than the window needs to say so — the gallery's page is a
`scroll` now, the way a browser's viewport would be.

**One artefact, no browser.** `soli desktop build --eui <component>` — with
a soli built with `--features eui-desktop`, which links the client crates
into the runtime — produces the usual desktop executable, but at launch the
server runs on a thread and the embedded client opens the component in its
own window. The loopback gate is armed with a session only that client
holds, presented as a cookie on every request; the publisher key is
generated per install and never bundled. The window was written here
without a display: it is the same `App` the `eui` binary runs, under test
headlessly, and the desktop path runs headless with
`SOLI_DESKTOP_NO_WINDOW=1`. A defeat to record: the plan said such an
artifact would fall from 80 MB to about 15. Measured, the `demo-app`
artifact is 96 MB (80 with a runtime built without Soli's default
features); the window costs 12 MB and the rest is the Soli runtime and
its database. `soli desktop build --no-db` (or `--db-url` for a database
elsewhere) drops the database from the artifact and from the launch: the
feed as a desktop app is 76 MB and starts no database process. Getting to
15 MB means a runtime built for an offline app, which is open work — and
now a measured one. `cargo bloat --release --features eui-desktop --bin
soli --crates` on 2026-09-08 puts 45 MB of `.text` in the 78 MB binary,
and the shape of it says what a slim build could and could not do:
**`solilang` itself is 10.2 MB** of that, the interpreter and its
builtins, before any dependency. Then 4.4 MB of `std`, 2.0 MB of
`openssl-sys` (pulled in by SSH), 3.5 MB of window (naga, wgpu, winit,
rustybuzz, skrifa, the client crates), 1.3 MB of accessibility (zbus and
its AT-SPI adapter), and a tail of 388 crates worth 9 MB — spreadsheets,
PDF, images, the language server, the terminal UI, S3, mail, three SQL
drivers.

That build now exists. Six of those — `soli deploy` and its vendored
OpenSSL, the spreadsheet class, the PDF class and its signatures, S3, the
mailer, the language server — became cargo features in Soli on
2026-09-08, all on by default, and a runtime built without them plus the
database clients and the code-graph grammars is **46 MB** where it was 61
(78 with the default set). Fifteen megabytes for six features, and the
remainder is not more of the same: the interpreter is 10 MB of machine
code before any dependency, the application's own server needs its HTTP
stack, and the window needs wgpu, a shader translator, text shaping and
the accessibility bridge. **15 MB is not reachable by subtraction**, and
this page will not keep printing it as a target. The artifact that
follows from it was built and booted the same day: the feed as a desktop
application, `--no-db`, is **52.6 MB** where the same thing with the
default runtime was 76.

**The manifest, signed and pinned.** `GET /.well-known/eui` is a record
(spec 01 §2.1, keys fixed now) signed by the publisher's Ed25519 key. The
client verifies it before opening a session, refuses a protocol it cannot
speak, pins the key on first use and refuses a changed key without a
rotation the old key signed. Soli signs with a key it generates into
`config/eui_publisher.pkcs8`; `eui_capabilities(...)` in `routes.sl` says
what to ask for and `eui <url> --allow ...` what the person grants. A
capability prompt in the window asks in the person's words, once, with a
padlock in the address bar that opens the answer again afterwards.

The eleventh capability is `net.open`, and it is the only one that hands
something *outside* the client: a node carrying an `https:` address opens it
in the person's own browser when they click it (03 §3.5). Their act and
never the application's — no op opens an address, no event reports one, the
host is named before the opener is called, and exactly one scheme is
accepted, because a platform opener is a URI dispatcher and `file:` is a
scheme. What it costs is written down rather than discovered: a token in the
address links this session to the identity the person browses the web with,
and no allowlist closes that (08 §8.1).

**Notifications.** `eui_notify("Nouveau message", "Ana : on déjeune ?",
{ "tag": "thread-7" })` in a Soli handler raises a real notification on the
machine the window is on — `notify-send` on Linux, `osascript` on macOS, and
a line on the error output anywhere else. It is a new op (`0x2C`, 02 §5.2),
the only one that names no node, and the `notifications` capability is the
whole of the gate: nothing in the tree asks for a notification, so there is
nothing else to refuse. Four to a batch, refused past that. Nothing comes
back — not shown, not clicked, not dismissed — and clicking one brings the
window forward and tells the server nothing. The `notify-send` that waits
for that click is one per tag — a notification that replaces another stops
the older one's wait — and at most sixteen at once, the oldest stopped
first; they used to pile up, a process and a thread per message, on daemons
that keep a notification with an action until it is dismissed. A notification goes to the
session whose handler called it; `eui_wake` is how the other windows are
given the chance to notify themselves.

**Accessibility.** The client exposes its tree through AccessKit — AT-SPI
on Linux, UIA on Windows, AX on macOS — with the mapping of spec 03 §6:
click handlers are buttons named by their text, editable nodes are text
fields, text is a label, the rest are groups. The tree is built only when
an assistive technology asks, and refreshed after a paint while one listens
— only a paint that changed the tree, its layout or the focus, which the
driver counts, so a spinner turning under a screen reader rebuilds nothing;
its focus and click actions become the same inputs Tab and Enter produce.
`--no-default-features` builds without it.

**Editing.** Fields have a caret and a selection: click and drag, arrows
by character and by word, Home and End, Backspace and Delete, select all,
copy, cut and paste through the system clipboard (the `clipboard` feature,
on by default). Glyphs now carry their byte range, so the caret sits on a
real cluster edge and a click lands on the nearest one; a field scrolls
its text to keep the caret in view. A paste is the person's act and reaches
the application as typing; the driver itself never touches the clipboard.

**Input methods.** The window allows an IME exactly while a field has
focus and anchors the candidate window to it; a composition in progress is
shown in the field and reported nowhere; the commit arrives as one
`text_input`. A field's `change` fires only when its value differs from
what the server last had.

**Conformance.** `spec/09` now says what conforming means and where each
vector lives; `cargo run -p xtask -- conform` runs the workspace suite,
clippy with warnings denied, and the Soli end-to-end suite when
`EUI_SOLI_BIN` is set.

**Shadows and transitions.** A record's `shadow` paints a grown, offset,
black quad under the box per layer of the scale, faded across the blur in the fragment stage;
`transition` (the last reserved byte of the 64, now spent) names a `motion`
index — five of them now, `fast 100` to `slowest 1000`, the top two for a
thing arriving over a distance rather than a control changing state — and a
node whose style changes to such a record eases its colours and opacity from
the old ones. The driver keeps a clock, the window switches to
`WaitUntil` for the next frame only while something animates, and the
catalogue's buttons fade between their hover and pressed states.

**Charts.** `canvas` paths are in (spec 03 §1.1): five kinds — polyline,
rectangle, area, circle, arc — that the renderer draws with the one quad
pipeline it already has, a rotation added to the vertex stage so a segment
is a capsule and an arc a fan of them. Soli resolves the colours before
encoding. The catalogue's `chart_line`, `chart_area`, `chart_bar`,
`chart_donut`, `chart_candle` and `chart_gantt` build the paths server-side;
the gallery shows all six. Each one answers the pointer without a round trip:
boxes over the drawing carry local handlers that light the column under it and
fade in a value chip, and the donut's legend writes the reading into the hole.
The candlestick scales to the extent of its lows and highs rather than to a
top, and the Gantt runs its bands across the rows rather than down the
columns; neither needed a byte of client.

**Keyboard focus, and the widgets that needed it.** The client walks `Tab`
order itself — editable fields and anything with a `click` handler, in
document order, with the one exception 03 §3.1 now carves out: a focused
node carrying `typing` is *sent* `Tab` and `Shift+Tab` instead, because a
terminal or a code editor means the tab character by them, and
`Ctrl+Shift+Tab` is the one chord nothing may claim so there is always a way
out. It draws the focus ring for keyboard and server focus only,
turns `Enter` and `Space` on a focused button into the `click` they stand
for, and drops focus on `Escape`. On top of that the catalogue gained
`select` (a dropdown the server opens and closes), `slider` (drag or click to
set, arrows to nudge once focused), and one calendar engine behind `date_picker`,
`datetime_picker` and `date_range_picker`. The gallery's end-to-end test
picks an option, drags the slider and nudges it from the keyboard, picks a day,
turns a month and selects a range.

**A data grid, not a printout.** `table_header` and `table_row` still draw
the 10 000-row invoice list. `data_grid` is the same columns as a tool: the
header sits outside the virtualised list (sticky without sticky), a click
selects a cell, a second click on an editable one puts an `input` in it, a
header click sorts by `MoveChild`. The gallery shows eight invoices; its
end-to-end test sorts by amount and edits a client. A list that fits its
rows no longer swallows the page's wheel — the scroller under the pointer
is the one that can still move in that direction (03 §3). A sticky header
inside the scroll is still out — layout §9 has no sticky. Column resize was
recorded here as out for the same reason, and that was wrong: what a local
handler cannot do is set a width from `pointer_move`, which is a limit on
*latency*, not on capability. A server-driven drag has always been available —
`split_pane` uses one — and the slider used one until `track` (03 §3.4) gave
it the other answer: a declared prop the client resolves itself, drawing every
frame from its own value and reporting one `change` per step rather than one
round trip per mouse position.
What column resize still needs is the re-emitting of every row's styles that a
width change touches, since a table is rows with per-cell widths rather than a
grid with tracks.

**Needle, a player that is nobody's copy.** `examples/demo-app`'s
`music` component searches a catalogue, opens an artist or a record and
plays a track: a field at the top, a rail of what the search found, one
detail pane, a bar at the bottom, and on a window under 720 px the rail
and the pane take turns. It is drawn out of roles, not brand colours —
`surface`, `text`, `accent`, `border` — so the viewer's own mode is the
app's, and the one literal colour anywhere is the record's own hue: a
number taken from its name gives the band behind it, and the same number
draws its sleeve on a `canvas`, five arcs and a label, for every record
that has no picture of its own. One that does gets it: the server fetches
the catalogue's artwork with Soli's new `HTTP.download`, crops the middle
square, re-encodes it — the picture is cut down to the size the node draws,
which is a re-encode either way — and names the file like any other picture, so the client still
speaks to no one but its own origin (01 §2.2). The welcome page opens on
four records asked for by name, sleeves and all, when a catalogue is
configured: `/browse/new-releases` answers 403 to an application
registered since November 2024, and search's `tag:new` — which does
answer — returns the world's fortnight, whose Hebrew and Korean titles
this client has no face for and paints as tofu. Three things move,
and only three, because 03 §5 animates colour and opacity and nothing
else: the band keeps its key across records, so switching one morphs its
hue over `motion.slow`; a row's highlight fades under the pointer from a
local handler, no round trip; and the disc in the bar wears `spin` for
exactly as long as something is playing.

The catalogue is Spotify's when `SPOTIFY_CLIENT_ID` and
`SPOTIFY_CLIENT_SECRET` are in the app's `.env`, and a generated one
otherwise, so the sample runs configured with nothing. Those two are the
client-credentials grant, which has no browser step and no callback at
all. Playing on a device the person already has open is Spotify Connect,
which is *their* account rather than the app's, so the top bar's
**connect account** opens the consent screen — the server spawns the
browser, because this is the server's own flow to finish; a client can be
handed an address now (`net.open`, 03 §3.5), but only one the person clicks
themselves — and the two ordinary routes in `spotify_controller.sl` finish
the authorization code exchange. The `state` parameter is derived from the
client secret rather than kept between the two requests, and the refresh
token is handed to the person to paste into their launcher rather than
saved, because `Cache` is SoliKV and `File` is jailed to an application
folder that, in a desktop build, is a directory under `/dev/shm` that
dies with the process: there is nowhere durable for that process to put
a secret, and pretending otherwise would have been the wrong lesson.

The tree can carry a sound — 03 §7's `audio` node — and a record in
`public/music` really plays: the file is an asset like a picture, the
client decodes it in the worker, and `time_update` four times a second
is the only clock this application has, so that bar advances because the
sound does. `level` (03 §7) rides that same tick and carries how loud the
sound has been since the last one, which is what a `vu_meter` draws. It is
measured on the source before the viewer's own volume is applied, and that
is not an implementation detail: measured one line later it would be a
readout of the viewer's volume knob, and a zero would report that they had
muted. `peak_is_before_the_viewers_own_gain` is the test that says so. Spotify's own catalogue never plays here, because the Web
API returns metadata and never audio to anyone. What it offers instead
is a device to play *on*, so Needle lists them, marks the one it is
asking, and can start one of its own on this machine — `librespot`, 41
MB and no window, rather than the several hundred megabytes of the
official client. Closing the window stops that speaker: the session
posts a `disconnect` to the component before it tears down, and what an
application started on the way in it can stop on the way out.

Every pane was rendered off-screen while it was written; three
end-to-end tests search and open a record, play a file from the machine
and watch the bar follow it, and light a card under the pointer to check
it goes out again — including when a frame arrives while it is lit,
which is what used to leave a wall of them on.

**What the window weighs, by mapping.** Measured on the standalone
client with the feed open, release, PSS (what the process really costs,
shared pages divided among their sharers): 63 MB. Of it, 32 MB is
`libLLVM` — loaded by this machine's AMD Vulkan driver (Mesa's RADV
links it), touched through its relocations, ours only in the sense that
we opened a GPU device; 8 MB is the binary's own text, 10 MB heap and
6 MB anonymous are the client (atlases, session, transport), 5 MB the
Vulkan driver itself. The GL backend used to be initialised alongside
Vulkan and brought Mesa's gallium and a second LLVM mapping; the window
now asks wgpu for the primary backends only, and on Linux makes a GL
instance only when none of them gives an adapter (a virtual machine whose
GPU is virgl has OpenGL and no Vulkan). `WGPU_BACKEND` chooses outright. The worker beside it is
17 MB. RSS reads higher (97 MB) because it counts every shared page
whole.

**Windowed lists (04 §7.1).** A `list` with a `count` has rows the tree
does not hold: the client lays out `count` rows from a `heights` prop
(one integer per row, `item_height` where absent), places the children it
has by their `row`, paints nothing for the rest, and asks — `window
[first, last]`, once a scroll has landed, once per range — for the rows in
view plus a viewport of margin. The feed does this now: five thousand
more posts arrive as five thousand integers and a badge, the server holds
one window of cards (and prunes its card cache to a few windows), and the
tree stays at a few hundred nodes whatever the count. The client asks
for two viewports of margin, once the scroll has been still for 120 ms
(a request a frame was a server render a frame), and paints the rows it
does not have yet as placeholders, so a fast scroll shows where the cards
are rather than a blank. Forty thousand
posts had cost 1.4 GB across the two processes — 30 KB a card on the Soli
side, mostly the interpreter's hashes, 6.5 KB on the client; they now
cost the client 160 KB of heights and the server a window.

**The desktop's palette, followed (05 §5).** The theme is resolved on the
client from roles, so a desktop that publishes its colours can be followed
exactly. Omarchy is the first: the window reads the current theme's
`colors.toml` (`~/.local/state/omarchy/current/theme`), maps background,
foreground, accent, the surfaces and the four status colours onto the
roles — hover and active accents derived in OKLCH, `on` colours by
contrast — and hands them to the driver as overrides on top of the
application's theme, the palette's own light or dark as the mode — in
that mode only: the app's own light/dark switch takes the viewer to the
theme's colours for the other mode, and back to the desktop's. The
directory is watched with inotify, so switching the theme from Omarchy's
menu recolours every open EUI window at once, no wakeups otherwise. The
server never sees a colour; it sees the mode, as the next viewport.
`EUI_DESKTOP_THEME=0` leaves the application's theme alone. macOS and
Windows accent colours are not read yet.

**Installing an application (01 §2.1).** An EUI application is an address,
and an address is something you have to have somewhere to type. A manifest
that publishes an `icon` can be put in the desktop's own launcher instead:
`eui --install <address>`, or the arrow beside the padlock in the address
bar, writes a `.desktop` file and a PNG on Linux, a bundle in
`~/Applications` on macOS, and a Start menu shortcut with an `.ico` on
Windows. `--uninstall <app id>` takes it out again, `--installed` lists
what is there, and the tick the arrow becomes does the same from the
address bar.

Nothing is packaged and nothing is downloaded: the entry runs the client
with the application's address, so an installed application is the session
it always was and updating the client updates every one of them at once.
The icon is fetched as a content-addressed asset and checked against the
hash the publisher signed — which matters more here than anywhere else,
because everything else a session draws is inside a window that says whose
it is, and this is a tile in a dock with nothing around it. An application
without an icon is not installable rather than being given the client's
own: a launcher full of identical pictures is worse than an absent button.

The `icon` field made the manifest a version 2 record. A manifest without
one is still written as version 1, byte for byte what it always was, so
every record signed before this still verifies; a decoder is told which it
is reading by the version byte and never guesses from the field count. On
the Soli side the whole of publishing one is a PNG at `public/icon.png`,
or `eui_icon("...")` for a file kept somewhere else.

**Light or dark, before the first frame (05 §5).** Which of the two the
machine is in is asked once, before any driver exists, and every driver
is built in it — so the first `Hello` carries the right mode and a server
never renders a light page for somebody sitting in the dark. It used to be
asked after the tabs were open: a driver is born light, the correction
reached only the tab that happened to be active, and every tab opened
afterwards — a typed address, a link, a reload — started light again with
nothing to tell it otherwise. Linux hid that, because the Omarchy palette
is handed to each new tab and carries a mode with it; on macOS the shell
came up dark, you opened an application, and it was light from then on.
A change now reaches every open tab rather than the front one, which is
what a background session's server was missing.

Where the platform will not answer, the desktop is asked. winit reports a
theme on macOS, on Windows and in a page, and on no Linux backend at all —
its Wayland answer is the decoration theme the process itself asked for,
its X11 one is `None` — so a GNOME or KDE desktop in the dark got a light
client and no way to say otherwise. The client now reads `color-scheme`
from the XDG desktop portal (`org.freedesktop.appearance`, the setting a
browser answers `prefers-color-scheme` from) and listens for the portal's
`SettingChanged`, so those desktops follow live as Omarchy's do. "No
preference" is not light: it is no answer, and the application's own
theme decides as before.

**Keys, cursor, theme switch (03 §3, 07).** `ArrowDown`/`ArrowUp` land a
list on its next/previous row — the layout keeps each virtualised list's
row tops, so the feed's cards of two heights snap exactly — `PageDown`/
`PageUp` move a viewport, `Home`/`End` the whole way, all eased like a
wheel notch and chaining onto a scroll in flight. The pointer takes the
shape of what it is over: a `cursor` style, a beam on a field, a hand on
anything clickable — and where it *is* now comes from the move that put it
there rather than from whichever code path is asking. It used to be an
argument, and each call site passed the truth about itself: the chrome's
event path said "over the chrome" and the paint path said "over the page",
so a page that repaints on a clock took the shape back ten times a second
while the pointer stood still on a tab. A page that never repaints never
showed it. And a local handler can switch the viewer's palette —
`theme.toggle()`, `theme.mode = "dark"`, bytecode `set_mode` — so an app
can carry its own light/dark switch at no round trip (`theme_toggle()` in
the example builders; the feed does not show it, since the client follows
the desktop's theme).

**The process boundary (08 §10).** Everything that reads bytes a server
chose — frame decoding, the tree, layout, text shaping, PNG decoding, the
VM: the whole `Driver` — now runs in a worker process; the window keeps
winit, wgpu, TLS, the pin store, the clipboard and the accessibility
adapter, and never decodes a frame. Two pipes carry a private
request/reply wire: raw frames and inputs go in, outbound frames come back
with the driver's state (redraw owed, IME area, clipboard, next frame
due), and a paint reply carries the draw list plus each atlas bitmap when
it changed. On Linux the worker locks itself down before its first byte:
Landlock deny-all on files and sockets, a seccomp allowlist of 37 system
calls (and `prctl` only to name a mapping) that kills on anything else, and
not dumpable, so a kill leaves no core of the session on disk. The door
closes only once every thread the worker started is running and has
allocated, and the worker runs under `glibc.malloc.arena_max=4`, so glibc
never opens `/sys/devices/system/cpu/online` to count the processors.
Before, a thread still on its way in named itself or had glibc count the
processors behind the filter, and was killed for it: 18 workers in 600 on
the build server under parallel load, 1 gallery session in 300 on a loaded
desktop, and desktop sessions at start-up (the audit log named `openat`
from glibc's `get_nprocs`). Since: 0 in 1 000 on the build server, 0
gallery sessions in 300 on the loaded desktop, and 128 at once in the
test. The same audit line came back on 2026-10-13 with Play and Stop on
Beethoven's Fifth: freeing the synthesized symphony, glibc trimmed the
decode thread's heap and first opened `/proc/sys/vm/overcommit_memory`.
The worker now also runs under `glibc.malloc.trim_threshold` set past any
heap, so nothing is trimmed and nothing asked; the self-test that grows a
decode thread's heap and frees it was killed in two runs of three before,
and in none of 40 after. The
self-tests show a file read, a TCP
connect and an exec each end the worker with `SIGSYS`; the counter runs
end to end through a confined worker and paints the same quads as an
in-process driver. A dead worker ends the session with a reason and the
window stands.

**What the sandbox costs, measured.** On the 10 000-row table of spec 10
§1, a scroll frame is about 180 µs with the driver in this process and
355–500 µs through a worker: two round trips over the pipe, 80–100 µs
each, and 47 KB of draw list coming back — 96 bytes a quad, in the shape
the renderer uploads, against 27 bytes going out. Both are inside the
2 ms budget. Only what changed in an atlas crosses, not the atlas: bands of
rows for the glyph atlas, rectangles for the picture atlas — a 320×240
video frame is 300 KB, where its full-width rows were 1.9 MB. What the boundary
does not do yet: confine the worker on macOS (`sandbox_init`) or Windows
(AppContainer), where it is its own process but not a sandboxed one, and
fold an input into the paint that follows it, which would make it one
round trip a frame rather than two.

Pointer moves no longer cost a round trip each. The window keeps the latest
one and hands it on when any other event arrives or the loop is about to
wait, so a mouse reporting at 1 000 Hz is one move per pass rather than one
blocking call per report. The driver counts a move as a change only when
something the list could show moved — what the pointer is over, a panel
following it, a gesture in flight — so a move over a page with a spinner
leaves the last list standing, and a paint answered with the list the worker
sent last time crosses the pipe as a few bytes (`PaintAgain`) rather than
the list again.

That measurement is what found the real cost of a scrolled frame, and it
was not the pipe. A virtualised list added its rows' heights up on every
frame — ten thousand additions and a prop read per row, to move a window
by a few pixels. The tops are now kept until something under the list
changes, which a scroll is not: `set_scroll` marks the node
`dirty::SCROLL` rather than `dirty::SELF`, and the layout keeps its row
tops across the frame. A scroll step went from 1.75 ms to about 180 µs in
this process, and from 2.03 ms — over budget — to under 500 µs through
the worker; the first paint of the table, which used to add the same
heights up twice, from 9.98 ms to 5.9 ms.

**A base under the catalogue, and what the count of it was.** The catalogue
was audited rather than remembered, and it did not come out well: of a hundred
and thirty functions, six answered `pointer_enter`, two answered `key_down`,
`focus.ring` was used once, and the word `disabled` did not appear at all.
Twenty-four widgets set `cursor: pointer` and gave no other feedback. What was
good was the theming — two hardcoded colours in 2 617 lines, both deliberate
scrims, everything else a role.

`control` is the base every interactive widget is built on now: one options hash
carrying a tone, a size, the caller's own shape, the handler map, the props, and
the semantics. Five tones, each a resting colour set plus a hover and a press
**delta** — deltas, so whatever geometry the caller ended up with survives into
all three states, which is the invariant `restyle` used to repair afterwards.
Disabling deletes the handler map, and that one act is right three times over —
no click reaches the server, the node leaves the Tab order for free, and the
cursor and colours come from one patch — and wrong a fourth time, because with
no click handler the accessibility mapping has no button to infer and the
control decays into an unnamed group. So `disabled` is a prop as well: it has to
be something a widget says, not something it stops doing.

Four are moved onto it — `checkbox`, `switch`, `tabs`, `icon_button` — each
keeping its positional arguments behind a trailing `o = {}`, so nothing that
called them changed, and the gallery renders to the same 762 quads over 902
nodes it did before. Twenty are still to move. The widgets emit their
accessibility props today and the client does not read them yet; teaching it to
prefer a declared role over an inferred one is a change to `a11y.rs` and one
paragraph of 03 §6, not to the protocol.

One thing the palette settled rather than the design: only `accent` carries a
hover and an active offset. The status roles have neither, so there is no
`danger.active` to reach for, and a pressed danger button goes to a sunken
surface and keeps its own colour in the label.

**Split panes, and the difference between blocked and unwritten.** Draggable
dividers on both axes, nested, with a minimum for each panel. A press on the
divider captures the pointer; `pointer_move` and `pointer_up` are handled on the
*container*, and since a pointer payload is measured against the node whose
handler catches it, the number reaching the server is already the divider's
position inside its container. The divider holds `key_down`, so it is in the Tab
order and the arrow keys move it.

The fraction is per mille, and both conversions round rather than truncate —
which is what makes the round trip exact, checked across every pixel of travel
rather than at a few samples. Truncating at both ends lost a pixel.

Panels are built by functions of their own width, so content can answer the
panel rather than the window. `bp` turned out to be useless for that: its rungs
are Tailwind's and they are a *window's*, so a 309 px panel and a 505 px one are
both `xs` and a view branching on it never branches. `pane_bp` is the same idea
at 200, 320, 480, 720.

Twenty-one assertions cover the geometry and the drag, in
`examples/demo-app/tests/`, run without a client because the functions are
pure. The one that matters most is that a `pointer_move` with no press does
nothing — without it, selecting text inside a panel would move the divider.
What is still missing is the latency: every frame of a drag is a round trip,
because a chunk cannot read the event that triggered it.

**The icon kind draws.** `icon` had been a defined kind since the first
version, laid out like a picture and painted by nothing: the painter's match
on node kind had no arm for it, so it fell through and drew a hole of the
right size. The catalogue worked around it with characters — a chevron was
`▾`, a tick was `✓` — which land on the 227 KB fallback symbols face and are
a poor icon three ways over: they cannot be sized against the control they sit
in, cannot take a colour apart from their label, and reach a screen reader as
themselves.

There is an arm now, and a table of thirty-three icons behind it, under
forty-seven names — fourteen of those names are aliases that reach for a shape
another one already draws, so a view can say `sort_asc` or `inventory` and get
`arrow_up` or `box`. Every icon is
polylines on a 24-unit grid with a 2-unit stroke, and every segment is the
same rounded capsule a chart's line is made of — so this cost no new pipeline,
no font, no asset fetch and no protocol version. A run of one point is a dot,
since a capsule of no length is a circle of the stroke's own radius. An icon
with no size takes a square from the font size in force, so one beside a label
needs no measurement from the server; an unknown name draws nothing and keeps
its space, which is what lets the set grow without a client release.

`spec/03` §2 says all of that now, including the two MUSTs an unknown name
carries. Two pixel tests hold it: a 40 px `close` leaves ink inside its rect
and none outside it, in `danger.base` rather than the text colour it would
have inherited as a glyph; and an unknown name draws no quads while keeping
its 40 px box.

Nothing in the catalogue draws an icon as a character any more: the select's
chevron, the accordion's and the tree's disclosures, the calendar's month
arrows, the chip's remove and the checkbox's tick and dash are icons.
`icon_button` still *takes* a character beside its `icon` option, so an
application that has not moved yet keeps working, and where both are given the
character is never drawn. Pagination gained something else on the
way: its ends are `disabled` now, so the page cannot be walked past either
end, which the character version had never stopped.

**A widget says what it is.** The accessibility mapping was kind and handler
alone: anything holding a `click` handler was a button named by the text
inside it. So a checkbox, a switch, a tab, a menu item and a slider all
reached AT-SPI, UIA and AX as "Button", carrying no state at all — a screen
reader user could not tell a switch from a link, or a ticked box from an
unticked one.

A node declares itself now, in props the client reads: a role from
thirty-nine names, a `label` that overrides the text gathered from inside,
and the states — `checked` with its third value, `expanded`, `selected`,
`disabled`, `read_only`, `required`, `invalid`, `busy`, `modal` — plus
`value_now` with its range, `pos_in_set`/`set_size`, `level`, `orientation`
and `live`. Props already travel, so **this cost nothing on the wire**: it is
`a11y.rs`, a new `spec/03` §6.1, and the worker's snapshot codec, which grew
a bitfield and three numbers.

Three rules came out of it and are normative. Leafness follows the *role*,
not the presence of a handler — a `tab_list`, a `menu` or a `grid` keeps the
children the old rule swallowed. A disabled node keeps its role, because
disabling a control means dropping its handlers and there would otherwise be
no button left to infer. And a present zero is not an absence: `value_now: 0`
is a slider at the bottom of its range, which is why the numbers travel
behind presence bits rather than as sentinels.

Sixteen vectors in `crates/eui-client/tests/a11y.rs`, named in `spec/09`
§7.1, including every role discriminant surviving the `to_u8`/`from_u8` round
trip that crossing the worker's process boundary makes of it. The
kind-mapping default is pinned separately in `driver.rs`, so a tree that
declares nothing is provably exposed as it was before §6.1 existed.

The catalogue is declaring its way through: checkbox, switch, tabs, segmented,
icon buttons, pagination, the calendar arrows, the chip's remove, slider,
progress, toast and the split divider say what they are, and so do dialogs
(`dialog` or `alert_dialog`, and `modal`), the tree and its items, and a
menu's items. A run of the gallery on 2026-09-10, before those last three were
declared, answered with six `TabList`s, sixteen `Tab`s, four `Separator`s, two
`Slider`s and two `Progress`es where each of those used to be a button or a
group — against three hundred and thirty-eight nodes that were still plain
buttons. That count has not been taken again. Still undeclared: the select and
its options, the data grid and the calendar's day cells. `SNAPSHOT_A11Y=1` on
the off-screen renderer prints the tree an assistive technology is handed,
which is the check that can run without a screen reader — the todo's rows
now read `CheckBox "Write the spec" checked=Yes` and
`Button "Remove Write the spec"`, where the second used to be `Button "×"`.

**What a server cannot do for itself.** It does not own `Tab` — save by
declaring `typing`, which is a node saying it is the sort of surface that
means the character. It was never told about `Escape` — the client handled the key and returned before anything
was reported. And it cannot know which node the client will treat as pressed.
So no dialog in the catalogue could trap focus, open with focus inside it, or
close on the key every dialog closes on, and no amount of server-side work
would have fixed any of the three.

Three props settle it, read by the client and specified in a new `spec/03`
§3.1. `modal` makes its own subtree the whole of the Tab order while it is
laid out — innermost first, so a dialog opened over a dialog traps inside the
second. `autofocus` puts focus inside a surface when it arrives, and
deliberately does *not* reclaim it on a later batch: a batch landing while
someone tabs through an open dialog must not pull them back to its first
field. `keys` names the keys a node wants.

That third one turned out to matter more than it looked. A `key_down` handler
used to receive **every** key, which is why a dialog could not simply listen
for `Escape` — it would hear each letter typed into the field inside it, and a
handler that closes on a key press closes on all of them. A node carrying
`keys` is now sent only what it named, and only those are withheld from the
client's own meaning: a tab can take `ArrowLeft` and `ArrowRight` and still be
activated by `Enter`, which was not expressible before. A node with a handler
and no `keys` prop hears everything, so nothing that worked stops.

`Escape` follows from it: it reaches a handler on the path that asked for it
and leaves focus alone, so the surface can put it back; with nothing listening
it drops focus, as always. `dialog`, `alert`, `confirm`, `sheet` and `drawer`
declare all of it now, and `spec/06` §3's "no global key capture" gained the
clause `keys` adds to it.

Twenty-one vectors in `crates/eui-client/tests/keyboard.rs`, named in `spec/09` §7.1.
And the off-screen renderer grew `SNAPSHOT_KEYS`, so a focus ring, a trapped
`Tab` or a surface that closes on a key can be looked at without a keyboard:
driven through a real server on 2026-09-10, the gallery's sheet opened at 940
nodes carrying `Dialog "A sheet" modal`, and one `Escape` later it was 934
nodes with no dialog at all. Both figures are that day's and have not been
measured again.

A printable key is now named by **what was typed**, not by what the layout
calls the key: `key_down` carries `event.text` when no control, alt or super
is held, and winit's `logical_key` otherwise. 06 §1's `key` is the W3C key
value, and for a printable that value is the character produced — `A` for
Shift+a, `é` for a dead key and an e. The backends do not agree about
`logical_key`, so an application that reads key names (a terminal, an
editor — anything `typing` exists for, and 03 §3.1 tells it in the same
breath that it will never receive `text_input`) saw every capital arrive
lowercase and every composed character not arrive at all.

On Wayland the character is no longer winit's word either, because winit's
word can be late. It fills `text` from an xkb state it moves only on
`wl_keyboard.modifiers`, and under Hyprland that event arrives *after* the
key it applies to often enough to matter: a fast `Shift`+`1` went out with
the shift bit set (the window keeps its own `held` bits since that was
found) and the name `1` — right bit, wrong name, and a terminal writes the
name. So the window now drives a keyboard state of its own. `eui-wayland`
asks the seat for a second `wl_keyboard` on winit's connection, the way it
asks for the data device, and takes from it only the **keymap**, the locks
and the layout group; every key winit reports is then fed to an
`xkb_state` this window owns (`xkbcommon-dl`, winit's own dlopen'd binding
— nothing new is linked), and what that state says the key types is the
name. A modifier key is a key to xkbcommon, so Shift is in force from the
moment the Shift press was seen, whatever the compositor says about its
modifiers afterwards. Dead keys go through the locale's compose table on the
same path. Seven tests in `crates/eui-wayland/src/xkb.rs` run this against a
five-key, two-layout keymap compiled from a string, so they need no
compositor and no `xkeyboard-config`: Shift in force the moment its key went
down, a repeat moving nothing, Caps Lock as a key and Shift undoing it, a
French row the other way round with AltGr as a third level, a `modifiers`
event that lies about what is pressed being disbelieved, and losing the
keyboard releasing what was held while keeping the locks. `EUI_TRACE=1`
prints the answer beside winit's on every key (`xkb !`), and
`EUI_WAYLAND_KEYS=0` turns it off, which is how a fault elsewhere is told
apart from this.

Which chords the window keeps is now the platform's answer, not one answer
everywhere: **`⌘T` / `⌘W` / `⌘V` on macOS, `Ctrl+Shift+T` / `Ctrl+Shift+W` /
`Ctrl+Shift+V` elsewhere** — the terminal emulator's convention, and the
reason for it is the same on both: plain `Ctrl+T`, `Ctrl+W` and `Ctrl+V` are
transpose, delete-word and quoted-insert, and they belong to the page. The
zooms keep the shell's modifier without Shift (so `Ctrl+_`, readline's undo,
reaches the application), and going back is `⌘←` rather than `Alt+←`
(`SHELL_MOD` / `BACK_MOD` in `eui-client/src/app.rs`, and 06 §1.3's sentence
about the back chord). It is the platform's convention and it is also what
makes an embedded terminal usable: `Ctrl+W`, `Ctrl+T` and `Ctrl+V` are a
word, a transposition and a quoted insert to every shell there is, and a
window that ate them on a Mac left the application unable to receive the keys
its subject is defined by.

`SNAPSHOT_KEYS` always runs before `SNAPSHOT_TEXT` and `SNAPSHOT_THEN` always
after it, which is the right order for a form that is filled and then
submitted and the wrong one for everything else: a second field reachable only
by a key pressed in the first could not be typed into at all. `SNAPSHOT_DRIVE`
interleaves them — `key:<k>` (the `$^~#` modifier prefixes as everywhere, and
the `key:` optional), `text:<what>`, `wait:<ms>` — each step waiting for the
server's answer the way a click does. A two-field sheet is now photographable
from the outside: `^b;t;n;text:A title;Enter;text:A description;$Tab;Enter`
opens it, fills both fields and submits, and the record it wrote can be read
back from the application's own store.

What this does not reach: roving focus and type-ahead, which a widget must
still do over the wire at a round trip per arrow, and accelerators, which need
the global key capture the specification still refuses.

Nor does it reach a modifier-click. `key_down` carries the modifier bits;
`click` carries `[x, y]` and nothing else (06 §1), and so do `double_click`
and `long_press`, which the client emits now (`driver.rs`) but which carry no
modifiers either. So the catalogue's
multi-selection ticks one row at a time and offers select-all, and there is no
shift-click range. The fix is small and is a protocol change rather than a
catalogue one: a third element on `click`'s payload, mirroring the mouse
button the pointer events already carry.

**Files, in and out (01 §6, 03 §3.2).** The protocol had no way to move a
file in either direction, and no amount of catalogue work could add one: an
asset is named by its content and is the same for everyone, which is exactly
wrong for the invoice one person attaches and the export another asks for.
So files travel in the session, as `Upload` (C→S) and `Blob` (S→C) frames —
one shape, an id, a chunk index, a flag and at most 256 KiB.

What opens either is a **prop and a person**. A node carrying `pick` or
`save`, declaring a server handler for the event that answers it, opens the
platform's dialog when someone activates it — a click, or `Enter`/`Space` on
it — and only with `fs.pick` or `fs.save` granted. A tree that merely
arrives opens nothing; neither does a batch, a `wake`, or a local chunk.
There is no frame that opens a dialog.

The dialogs are the platform's own, through `rfd` — the XDG portal on Linux
rather than GTK — on their own thread, so a modal panel never stops the
window drawing. The window does the filesystem, as it does the socket and
the GPU: the worker cannot open a file and must not be able to, so what
crosses the pipe is a name, a size, and opaque bytes. A file is read two
chunks ahead of the window, and the window takes a chunk only while the
socket's unwritten backlog is under eight — none while there is no socket —
so a large attachment costs at most twelve chunks, 3 MiB, whatever it
weighs. This paragraph said "two chunks ahead of the socket" for a while
after the window had started draining the reader into an unbounded channel;
an audit found the whole file could wait there on a slow link. The
connection counts its unwritten bytes now (`Connection::backlog`), and the
writer wakes the window when they fall back under four chunks.

While there is no socket at all, what the person does is held for the next
one — but no longer everything: what a clock raised (`wake`, `location`, a
sound's `timeupdate` and `level`) is dropped, a report of state replaces the
one held for the same node and event unless something else happened in
between, and the queue stops at 256 frames and 1 MiB (01 §4.1).

The sharp edge is on the way in: a `Blob` for a node with no open save ends
the session, because that is a server trying to write a file nobody offered
it. A save's file is created on the first chunk, not when the path is
chosen, and an aborted transfer takes the partial file with it. No path
reaches a server, a dismissed dialog reaches nobody, and the ceilings are
the client's — a node's `max` may only be lower.

Twenty-one vectors in `crates/eui-client/tests/files.rs`, named in `spec/09`
§7.4, the last of them running both gestures against the reference server
over a real socket: the bytes of a picked file reach it, and the bytes it
owes a save come back. `examples/counter-server` grew an "Attach a file…"
and a "Save the count…" button, which is what that vector drives.

**A socket that breaks is not an application that ended (01 §4.1).** Before
this, `Incoming::Closed` printed a line to stderr and dropped the
connection. A wifi hop, a VPN reconnect, a laptop lid or a proxy's idle
timeout left a window standing there, looking alive, answering nothing —
with a half-filled form in it.

A session belongs to the server; the socket under it does not. `Hello` now
offers the session back — the id the server named and the last batch the
client applied — and `Welcome` answers whether it was taken. Resumed, the
client keeps its tree, its tables, its focus and what was typed into it, and
the server sends what it missed. Not resumed, the client discards all of it
before the `Mount` that follows, and it believes that answer over its own
memory: a tree kept against a server that has forgotten the session would
answer clicks the server cannot place. Because a replay may repeat a batch
that did land, a sequence already applied is acked again and ignored — a
`SetText` survives being applied twice and an `InsertChild` does not.

The client retries by itself: 300 ms, doubling to 30 s, and it says so
meanwhile — a `reconnecting` chip beside the trust chip in the address bar,
and in the title of a chromeless window. A session that ended for a reason
another socket cannot fix — a refused manifest, an `Error` frame, a tree the
client would not take — is not retried at all.

`examples/counter-server` is the reference for the server half: sessions
outlive their sockets by two minutes, the last 64 unacked batches are kept
for a replay, and a resume is refused outright rather than half-served when
either runs out. Six vectors in `crates/eui-client/tests/resume.rs`, named
in `spec/09` §7.5; the last drops a real socket mid-session and opens
another, and the tree is still standing with the count where it was.

*The Soli side of both has since been done*, and this paragraph used to say
otherwise long after it stopped being true. `src/serve/eui/session.rs` spools
an `Upload` to `tmp/eui-uploads/<session>-<socket>/`, one directory per
window (through Soli 3.7.5 two windows of one person shared one, and the first
to close deleted the other's files), and posts its own `file_upload`
event when the last chunk lands; `tree.rs` carries `pick` and `save`; and
`crates/eui-client/tests/soli_e2e.rs` drives the whole path against a live
server. What an application does with a spooled file is its own decision —
`uploaded_file_at` hands it to Soli's uploaders, and `eui_asset` puts the
bytes back on the wire without their ever having been a file (see
[components](components.md#files)).

## One thing that is worth knowing before it is rediscovered

`ControlFlow::WaitUntil` does not sleep. The window used to hand winit the
instant it wanted the next animation frame at, which is what that control
flow is for; measured, a window with a thirty-a-second animation passed
through `about_to_wait` **125 000 times a second** and cost an entire core.
Set unconditionally to a deadline a whole second out, it spun at the same
rate. `ControlFlow::Wait` sleeps on the instant.

Both platforms, which is what made it look like a Mac problem for a day —
`WaitUntil` is the piece of winit that Wayland and AppKit share, and macOS
runs the driver in the window's process, the configuration that spins twice
as fast.

So the loop parks on `Wait` and keeps its own deadline on a thread that
wakes it through the proxy (`Timer` in `app.rs`). An animating window costs
62 loop passes for 31 frames — one wake and one redraw each — and a window
with nothing animating never reaches `about_to_wait` at all.

`EUI_LOOP_STATS=1` prints one line a second — passes, frames, wakes by
source, window events by kind, mean sleep asked for — and is how this was
found. Reach for it before guessing: nothing outside a process can tell a
redraw loop from a chattering wake source from a cost on another thread.
Read the *mean* sleep, not the shortest; the shortest is a trap and cost two
wrong conclusions here.

## What the specification covers

Every document in `spec/` is normative now, and each names the code that
implements it and the vectors that pin it:

- **Wire format** (`02`) — `eui-proto`, byte-exact vectors, 64 rejection
  cases. The last of the style record's reserved bytes became `transition`.
- **Primitives, painting, focus, canvas paths, transitions** (`03`) —
  `eui-render` and `eui-client`.
- **Layout** (`04`) — `eui-layout`, goldens against a fixed-pitch measurer;
  §9 lists what version 1 leaves out.
- **Theme** (`05`) — `eui-theme`, contrast enforced by construction.
- **Events** (`06`) — `eui-client`, the driver tests. §5, touch, is new:
  no event kind was added for it, because a contact becomes the pointer
  before anything is emitted and a server cannot tell the two apart.
- **Bytecode** (`07`) — `eui-vm`, verifier and fuel; Soli compiles `local`
  handlers to it.
- **Security** (`08`) — each requirement naming where it is enforced.
- **Conformance** (`09`) — `cargo run -p xtask -- conform`.
- **Budgets** (`10`) — `cargo run --release -p xtask -- bench`.
- **Transport** (`01`) — the session, the one-shot render of §2.4, tree
  adoption (§2.6) and content-addressed assets are implemented, and so are
  the signed manifest and its pin store: `crates/eui-client/src/manifest.rs`
  verifies the Ed25519 signature, pins under the origin and `app_id`
  together (remembered grants likewise, so a manifest copied onto another
  host inherits neither; pins and grants kept by `app_id` alone before that
  are ignored, and each application is trusted and asked once more) and
  refuses a changed key without a rotation, with vectors in `tests/manifest.rs` and
  `tests/install.rs`. This line said otherwise for some time after it
  stopped being true. Still specified and not built: the `pin` field of
  §2.1's manifest, which has no slot in the key table below it and no code
  in either repository.
- **A session over a pipe** (`01` §7) — built on 2026-10-01, and the reason
  this is 0.8.0 and protocol 8: an application on the same machine starts
  `eui --pipe` and speaks to it over standard input and output, with assets
  travelling in the session as `Fetch` and `Asset` (`0x0D`, `0x0E`), which
  `Frame::decode` — the socket's decoder — still refuses as unknown.
  `crates/eui-client/src/pipe.rs` cuts frames by their own length, keeps the
  assets in flight and hashes them, and decides what the end of the pipe
  means; the window opens with no manifest and the grant `--allow` gave.
  Pinned by the ten vectors of `09` §1.3 (`tests/pipe.rs`, 10 passing) and
  three in `eui-proto/tests/frames.rs`. The server half exists in Ruby only
  (`clients/eui-ruby`, `App#run_pipe`, five tests); Python, PHP, Node, Go,
  Rust and Soli do not speak it. Not yet run: a window on a screen driven by
  a real application over the pipe — the vectors drive both ends through a
  socket pair, and the binary only as far as a machine with no display goes.

## The browser: it paints, and what that cost

A fourth target, added on 2026-09-15 and described in
[Overview](/docs/overview): the same client compiled to
`wasm32-unknown-unknown`, drawing on a `<canvas>` so a page can put a running
application beside its source. It is a **viewing vehicle, not a platform**,
and the entries below are what that means in practice rather than in
principle.

**Measured, on the day it first drew:**

- The module is **7.02 MB** and **1.97 MB** over the wire with brotli, before
  `wasm-opt`, which is worth about another 30%. Built by
  `cargo run -p xtask-web`.
- **Eleven of the workspace's twelve crates cross-compile untouched**,
  `eui-render` and all of wgpu 23 among them. Only `eui-client`'s platform
  layer needed work, and the first check of it — the whole dependency graph,
  every capability `cfg` — left `app.rs` with exactly **one** error in three
  and a half thousand lines: a `pollster::block_on`. The window's logic was
  already portable; only its *asking* for a GPU was not, because a page may
  not block the one thread it has while a promise settles.
- **Idle costs nothing.** Zero WebGL draw calls in a second and a half with a
  session up, which is [Budgets](/docs/budgets) §1's zero-wakeup line holding
  on a target where the obvious implementation is a `requestAnimationFrame`
  loop. `ControlFlow::WaitUntil` on this backend *is* a `setTimeout`, so the
  frame timer thread is simply not built.
- The counter, the todo list, the gallery, the feed, the clock and the
  **10 000-row virtualised table** all render and lay out correctly, the
  table's 770 KB mount included.

**One trap worth naming, because every example gets it wrong.** Asking wgpu
for `BROWSER_WEBGPU | GL` in one instance looks right and fails silently on
the machines it was meant to help: a canvas has exactly one context for its
lifetime, so taking a `webgpu` one makes WebGL2 impossible afterwards — and a
browser that *exposes* `navigator.gpu` while handing out no adapter (a
privacy-minded one with its defences up; a Chrome with the flag off) then
draws nothing at all. WebGPU can be asked for an adapter with no surface,
which touches no canvas, so it is asked first and asked about nothing; the
canvas goes to whichever backend answered. This build draws through WebGL2 on
the machine it was developed on, and that is the path that would otherwise
have been lost.

**Cut, and cut deliberately:** the accessibility adapter (a canvas is opaque
to a screen reader, and pretending otherwise would be worse), the clipboard,
file pick and save, NFC, audio output, the tab strip, the signed manifest and
its pin store, and `scene` — the last for a technical reason rather than a
scope one: WebGPU reports a shader's validation errors asynchronously, so a
browser cannot say whether a module the *server* wrote compiled until after
it has been used, and a capability that cannot be checked is not offered.

**Driven end to end**, against a Soli server, in a browser, on the day
above: the counter's `+` — a local bytecode handler that then tells the
server — took it from 6 to 7; its `−`, a full round trip, took it back to 6;
a button lights under the pointer; and the 10 000-row table scrolls to
FA-1028 with its scrollbar, laying out only the rows that have boxes. The
canvas is 914×685 CSS and 1828×1370 device, which is the page's own box at
its own pixel ratio.

**Several sessions on one page, one after another.** winit gives a page one
event loop for its life, so the documentation's embeds share one window and
one canvas: each *Run it* moves that canvas into its own figure and swaps the
session inside it. Until 2026-10-03 the second one drew into a corner of the
canvas under WebGL and nothing at all under WebGPU on a Mac — the page had
resized the canvas's backing store for the new figure, winit watches only the
CSS box, and the surface stayed at the old size. The first session also
opened at 1x on a 2x screen, for the same reason. The client now measures the
canvas's box itself when the window opens and at every swap, and sizes the
surface to it. Checked headless in Chromium, WebGL and WebGPU both, on three
embeds in a row, the third in a figure of another size (1796×1196 device,
then 1276×756).

**Not cut, just not wired: a page always dials.** The one-shot render of
01 §2.4 — fetch the tree over HTTPS, draw it, open no socket until something
happens that only a server can answer — is `#[cfg(has_native_net)]` and so
native only. Nothing about it is unavailable here: the page's own `fetch`
already goes and gets assets, verifies a BLAKE3 before anything is decoded
and refuses a redirect, and the half above it that walks a body into frames
carries no platform at all. What is missing is `fetch_view` on this side and
the call that reaches for it. Until then the target that would gain most
from costing a server nothing is the one that always costs it a session.

**Honest about the rest:** TLS and the publisher key are the browser's, not
ours ([Transport](/docs/transport)), and the decoder does not get a process
of its own ([Security](/docs/security)). Both are named where they matter
rather than here.

## The phones: started, not finished

The portable half of the client is portable in fact and not only in
principle: `eui-proto`, `eui-tree`, `eui-theme`, `eui-layout`, `eui-text`,
`eui-vm` and `eui-shader` cross-compile clean for **`aarch64-linux-android`
and `aarch64-apple-ios`** today, with no `cfg` between them and the desktop.
That is the protocol, the session, the theme, the layout engine, the text
shaper, the bytecode VM and the shader verifier — and it needs neither an NDK
nor Xcode to check, because none of it touches C. The verifier belongs there
for the same reason the rest do: a phone that draws a scene has to decide
whether to compile its module, and that decision carries no platform. `conform` builds both and skips with a
note where a target's standard library is missing.

**Done, and tested where it can be tested here:**

- **Touch** (`06` §5). One contact, followed into the pointer: a tap, a
  drag when the node under the finger asked for moves, a scroll when it did
  not, and a fling when the finger was still moving as it left. The press a
  scroll began with is given back so no button fires under a thumb that was
  only scrolling. Twenty-one tests in `crates/eui-client/tests/touch.rs`; they run
  on any machine, because this is the driver and not the window.
- **Suspend and resume.** Android destroys the native window whenever the
  application goes to the background. The surface is dropped on the way out
  and made again on the way back — a surface still held at that point is a
  crash on return — and the finger on the glass is told the gesture ended.
- **The soft keyboard.** The focus change that tells a desktop input method
  it is welcome raises and dismisses the Android keyboard.
- **The entry points.** `crates/eui-android` is the shared object Android
  loads: `android_main` takes the activity, and the event loop is built on
  its looper. `cargo apk build -p eui-android` reads the packaging in its
  manifest. `crates/eui-ios` is the static library Xcode links: iOS has no
  `main` of ours, so `eui_start` is a function Xcode's own `main` calls once
  `UIApplicationMain` is up. Either way the session address is in the
  package, because an application is one application and not a browser:
  `assets/eui.url` in an APK, `eui.url` beside the iOS executable, read
  before anything else and opened instead of the shell. `EUI_ANDROID_URL`
  and `EUI_IOS_URL` at build time still work for a package built from
  source, and lose to the file.
- **An application's own package, without a compiler** (`crates/eui-package`,
  2026-10-01). `eui package android` and `eui package ios [--sim]`, run in
  an application's directory, read its `eui.toml` (address, label, icon,
  version, package name or bundle id) and assemble a package from the
  client package the release publishes. Nothing is compiled, and neither the
  SDK, the NDK nor Xcode is needed. On Android the command patches the
  compiled manifest, redraws the five launcher icons, adds the address,
  aligns the archive as `zipalign` would, and signs it with APK Signature
  Scheme v2 using an ECDSA P-256 key it creates once and keeps. On iOS it
  writes the `.app` with its plist, icons and address, and on a Mac with an
  identity it runs `codesign` and makes the `.ipa`. It refuses a template
  older than 0.8.0, whose client would ignore the address. 15 unit tests,
  plus `tests/template.rs`, which CI's `build-android` job runs on the APK
  it has just built before handing the result to `apksigner verify`,
  `zipalign -c` and `aapt2 dump badging`. By hand, with build-tools 34, a
  package from the 0.7.1 APK verified under v2 and read back its package,
  versions, label and icons. It has not been installed on a device or an
  emulator, and no iOS bundle it made has been signed or run: the first
  client that reads the address is the build this change produces.
  [Phone packages](/docs/packaging) is the page for it.
- **iOS asks least of the client**, because winit's UIKit backend already
  speaks both dialects that mattered on Android. `touchesBegan/Moved/Ended/
  Cancelled` arrive as `WindowEvent::Touch` with all four phases, so 06 §5
  runs there unchanged — it was written for Android and needed nothing for
  this. `set_ime_allowed` *is* `becomeFirstResponder`, so the focus change
  that welcomes a desktop input method raises the iOS keyboard through the
  same call, with no UIKit code of our own. And
  `applicationDidBecomeActive`/`WillResignActive` are `Resumed`/`Suspended`,
  which the surface already handles.
- **Somewhere to write.** No `$HOME` and no XDG on Android, so the pin
  store and the recent list use the directory the platform gave the
  application. Without a pin store there is no trust on first use and so no
  session at all.
- **The three parts that are a platform, not a feature.** There is no `rfd`
  behind the Android file picker, no `arboard` behind its clipboard, no
  AccessKit adapter behind TalkBack. Those crates are declared for every
  target but Android, and `eui-client/build.rs` turns the matching `has_*`
  cfg off there, so the code that calls them is not compiled rather than
  compiled and broken.

**Not done, and the first of them is the real one:**

- **The worker, on both.** Android will not `exec` a second binary out of
  an application's own storage; iOS has no `fork` and no `exec` at all —
  not restricted, absent. So the driver runs on a thread of the window's
  process, and `Backend::open` says so in as many words rather than looking
  like a worker that failed to start. The application sandbox confines the
  *process*; nothing holds the frame decoder apart from the renderer beside
  it, which is what 08 §10 is for. Seccomp on one thread would confine its
  system calls and not its memory, and the memory is the point — so it is
  not offered as a substitute. This is the piece that makes a phone a stage
  rather than a port, and iOS is the stricter of the two: Android at least
  has an `isolatedProcess` service to argue about.
- **Something to install.** `scripts/make-android-apk.sh` and
  `scripts/make-ios-app.sh` produce an APK and a `.app`, and CI builds both
  on every push to `main`, replacing one rolling prerelease so the README's
  download links never move, as well as attaching them to every `v*`
  release. The APK
  is debug-signed, so `adb install` works with no account; the iOS
  simulator build needs no signing at all; the iOS device build is unsigned
  because no runner has an identity, and wants `EUI_IOS_IDENTITY` or Xcode
  on the way to a phone. Both jobs are `continue-on-error`: a packaging
  break must not stop the client's own build from reporting, which is the
  thing people read.
- **A build anyone can check.** `ring` and `blake3` want a toolchain for
  the target, so nothing above `eui-text` has been compiled for either
  phone here, and no APK and no `.app` has been built or run. Every
  platform-only path *is* type-checked, by compiling it for the host with
  its `cfg` flipped — which is how an unreachable-code warning in the pin
  store was caught before it reached a device — but that is not the same as
  a build, and neither is a build the same as a device.
- **iOS needs a Mac for everything after `cargo check`.** Xcode project,
  Info.plist, code signing, a provisioning profile, a device. None of it
  can be done from Linux, and none of it has been.
- **App Store review is an open question, not a technical one.** Guideline
  2.5.2 forbids an application downloading and executing code, and EUI's
  local handlers are verified, metered bytecode that a server sends and the
  client runs. Games ship Lua interpreters and pass; EUI's premise — that
  the interface comes from the server — sits closer to the line. There is
  an argument to make (the VM reaches no file, no socket and no capability
  the manifest did not grant, and 07 is where that is enforced) but it is
  an argument, and it is better made before the packaging than after a
  rejection.
- Multi-touch: pinch, rotate, two-finger pan. §5 follows one contact and
  says so.
- The soft keyboard does not know what a field holds. The typed fields —
  `email_field`, `number_field`, `date_field` — should each raise a
  different keypad, and nothing in the tree says which.
- The shell (`chrome.rs`) is a tab strip and an address bar: the wrong
  shape for a phone. A package made by `eui package` (or built with
  `EUI_ANDROID_URL`) is chromeless and right; the bare client package opens
  the shell, which works and looks like a desktop.
- Safe-area insets around a notch, on either phone. winit's `WindowExtIOS`
  exposes what iOS needs — the home indicator, the status bar, and which
  screen edges defer system gestures — and none of it is called yet.

  The system back button **is** wired: winit maps Android's `KEYCODE_BACK` to
  `NamedKey::BrowserBack`, so it arrives as an ordinary key event and needs no
  JNI and no `android-activity` code of our own. The shell takes it before the
  application sees a keystroke (08 §7) and hands it to the page as `back`
  (06 §1.3); a page that holds no `back` handler does not get it, and the
  window closes instead — which matters more than it sounds, because winit
  reports every key but volume as *handled*, and a client that swallowed the
  gesture without somewhere to send it would leave a person inside an
  application with no way out.
- The platform trust store. `rustls-native-certs` finds nothing useful on
  Android, so the client falls back to the public roots and a development
  CA is not honoured — `EUI_CA_FILE` is the way in until it is.

## Six more servers: Ruby, Python, PHP, Node, Go and Rust

`clients/` holds the protocol's server half in six languages besides Soli,
each its own repository and each with no runtime dependencies to speak of:
the wire format, the session, the view encoder and its diff, assets, and the
signed manifest — three to five thousand lines apiece. The reference client
cannot tell which server it is talking to, and the bytes bear that out: nine
for a changed number, 2.8 KB to reverse five hundred keyed rows, byte for
byte across all seven. The counter renders to identical pixels out of every
one of them.

BLAKE3 is written out in each of them, because an asset is named by the hash
of its content and none of those standard libraries ships one. Ed25519 is the
runtime's where there is one and written out in Python and Rust where there
is not; the Rust crate, which takes no dependencies at all, also writes out
SHA-1 and base64 for the handshake. The publisher key is a PKCS#8 PEM all six
read — the same file produces the same manifest bytes, signature included,
out of every one of them, so an application that changes language keeps its
identity and nobody's pin breaks.

Their tests run in their own runners — 97 in Ruby, 103 in Python, 96 in PHP,
98 in Node, 98 in Go, 102 in Rust — and each carries the same two that matter:
the spec's §8 example at 150 bytes, and a client of forty lines that applies
the server's ops and compares the tree it ends up holding against the
server's own, over every permutation of five keyed rows and four hundred and
eighty random edits.

The one gap is TLS in Rust: the standard library has none, so that crate
answers `ws://` and belongs behind a terminator. The other five terminate
TLS 1.3 themselves.

None of them has local handlers, file transfers or session resume yet.
[Servers in six languages](/docs/clients) has the rest, including what each
costs against Soli on the same application.

## A catalogue that can write, not only show

The catalogue could show a document and could not compose one. The gap was
not the widgets — the picker, the drop zone and the attachment card have been
there since files worked — it was that there was nothing to put them in:
every long piece of text in this repository was a `textarea` with a line
under it saying which marks it understood.

`eui_builders_markdown.sl` is the fifth catalogue file, and the first half of
it is the renderer that was already here, promoted: `markdown`,
`markdown_file` and `md_doc_rows` were `markdown_builders.sl`, outside the
catalogue, while `doc/docs/eui/widgets.md` had listed `markdown` in Tier 1
since the beginning. They now travel with the other four, and
`scripts/sync-catalogue.sh` keeps every copy byte for byte. It learnt
pictures on the way: `![alt](src "1600x1200")`, where the title field carries
the measure because an `image` draws its texture across whatever box it ends
up with and this process cannot decode a JPEG to ask.

The second half is `markdown_editor`, and what is worth saying about it is
what it *cannot* be. A `text` node carries one weight for its whole run
(02 §3) and the client reports no caret (03 §3, 08 §7.1), so a field cannot
show a bold word inside a sentence and no button can wrap a selection. That
rules out a WYSIWYG of the kind a browser has, and no amount of work gets
around either rule.

What it leaves is better than it sounds, because 03 §3.1 rule 3 already
describes a block editor without naming one: a key in a position where it
does nothing is never the client's, and is reported if `keys` asked for it.
So `Enter` is the `submit` of an `input`, `Backspace` at offset 0 is reported
because there was nothing to delete, the arrows are reported because a
single-line field has no use for them, and `focus_to` puts the caret in the
block the server just made. A block is an `input` of an explicit pixel width,
which wraps and grows. The one thing lost is that `Enter` cannot split a
block at the caret — there is no caret to split at — so it adds an empty
block after the one being typed in.

The marks stay visible while a block is edited and become bold in the
preview: `B` and `I` mark the block, not a selection, because a selection is
not something a server can know. A hundred and sixty assertions in
`examples/demo-app/tests/markdown_editor_spec.sl` pin the model, the round
trip among them — a document that goes through the editor and comes back is
the document that went in.

Writing the toolbar meant fixing something older on the way. `text_decoration`
has been in the wire format since the beginning — offset 55, bit 0 underline
and bit 1 strikethrough — decoded, range-checked, and then ignored: the
painter drew nothing for either, so a style key the component documentation
offered did nothing at all. It draws them now, one rule per line of the shaped
run and no wider than the glyphs on that line, so a decoration on text that
wrapped underlines each line to its own end rather than drawing one bar the
width of the box. `spec/03-widgets.md` §2 says what it looks like; it said
nothing before, which is how a key stays inert for a year without anyone
calling it a bug.

The bar does not write either mark. It carries `B` and `I` and stops there:
`~~x~~` and `<u>x</u>` are read and drawn, because a document arrives from
somewhere else as often as it is written here, and a mark the editor mangles
is a word that changed meaning on the way through.

One thing the widget cannot do for itself: keep its toolbar on screen while
a long document scrolls. Sticky positioning is not in version 1 (04 §9) and
no scroll offset reaches the server to move a bar with (06 §8), so there is
nothing to follow the document with. What there is, is being *outside* the
scroller — which is what every masthead here already does — so
`markdown_editor_bar` draws the bar on its own and `bar: false` leaves it out
of the document. The mail composer puts it in the column above its scroller,
beside the Discard row.

Then six more, because the first version was an editor you could write a
paragraph in and not much else.

**Undo**, which is the one whose absence costs work. The document is a list
of small hashes, so the stack is a list of those lists and forty of them cost
less than the frame that drew them once. Typing is coalesced: `change` arrives
when a field goes quiet (06 §2), so an uncoalesced stack would walk back
through a sentence a breath at a time. `Ctrl+Z` reaches it because the block
**claims** `z` — and 03 §3.1 rule 1 says a printable character can never be
withheld, so the key report arrives *and* the letter still types. That is why
the modifiers are checked rather than assumed, and why the editor's frame
claims the same keys: a tick on a task leaves focus on a control, and dispatch
walks up from there.

**The `/` menu**, which is the gesture people reach for. Typing `/` at the head
of a block opens the list of kinds where the caret is, filtered by what follows
it, arrows to walk it and `Enter` to take one — and while it is open `Enter`
means the panel rather than a new block, because a key means what the thing in
front of you does with it.

**Moving a block**: `Alt` and an arrow, and a grip that drags. One drop zone for
the whole document rather than one per block, because a `drop` already reports
the slot it landed in (06 §6).

**Tasks**, **tables** and a **link** tool. A task is `- [ ]`, markdown's own,
and its marker is a real `checkbox`. A table is a grid of `input`s, each
carrying where it is, so one handler serves a table of any size and `Tab` walks
the cells for free. A link asks for its address in a `dialog`, because a bar
that grows a text box when you press one of its buttons is a bar that moves
under the hand.

Two things were learned the hard way and are written down where they bit.
**A tree that changes shape under a field loses what is in it**: the grip first
appeared on focus, which made the block a different node, so the client
replaced it rather than patching it and the first character typed after
clicking in went nowhere, silently. The grip is drawn on every block now and
only its contents change. And an array of arrays whose first element is a
string **lexes as a string** in Soli 2.3.7; a space after the outer bracket is
what makes it an array. The widget shipped a table whose rows were a sentence
until a spec assertion said so.

The gallery's Catalogue section has an entry to type in, and the mail example
composes with it: its letter is a document now rather than a `textarea`, its
pictures are written under `public/mail-att` rather than into the asset
store, and `mail_send_source` turns each one into a real MIME part with an
absolute address in the markdown on the way out. An `eui-asset:` address is
resolvable by a client talking to this server and by nothing else, which is
the whole reason the widget's own default is not what a mail uses.

## A catalogue that looks like Tailwind UI

The client's defaults moved to Tailwind's scale — text, shadows, radius, the
indigo accent, real medium and semibold faces — and the catalogue had been
drawn against the old one, with conventions of its own that no web
application shares: fields in a grey well, cards at radius 3, labels in the
muted ink, 16 px buttons over 14 px body text. It is now drawn the way
Tailwind UI draws an application, from roles and scale indices alone, with
nothing new on the wire:

- **Controls.** Every button is `control` now, `button_variant` included,
  one control tall (36 px) with a 14 px semibold label. The primary is the
  filled accent with a small shadow and no visible edge; the secondary is
  white inside a `border.default` hairline and hovers to the page grey. The
  edge is reserved on every tone, painted or not, so a primary and a
  secondary side by side are the same height.
- **Fields.** White (`surface.raised`) inside `border.default`, 14 px text,
  shadow 1; focus paints the edge in the accent as well as the client's ring.
  The label above is 14 px medium in the default ink (`field_label`), no
  longer muted. Select, combobox, multi select, tag well, currency and the
  one-time-code cells follow.
- **Surfaces.** Cards at radius 2 (8 px) with a `border.subtle` hairline and
  shadow 1; dialogs, sheets, menus, popovers, dropdowns and toasts a step up,
  at radius 3 and shadow 3. The toast is a white panel with its tone in an
  icon rather than a tinted strip.
- **Tables.** Header 14 px semibold in the default ink over a
  `border.default` rule, rows split by `border.subtle`, 12 px of room, a local
  `surface.base` hover; `table_row(…, {"dense": true})` keeps the ten
  thousand-row demo at a 29 px pitch with no handlers per row.
- **Badges and chips** are `rounded-md` (radius 1), 12 px medium; the pill is
  kept for dots and avatars. **Tabs** are underlined in the accent, the label
  inheriting the box's ink so a hover can darken it. The **sidebar**'s current
  row is the grey wash with the name in the accent, and every row washes
  under the pointer, locally.

And a sixth catalogue file, `eui_builders_tw.sl`: `tw("flex items-center
gap-3 rounded-lg bg-white px-4 py-2 shadow-sm hover:bg-gray-50")` answers a
style hash and its `hover:`/`active:`/`focus:`/`disabled:` deltas, and
`node()`, `control()` and `stateful()` take the string directly. Spacing is
the space scale's indices, colours are roles — a gray is a surface, a border
or an ink depending on what it paints — and a class with no equivalent
(`tracking-*`, `leading-*`, gradients, per-corner radius, transforms,
`dark:`) raises with its name and the reason. Each distinct string is parsed
once per process. [Tailwind classes](/docs/tailwind) has the table.

Since 2026-09-24 it also takes what needs the view's hand, still with nothing
on the wire: `sm:` … `2xl:` against the width the view passes
(`tw(classes, width)`, `"vw"` on a node — without one a breakpoint class
raises), mobile first and memoised per breakpoint; `space-x/y-*` and
`gap-x/y-*` as the one gap where the two are the same thing;
`divide-y/x` laid onto the children by `node()`, handlers and keys kept;
`uppercase`/`lowercase`/`capitalize` applied to the string by `text()`;
`mx-auto`/`my-auto` as `self-center`, `block` as a column, `relative`,
`static`, `isolate`, `select-none`, and `focus-visible:` as `focus:` with its
outline and ring classes left to the client's own ring. A step off the
space scale is refused, and names its two nearest steps. The help desk's
page heading and its page padding are `sm:` classes now, and draw the same
pixels at 500 and 1 280 px as the width branches they replace.

**The half steps, as protocol version 6.** `py-1.5`, `px-2.5`, `gap-3.5`,
`p-20` and `py-32` were what `tw()` refused most over ten first-draft screens
(`1.5` 34 times, `2.5` 14, `32` 10, `3.5` 8, `20` twice). The space scale
gained them as indices 13–17 — 6, 10, 14, 80 and 128 px, appended so that no
existing index moves (05 §2) — and `PROTOCOL_VERSION` went from 5 to 6.
Nothing refuses an older client: Soli's encoder sends a session that settled
below 6 the nearest older step, ties down (`StyleRecord::for_protocol`, one
call in the style table every `DefStyle` passes), on the socket, on
`GET /_eui/view?v=` and through `eui_render`. Pinned by
`a_space_step_an_older_session_lacks_falls_back` (eui-proto),
`the_space_scale_appends_tailwinds_half_steps` (eui-theme, which derives the
fallbacks from the pixels), and in lang
`a_space_step_an_older_client_lacks_falls_back` and
`a_one_shot_render_is_sent_the_space_steps_its_version_has`. The reference
client does not in fact refuse an index past its scale — `check_style` is
tested but called nowhere on the `DefStyle` path, and layout reads such an
index as 0 px or `auto` — so what the fallback saves a version-5 client from
is a silently collapsed gap, not the refused batch 05 §2 says it owes.
The six servers in `clients/` are unchanged: each is its own repository,
still at protocol 4, with the thirteen-step table in its `theme` helper, so a
session with them never reaches 6 and never carries 13–17 unless a view
writes the index by hand. Raising one to 6 is that table's five entries and
the same fallback in its style encoder.

The catalogue is 571 definitions over six files. `tests/tw_spec.sl` is 23
tests and 591 assertions, one of which sends every one of the 302 example
classes through the real encoder (`eui_render`); the demo application's specs
are 14 files, 85 tests, 1 010 assertions (counted 2026-09-27). The gallery's
Catalogue section opens with a card written in nothing but class strings.

**What a node says about its place** (2026-09-27), still with nothing on the
wire. `tw()` refused `ml-auto`, `flex-row-reverse`, `border-b-indigo-600`,
`top-0`, `aspect-square` and a handful of names for what EUI already does;
it takes them now, where they have an exact meaning. An auto margin is
placed by the box the node is put in: `node()` — so any `row`, `column` or
box, with classes or without — turns a child's `ml-auto` into a spacer
along its line or a `self` across it, and a reversed box is its children
the other way round with `justify` turned to match. A side's border colour
is the box's one `border_color` when every drawn side comes out the same,
worked out in the stylesheet's order (a side's class over the box's,
a state or a wider breakpoint over both), and raises naming the two colours
otherwise. In a `stack`, `top-*`, `right-*`, `bottom-*`, `left-*` and
`inset-*` are `self`, a `position` naming the edge across, and a margin. A
ratio is the height
worked out from a width in px, or the reverse. `flex-grow`/`flex-shrink`,
`justify-normal`, `z-auto`, `max-w-none`, `ring-0` and eleven classes that
are what every node already is (`appearance-none`, `list-none`,
`text-wrap` …) are taken; the light and black weights land on the nearest
of the four faces, an approximation written down with the others.
[Tailwind classes](/docs/tailwind#placed-by-the-parent) has the rules.

**An absolute child names its edge: protocol 7** (2026-09-27). A stack
placed every child across by the **stack's** `justify` (`place_stack` in
`eui-layout`) — 04 §5 said "`justify` on the horizontal" without saying
whose, and a first draft of `right-0` above took it for the child's: a
snapshot put the `top-0 right-0` dot on the left. So a badge at a card's top
right beside children that start at the left had no spelling, and wrapping
it in a full-width transparent row would have taken the pointer across that
whole strip (06 §2: the topmost node takes it, handler or not). `position`
gains 3 `absolute_start`, 4 `absolute_center` and 5 `absolute_end` —
absolute in every respect, placed across as that `justify` would place it —
and `PROTOCOL_VERSION` went from 6 to 7. It cost one match in the layout
and no byte: the record stays 64 bytes. A session below 7 is sent
`absolute` (`StyleRecord::for_protocol`), placed as it always was; lang's
encoder takes the three words. The six servers in `clients/` stay at
protocol 4 and are unchanged. Tests: `an_absolute_child_may_name_its_own_edge_across_a_stack`
(eui-layout), `an_absolute_child_naming_its_edge_is_version_7` (eui-proto),
and in lang `an_absolute_child_naming_its_edge_is_plain_absolute_below_7`.

**Gradients, pulse and bounce, as the rest of protocol 6** (2026-09-24).
`tw()` refused `bg-gradient-*`, `from-*`, `via-*`, `to-*`, `animate-pulse`
and `animate-bounce`; it takes them now, and none of them is an
approximation. A gradient is a table like the colours — `DefGradient`
(`0x16`: an angle, two or three stops of a `ColorRef` and a position in
255ths; at most 1 023 a session and per island) — and a record's `bg` names
it by a `ColorRef` in `0x4000..=0x7FFF`, carved from the reserved role ids,
which `fg`, `border_color` and a prop colour are refused for (02 §3.2,
§5.3). The angle is CSS's degrees or one of CSS's four corner keywords, whose
direction the box decides, so `bg-gradient-to-tr` on a wide banner is the
banner's own diagonal and not 45°. Stops are roles or literals, mixed in
premultiplied sRGB as CSS mixes them, and a gradient of roles follows dark
mode like any role. It is painted by the rounded-rect pipeline it always
was: the first stop in `fill`, the other two in the 16-bit `from` a
transition uses, the positions and the angle code in `uv` — fields a solid
box leaves empty — so corners, border, shadow, opacity, clip and a `blur`
behave over it unchanged. The price is that its colours do not ease (03
§5): a change into or out of a gradient snaps its colours and eases its
opacity. Two flat `u32` stops' worth of inter-stage variables were the most
WebGL2's 31 components had room for; the vertex stage turns the positions
into how far along each segment a fragment is, so nothing else was needed.

`pulse` and `bounce` are `animation` bits 8 and 16, Tailwind's keyframes to
the curve, and cost what `spin` does: the factor and the lift are the vertex
stage's, from the window's clock, the list is the same list every frame, and
a frame owed to them alone is the last one drawn again. A pulse needed a
flag; a bounce needed the height of the node it lifts, which no quad of it
carries, so **the instance grew from 128 bytes to 132** —
`std::mem::size_of::<Quad>()`, pinned in
`a_pulsing_or_bouncing_node_paints_the_same_list_whatever_the_clock` — and
the worker pipe carries it on the mask bit the always-present rect used to
spend. Painting only: the node is laid out and hit where it rests.

A session below 6 decodes none of it, so Soli sends such a session the
gradient's first stop as a solid `bg` and records without bits 8 and 16
(`StyleRecord::for_protocol`, and the encoder's `bg`), on the socket, on
`GET /_eui/view?v=` and through `eui_render`. `SNAPSHOT_AGE` now moves the
window's clock as well as the list's, which is how a pulse part way down and
a bounce part way up are photographed. The six servers in `clients/` stay at
protocol 4 and are unchanged: a gradient or either bit from one of them is
a view writing the bytes by hand. Tests: `a_gradient_definition_round_trips`,
`a_gradient_is_refused_outside_its_rules`,
`pulse_and_bounce_and_a_gradient_are_version_6`, `def_gradient_bytes`
(eui-proto); `a_gradient_is_defined_once_and_named_only_after` (eui-tree);
five pixel and paint tests in `render.rs`;
`a_change_to_or_from_a_gradient_does_not_ease_its_colours` (driver); and in
lang `a_gradient_background_is_defined_once_per_session`,
`an_older_session_is_sent_a_gradients_first_stop_and_no_pulse_or_bounce` and
`a_one_shot_render_below_6_carries_no_gradient_and_no_pulse`. The gallery's
Tailwind card opens with a gradient banner, a pulsing skeleton and a
bouncing arrow.

**A whole application in those classes.** `helpdesk`, the demo application's
twelfth component, is a support desk for an invented scheduling product:
a white sidebar with counts, a top bar with the search and an account menu,
an inbox with Open / Pending / Solved tabs and eight rows a page, a ticket
with its thread (the customer's messages, the team's replies, internal notes
on the yellow wash, and a line for every property changed), a composer, and
status, priority and assignee selects that move the ticket; customers with
search, four stat cards and two charts, and a settings page whose Save
answers with a toast. Every style is a `tw()` string, a catalogue builder or
a role — no colour is written down — and below 1024 px the sidebar becomes
a drawer. Its queue is seeded into the session's state, so it needs no table.
The reducer is `app/services/helpdesk_desk.sl` and `tests/helpdesk_spec.sl`
holds it to 23 tests and 66 assertions; the view is 823 lines. Measured with
`snapshot` at 1280×800, the inbox is 236 nodes, a ticket with three
messages 156, customers 201, reports 183, settings 129.

It was first written round two things that are not so, and both are gone
from it (2026-09-24). The sidebar's current row, the current tab and a
switch used to carry their state in their key, so that they were replaced
rather than restyled, because "a node whose only change is its style keeps
the style it was mounted with" — which was never true. The server sends the
`SetStyle` and the client applies it; what was wrong was the picture. Those
nodes carry a `transition`, a restyled node is a quad that eases between two
colours on the vertex stage's clock, and `snapshot` drew the list at age 0,
so every photograph taken straight after a key or a click showed the colour
being *left*. `SNAPSHOT_SETTLE` could not help while it ran before the keys.
The tool now runs transitions to their end before it draws, unless
`SNAPSHOT_AGE` asks for a frame in flight
(`the_picture_is_taken_after_the_transition_lands`), and the server is pinned
to one `SetStyle` per restyled row, keyed or not, in lang's
`a_style_only_change_is_one_set_style_per_row_keyed_or_not`. Their keys are
their identity now (`hdnav:rail:inbox`, `hdtab:Open`, `hdsw:digest`), and a
click restyles them in place. And the two searches and the composer drew a
placeholder as a muted line stacked under a transparent field, put out by a
local `focus` chunk; they carry a real `placeholder` (03 §3), drawn by the
client in `text.muted` while the field is empty, never part of the value.
The search is Tailwind UI's input with a leading icon — the field is the
outlined box, so its own focus paints the accent edge — and the composer is
its comment form, the buttons on the same white as the textarea, which also
took away the grey footer that hid the box's bottom-right edge.

The rest of that pass is what `tw()` has gained since: the table bodies,
the narrow lists, the customer card's facts and its recent tickets are
`divide-y` columns rather than a `border-b` on every row, the thread is
`space-y-6`, the page body `mx-auto`, the top bar's padding
`px-4 sm:px-6 lg:px-8`, and the half steps are where Tailwind UI writes them
(`py-3.5` table heads, `px-2.5 py-0.5` count pills, `gap-x-1.5` for a
priority's dot, `p-1.5` round the account button, `mt-2.5` under it). The
recent tickets sit flush with their heading instead of 8 px in — a hover
wash would need `-mx-2`, and EUI has no negative margin, so the subject
turns to the accent under the pointer instead. The account menu hangs by its
right edge under the button: a popover starts at its anchor's left edge and
is clamped into the window (04 §5), so the panel is a transparent box as
wide as the menu plus the top bar's right padding, with the menu at its
end. The sidebar against the drawer, the tables against stacked lists, and
the split ticket and settings layouts are still width branches, because
each changes the tree or is decided by the content width, not by a
breakpoint.

**And a landing page** (2026-09-27). `site`, the thirteenth component, is
the other shape a Tailwind site takes: a marketing page for an invented
deploy-preview service, in `site_controller.sl` (424 lines). Nav with the
CTA pushed right by `ml-auto`, a gradient hero with a `canvas` bar chart and
a LIVE badge at `absolute top-6 right-6` (protocol 7), stats and feature
cards on `grid-cols-N`, tabs underlined with `border-b-2 border-b-indigo-600`,
two split rows, one `flex-row-reverse`, pricing whose monthly/yearly toggle
changes three prices on the server, a `divide-y` FAQ, a signup field with a
placeholder, and a footer. One literal colour, a gradient stop; the rest
are roles, so dark mode needed nothing. Measured on 2026-09-27 on a local
server that opted it into `GET /_eui/view/site` (the demo's routes do not:
the deploy's pinned Soli 2.3.3 refuses `{"static": ...}`), the first render
is 14,395 bytes (4,709 gzipped), 272 nodes and 564 quads at 1 280 px and
14,016 bytes, 261 nodes at 390 px, and `snapshot --view` of that response
draws the same PNG as `--soli` over a socket. After the toggle, the client
measured 111 nodes and took 1,547 from its memo: 0.2 ms of layout against
5 ms for the first frame. Like the gallery's Tailwind card, it asks the
encoder it runs on, once, whether it takes protocol 6 and 7 styles, and on
a released Soli draws solid fills for the gradients, no pulse, and its two
corner badges from a `justify-end` stack instead of `right-6` — the same
picture; checked by opening it on Soli 2.3.3 and 2.4.2. The deploy pins
2.5.5 since, which is what the server runs.

**And a dense table** (2026-10-12). `campaigns`, the twentieth component,
is the screen an analytics product is built around: thirty ad campaigns for
an invented outdoor brand under six figures for what is in view (spend
against budget, impressions and CTR, conversions, blended CPA and ROAS,
how many sit below the 4.3x target), then a search, a status filter, a
column picker and a density setting, and a table sorted by any header.
Each row is a channel mark, the name over its market and audience, a
status badge, a figure over what it means ("$75.2K" over "94% of $80K",
a count over its change, coloured by whether the change is good news for
that figure), a 16-day sparkline, and two meters — ROAS with a tick at the
target, grey until the bar crosses it, and the share of new buyers. The
sparkline and the meters are one `canvas` each: an `area` in `info.subtle`
under a `series.1` line with a dot on today, and two or three filled
rectangles. Rows tick, the header box ticks the page (half-ticked when some
are), and what is ticked can be paused or resumed together; a row's ⋯ menu
does the same for one, the badge and the figures following. Columns leave
in a fixed order as the window narrows — trend, new buyers, ROAS, CPA,
conversions — whenever the name would get less than 248 px, and below that
the table becomes a list of cards. The book is generated from a seed on every
call rather than kept in the session, so the state is only what the person
changed. The reducer is `app/services/campaigns_book.sl` (379 lines) and
`tests/campaigns_spec.sl` holds it to 16 tests and 120 assertions — one of
them caught "pause the ticked" reading the ticks after clearing them; the
view is 602 lines. Measured with `snapshot` on 2026-10-12, it is 477 nodes
and 2,135 quads at 1 280×800 and 352 nodes and 475 quads at 420 px. No
literal colour: the reference it was built from was a dark screen, and the
light one came free.

Since 2026-10-17 the same card is also the gallery's **Campaigns** section,
between Reports and Settings. Its events all start `cp_`, so the gallery's
handler hands them to the table's reducer by that prefix alone rather than
listing them, and they cannot be read as the gallery's own `search`, `page`
or `sort`; the table's state lives under the gallery's `cp` key, and what it
says goes through the gallery's toast. The card is drawn at the width the
gallery's content column leaves (`campaigns_card`), so at 1 280×800 the
trend column has already left: the section is 506 nodes and 1,157 quads
there.

**And a score** (2026-10-12). The catalogue has a notation family:
`score(src, opts)` engraves LilyPond's own input — `\relative`, clefs, keys,
metres, notes, rests, chords, ties, slurs and beams — into one `canvas`.
Lines, stems and bar lines are rectangles; noteheads, clefs, accidentals,
flags, beams and the slurs that thicken in the middle are fills, the new
path kind `5` (03 §1.1), cut from Emmentaler, LilyPond's own music font
(it began with Bravura's, the SMuFL reference, and changed on 2026-10-13
because side by side LilyPond's page simply looked better — rounder, heavier
heads). The 36 glyphs it needs live in `eui_builders_smufl.sl` (152 lines,
keyed by SMuFL's names, the font's OFL carried as comments); the engraver
is `eui_builders_score.sl`, 1 657 lines of Soli. Its spacing, stem,
beam and slur rules and its line thicknesses are LilyPond's, and set
beside LilyPond 2.24 at the same staff size the gallery's three excerpts
come out within two per cent of its widths. Measured 2026-10-13 at 640 px:
42, 75 and 66 paths, of which 19, 36 and 34 are fills, and **12 963,
21 663 and 21 789 bytes** on the wire (`eui_render`), engraved in 3.3, 6.8
and 4.8 ms. The bytes are
the outlines: a path is not a define-once table, so every notehead carries
its own thirty-odd numbers, and that is the first thing to change if a
score's size ever matters. `tests/score_spec.sl` holds the engraver and the
editor below to 23 tests (34 since the title page, below).

The demo application's twenty-first component, `score`, is an editor on
it. A–G write a note in the key's spelling and in the octave nearest the
last one, 2–7 are the durations as MuseScore numbers them, `.` `+` `-` `=`
`T` `S` dot, alter, tie and slur, the arrows step and select, and Ctrl+Z
undoes sixty edits; as in MuseScore, a duration pressed straight after a
note is for the next one, and pressed after choosing a note changes it.
The mouse does the same: a click selects the nearest note, a second click
moves it to the line or space under the pointer, a click past the end
writes a note there, and a palette of buttons drawn from the same outlines
does what the keys do. A note written across a bar line is cut and tied.
The LilyPond source sits under the staff and reads back when edited or
pasted; what the engraver refuses is said there and changes nothing. Play
mixes the tune into an eight-bit, 8 kHz `.wav` in Soli and hands it to
`eui_asset` (Frère Jacques, fourteen notes: 164 ms), and each note written
is played on its own. At 1 200×760 the editor is 152 nodes and 689 quads;
driven by `snapshot` through typing, clicking, pasting and narrowing to 420
px. Not checked without a sound card: the playhead lighting the note that
sounds, which rides `time_update`.

**And a title page** (2026-10-13). `score()` reads `\header` and sets it
as LilyPond's `bookTitleMarkup` does — title centred, huge and bold,
subtitle, poet left, composer and arranger right — and prints `\tempo`
marks over the staff, all from the letters of TeX Gyre Schola, LilyPond's
text face, kept as `eui_builders_letters.sl` (140 characters in a regular
and a bold weight, and since the tuplets ten italic digits: 343 lines,
129 KB, the catalogue's heaviest file, which
is why its numbers are whole thousandths of an em). A key or a metre may
change at any bar, with the old key's naturals; a change that opens a line
is announced at the end of the one before, after its bar line; each line
carries its bar number. `{"page": "a4"}` lays the music on A4 at LilyPond's
staff size with its margins, first-system indent, staff spacing and page
breaks, numbering pages after the first. A five-movement suite engraved
both ways (2026-10-13) comes out on one page in nine or ten systems against
LilyPond's nine, its line breaks mostly LilyPond's. Its page is **994
paths, 370 605 bytes** on the wire, engraved in 103 ms: every coordinate a
float and every glyph its own outline, so a page of music is the one thing
in the catalogue that would gain most from paths that are defined once and
placed many times. The editor gained title fields, a free tempo with printed
words, metres from 2/2 to 12/8, key, metre and tempo changes "from the
selected bar", and an A4 view whose pages each take their own clicks;
`tests/score_spec.sl` is 34 tests.

**And repeats** (2026-10-13). `score()` reads `\repeat volta` with its
`\alternative` endings and the `\bar` repeat signs, splits a start repeat
across a line break as LilyPond does, and reads `R1*4` as four bars of rest
— gathered into one bar with its count under `\compressEmptyMeasures`,
drawn as church rests up to ten bars and as LilyPond's wide bar beyond, and
counted in the bar numbers. Set beside LilyPond 2.24, a sixteen-bar test
with both endings and two runs of rest draws the same signs, brackets and
rests; the line breaks differ by a bar. The editor sets and clears repeat
signs at the selected bar and writes bars of rest in a row as one;
`tests/score_spec.sl` is 43 tests.

**And tuplets and breaks** (2026-10-13). `score()` reads `\tuplet`
(triplets, sextuplets, spans) and `\times`, beams their notes by the beat,
and numbers them in TeX Gyre Schola's italic — ten digits added to
`eui_builders_letters.sl`, whose generator (`xtask letters`) now takes
the italic face — with a bracket where no single beam holds
them. A whole note is 26 880 ticks (256 × 105) so that every tuplet of 3, 5,
6 or 7 lasts a whole number of them. `\break` and `\pageBreak` force a
line and a page. The editor makes triplets and sextuplets (Ctrl+3, Ctrl+6)
and sets breaks after the selected bar, and was reorganised: one writing
toolbar, and the score's settings and its bars in tabs that fold away.
`tests/score_spec.sl` is 53 tests.

**And a cache** (2026-10-13). Each worker keeps the last eight engravings,
by source, width and layout, and the last sixteen drawings of them, plain,
with where each note's paths are; lighting a note — a click, an arrow, the
playhead — copies only that note's paths in the accent. Measured on the
five-movement suite's A4 page (980 paths): engraving and drawing it is
110 ms; the same page with another note lit, 0.1 ms; the whole editor view
after a click on a note, 118 ms before and 8.3 ms after. The page's canvas
is still sent whole when a note is lit: one canvas per system is what
would send only the system that changed.

**And expression** (2026-10-13). `score()` draws dynamics in Emmentaler's
letters, hairpins, seven articulations and words over and under notes,
placed by LilyPond's rules and within a tenth of a space of LilyPond 2.24
on a test page; `eui_builders_smufl.sl` gained the seven dynamic letters
and eleven articulation glyphs. Both tables are `xtask`'s own output
(2026-10-13, Emmentaler and TeX Gyre Schola from LilyPond 2.24.4), and
`eui-render`'s fill and hairline tests pass. The editor has an Expression tab for them.
`tests/score_spec.sl` is 58 tests.

**And a canvas for each system** (2026-10-13). A page is a column of
canvases — its titles, then one per system — each system drawn in its own
frame, its paths cached under a signature of everything the drawing reads;
an edited note redraws one band, and the tree's diff sends only that one:
on the suite's page, about 36 KB (≈ 4 000 values) instead of about 420 KB
(47 783 values). Line breaking was made cheaper — each line's width is a
constant plus `max(ideal × k, least)` terms worked out once, so the
stretch that fills a line is arithmetic, and the courtesy widths are
taken once per bar — from 30 ms to 10 ms, and its result is kept for the
same widths. Changing a note in the five-movement suite, measured in the
editor: 140 ms on A4 and 180 ms on screen before, about 75 ms now (12 ms of
it the edit and the note's sound, 35 ms the engraving, the rest the
signatures, the one system redrawn and the view); a 14-note piece, about
20 ms. `tests/score_spec.sl` is 60 tests.

**And MIDI** (2026-10-13). `score_midi(src)` writes a Standard MIDI File
from the same source; on the dynamics test page, the five-movement suite
and the tuplets page its 24, 253 and 51 notes are LilyPond 2.24's — onset,
pitch and length — once its staccatissimo was cut to an eighth as
LilyPond's is. The editor's **Download MIDI** button was the first save in
the demo that writes anything: lang now answers a `file_save` handler's
`{"state": …, "save": bytes}` with `Blob` frames, and the snapshot tool's
`save:<name>` drive step answers the dialog and writes what arrives — a
201-byte `Frère-Jacques.mid` decoded with its title, its tempo of 100 and
its 14 notes. `tests/score_spec.sl` is 62 tests.

**And several staves** (2026-10-13). A piano staff (brace, bar lines
through), a staff group (bracket), a choir staff and plain `<< >>`, nested
or not, named with `instrumentName` / `shortInstrumentName`, inside
`\score { }` or not. Each staff is measured and spaced alone and all share
one row of columns for breaking and placing; the staves of a line stack
nine spaces apart or as their ink needs. The braces are LilyPond's, 36 of
`emmentaler-brace`'s 576 sizes, and the bracket's ends Emmentaler's —
`xtask smufl` takes the brace face as a third argument. A piano piece and
a three-instrument chorale engraved beside LilyPond 2.24 on A4: the same
lines, braces, brackets, names and spacing within a fraction of a space.
`score_midi` writes one track per staff, a channel each, with the staff's
`midiInstrument`: on both pieces every track's notes and program are
LilyPond's own MIDI's. `tests/score_spec.sl` is 65 tests.

**And a PDF** (2026-10-13). `score_pdf(src)` writes the A4 pages as a
vector PDF from the same paths (five points a space, quadratics turned
cubic, no fonts: every letter is an outline). `qpdf --check` passes on the
suite (268 KB), the three-instrument chorale (65 KB) and the piano piece
(53 KB); `pdftoppm` draws them as the screen does. The editor's
**Download PDF** writes a 30 866-byte `Frère-Jacques.pdf` through the same
`file_save` path as the MIDI. `tests/score_spec.sl` is 67 tests.

**And tracks in the editor** (2026-10-13). One track edited at a time —
its notes and clef are the state's, so every tool works unchanged — the
others kept aside; a row of buttons and Alt+↑/↓ switch; a Tracks tab sets
each one's name, instrument, volume, pan and mute; the full score under the
sheet lights each track's sounding note while Play runs and switches track
on a click. Bar-level marks come from the first track into every staff and
shorter tracks are filled with rests, so the staff group always engraves.
Play mixes the tracks: a three-instrument chorale of 19 seconds takes
1.1 s to mix, once, until the next edit. `score()` reads
`midiMaximumVolume` and `midiPanPosition`, and `score_midi` writes them as
controllers 7 and 10. Not seen on a screen: the playhead lighting the full
score, for want of an audio device in the headless snapshot — the tests
drive it. `tests/score_spec.sl` is 73 tests.

**And sound in the window** (2026-10-13, protocol 9). The client synthesizes
MIDI: an `audio` node's `src` may be a MIDI file and `notes` a list of
commands, played with the `soundfont` the node names or with the client's
own sixteen voices and a drum kit (`crates/eui-audio/src/midi.rs`,
`rustysynth` for banks). GeneralUser GS — 32,319,396 bytes, fetched by
`tools/fetch_soundfont.sh` and cut into three parts under the 16 MiB an
asset may weigh — parses in the decode pool in about 30 ms into 287 presets.
The editor's Play now sends the score's MIDI file (a few kilobytes; the
Beethoven exposition's is 18 KB) instead of mixing a `.wav` on the server,
and a note written goes as three commands. A fermata holds its note twice
its length, on every staff, in the file and in the playhead's timing.

**And an orchestra** (2026-10-13). The Examples menu loads the exposition of
Beethoven's Fifth: 12 staves, 124 bars, a 19,918-byte source that LilyPond
2.24 accepts without a warning and the editor reads back to the same bytes.
Measured with it loaded: moving the selection, about 50 ms; changing a note,
140–200 ms from the key to the view; the server worker peaks at 135 MB. What
made that possible: a long score is drawn a page at a time (only the page on
screen is engraved into canvases and sent), the full score is a track-strip
entry rather than a card under every edit, drawn at 65 % size (9 pages), and
the full source and the conductor's layout are memoised on a fingerprint
that costs 2 ms against the 100 ms they cost to write. A part's own staff
gathers its bars of rest (the flute's three pages become two).
`tests/score_spec.sl` is 96 tests.

**And two voices** (2026-10-13). A staff takes LilyPond's
`<< { … } \\ { … } >>`: the first voice's stems up and the second's down,
notes that start together in one column, each voice's beams, ties and slurs
its own, rests two spaces up or down, and a head a step from the other
voice's set a head to the right. The second voice is placed in the bars the
first made, under each bar's clef and key; its silences are spacers (`s`).
Both engravers do it, held together by three new golden pieces and eight
refusals (`eui-score`, 23 pieces, 38 refusals, all passing). In the editor a
track has a second voice: Voice 1 / Voice 2 beside the tools (Ctrl+Alt+1,
Ctrl+Alt+2), every key and click working on the voice chosen, an
insert-mode press in the second writing at the moment pressed; the source
gives the part `<< { first } \\ { second } >>`, the second filled with
spacers to the first's end. `tests/score_spec.sl` is 107 tests.

**And MIDI instruments** (2026-10-13, protocol 9, built and not yet heard
end to end). A node holding a `midi` handler hears the person's keyboard
(06 §1.4) through the new `midi` capability; the window opens the
platform's inputs (`midir`: ALSA, CoreMIDI, Windows MM) only while one asks,
and passes channel messages only. The driver's rules are tested
(`tests/driver.rs`); the editor's step input is written and specced. It is
not wired into the editor's view yet: soli has to speak EUI 9 first, and
soli builds against an eui revision from before the `Fetch` and `Asset`
frames, which lang does not handle.

**And a footer on the PDF** (2026-10-13). Every page of `score_pdf` ends
with a footer in grey on the 6 mm line: the title at the left — cut short
with an ellipsis before it reaches the number — and `2 / 3` at the right,
two steps smaller than the music's words; the PDF no longer sets the number
at the top. The A4 bottom margin is 12 mm rather than LilyPond's 6 so the
music stops above it; no corpus piece changed its page count. The titles
stand two spaces clear of the top margin and of the first system, on a
screen and on paper alike. A footer is outlines like every letter: 845
bytes for an untitled page's `1 / 1`, 7.6 KB for "Frère Jacques" (its PDF
30 840 → 38 432 bytes; Beethoven's three pages 556 312 → 582 174), the
music's own stream unchanged to within 4 bytes. The goldens were drawn
again by the Soli engraver — the same script draws the old ones back byte
for byte from the previous catalogue — and the Rust engraver agrees with
every path and every PDF byte. `tests/score_spec.sl` is 107 tests.

**And an editor that keeps its frame** (2026-10-13). An insert-mode press
in another value on a note no longer writes over it: the note stays, and
the new one goes into the track's second voice from the moment the note
starts — an eighth on a quarter sounds with it, stem down — and editing
carries on in that voice. A rest is still written over. The window is a
frame now: a bar across the top holds Play, Undo and the four title-page
fields side by side; the toolbar runs down the left in named groups (mode,
voice, value, accidental, join, add a note, change the note); and only the
score beside it scrolls. EUI has no `position: fixed`, so the toolbar and
the score are each exactly the window's height less the bar's 132 px, each
its own `scroll`. On the full score, where a click picks and writes
nothing, the toolbar drops the insert tool and the voices, and N and
Ctrl+Alt+1/2 do nothing there. The sheet is the window less the 212 px
toolbar: at 1 400 px it is 1 091 px wide, still 12 px a staff space.
`tests/score_spec.sl` is 113 tests.

**And an undo that does not grow the state** (2026-10-13). Moving notes in
the full score was slow, and slower the longer one worked. Measured on
Beethoven's exposition (12 tracks), with the native engraver, a note moved
with ↑ cost 32 ms in the handler and 19 ms in the view — but every undo step
copied all twelve tracks, so the state grew by **390 KB a move**
(783 → 1 173 → 1 564 KB over three) toward 23 MB at the 60-step limit, and
the server reads and writes the state whole as JSON at every event. A step
now copies the track edited and says which; an edit that changes other
tracks (one added, removed or moved, a change a bar carries on the first
track, a whole piece read) still copies them all. A move now adds **28 KB**
(420 → 448 → 476 KB) and the handler takes **2 ms**. Undo goes back to the
track the step was made on, and redo re-applies there. Still to cut: a move
in the full score resends its whole system, **307 KB** of canvas for 12
staves (a single track's sheet: 130 KB), since a band is a system — a band
per staff would need `eui-score`'s and the catalogue's band cutters and
lang's pin to move. `tests/score_spec.sl` is 114 tests.

**And a full score that re-lays only the part edited** (2026-10-17). On
`main`, Beethoven's exposition in the full score spent **258 ms** of view
on every ↑ (`EUI_TRACE`, `soli` 2.27.2, native engraver): the engraving was
6 ms and the drawing 2, and 230 ms was the editor writing the full score's
LilyPond in Soli — every one of the twelve parts laid out twice a render,
once for the note map and once for the source, and each part asking
`score_ed_ensemble_end`, which walked all 2 637 notes of all twelve tracks,
4 ms a question. Each part's music is now remembered on what its layout
reads — that part, the bar marks, the options, the piece's settings and the
ensemble's end — so an edit re-lays the part it touched and finds the other
eleven; the ensemble's end is asked once a pass and kept on the bar marks,
which are built fresh for each; and the full score no longer engraves the
single track it does not show. A ↑ is **37 ms** of view, a click that picks
a note 10 ms (was 22), the first full score 100–109 ms (was 244). The
picture after three edits is the baseline's byte for byte. Production does
not see this yet: `eui-data.solisoft.net` runs Soli 2.5.5, which predates
`eui_score_layout`, so it engraves in Soli — the exposition takes **about
30 s** to open there against 0.115 s on the 2.27.2 release. The same day the
demo moved onto a Soli of its own, 2.27.2, installed beside the site by its
deploy (deploy/README.md); after that, 3 opens of 4 took about 2.5 s end to
end and the fourth stalled. Since 2026-10-18 it runs on the server's own
`soli` again (2.28.1), as the other sites do, upgraded by whoever runs the
box; the deploy's checks boot the latest soli_lang release and say when the
server's differs.

**And a score editor that no longer breaks the pages served after it**
(2026-10-17). Four locals in the score editor and in `score()` were named
after functions — `button`, `chip` and `list`, the catalogue's builders,
and `music`, the Music component's handler — and Soli's scope is flat, so
assigning one rebinds the function for the whole worker. Once a worker had
drawn a score, the counter, the todo list, the gallery, the 10 000-row
table, the tracker, Music and tutorial steps 4 to 6 failed on it with
`Cannot call non-function value` (`pantry_5`'s "pre-existing" fault among
them): on a local 2.27.2 with 8 workers, 28 view failures over two rounds
of those components after the editor had run. They are `saver`, `chip_w`,
`in_order` and `staff_music` now, and the same rounds fail nothing. No
other top-level function in the application is the target of a bare
assignment (checked by script over `app/controllers` and `app/services`).

**And music the client engraves** (2026-10-17, protocol 9). A `score`
node (03 §1.4) carries LilyPond source; the client engraves it with
`eui-score`, the catalogue's own engraver, keeps the engraving until a prop
that moves the music changes, and draws exactly the paths the catalogue
would have sent: `a_score_is_drawn_from_the_catalogues_paths` paints a
score and a `canvas` holding `eui_score::paths` for the same source and
compares the two draw lists quad for quad. Two events come back:
`score_pick`, where in the music a press, a move while pressed or a release
landed — page, system, staff, line, the nearest note and its distance, the
notes either side and the fraction between — and `score_info`, the pages,
where each starts on each staff, and a refusal. `tests/score.rs` is eight
tests. On the build machine, release build, the score editor's Beethoven
exposition (thirteen staves, 16 KB) is engraved and painted by the client in
13 ms paged at 700 px and 16 ms on A4, and in 77 ms as one endless page of
14 371 paths. lang sends the source to a session of 9 — cut into 4 KiB
pieces when it is longer — and to an older one the catalogue's canvases,
engraved natively (`a_score_is_sent_as_source_from_protocol_9_and_as_paths_before`).
The score editor writes the node for a session of 9 and answers its
presses from `score_pick` and the note model, never from an engraving
(`tests/score_spec.sl`, six tests); over protocol 9 against a local server,
a note moved in Beethoven's full score is 29–35 ms of server time and a
render of Frère Jacques 4–7 ms, none of it engraving. The catalogue's
`score()` still draws canvases, because it runs on servers that do not
know the kind. Not done: the six libraries in `clients/` speak protocol 4
and have no engraver to fall back on, so a `score` waits until they reach
9; and protocol 9 is raised on the branch, not yet released.

**And music the client edits** (2026-10-17, protocol 10). A drag on a note
in the score editor used to be a server render for every line crossed; the
client now moves the selected note's pitch itself (03 §1.4) and reports
the pitches once they settle, in `score_edit` (06 §1.5, event `0x24`).
`eui-score` gained `edit`: a note found by its item number with the byte
range of each head's pitch in the source (character positions, so a title
with accents does not shift it), the editor's spelling in absolute
octaves, steps, semitones and octaves in the key, the reach of 14 half
spaces, and a rewrite that changes those bytes and no other
(`tests/edit.rs`, seven tests). The driver takes a press on the selected
note — a click selects and moves nothing; a drag moves the head by the lines
travelled — and the arrows, plays the note on the `voice` node, holds back
`score_info` while edits are unreported, and reports them after
`edit_after`, on blur, before any other event, or at once when the server's
own `src` overtakes them (`tests/score.rs`, seven new tests, 09 §13). lang
sends `score_edit` to sessions of 10 only, from Soli 2.28.1, and the
demo's editor declares it: it applies each entry it can check, with one
step of undo, and no longer moves a note on a second click. A `\relative` source is not edited. Not done: the note keys
(A–G, durations, rests), the palette and undo are still the server's —
steps 2 and 3.

**And music in any web page** (2026-10-18). `crates/eui-score-web` is
`eui-score` compiled to WebAssembly and drawing SVG, and `<eui-score>`
(`assets/web/eui-score.js`) is the element that loads it: a page shows a
LilyPond source read-only, with no session, no server and no GPU, laid out
to the element's width, a page at a time, in the page's own text colour.
Measured on 2026-10-18, as eui.solisoft.net serves it: the module is **593
KB, 175 KB with brotli** (218 KB with gzip); the client it is cut from is
8.8 MB, 2.6 MB with brotli. That day also found `wasm-opt` failing
in every deploy since binaryen 108 met rustc's default features, so both
modules had gone out unoptimised; with the features named it runs, and
saves 4–7% raw and nothing with brotli. In headless Chromium a page holding Frère
Jacques, a chord, page 2 of Beethoven's exposition (13 staves, 522 fills
and 463 rectangles) and a refused source drew all four in 101 ms from a
cold load; that Beethoven page is 230 KB of SVG. Its four tests
(`crates/eui-score-web/tests/svg.rs`) hold the SVG to the engraver's own
rectangles and fills, the refusal, the page count and the A4 sheet.
`xtask-web score` builds it into `www/public/eui-score/` with a demo page,
and the site's deploy does so on every push. The site's own page,
`/scores` (§09), shows a tune, Beethoven a page at a time with a pager the
page builds from `eui-score:engraved`, and a sheet of A4, in the site's
light and dark themes; `www/tests/scores_spec.sl` (5) holds the files it
fetches and the build it stamps. It imports the element from an inline
module, so a reader who arrives by a link — the site swaps `<body>` —
gets the scores drawn too.

**And formulas the client typesets** (2026-12-08, protocol 12). A `math`
node (03 §1.5) carries a formula's source; the client sets it with
`eui-math` — STIX Two Math, TeX's rules, the font's `MATH` metrics — and
draws exactly the paths the catalogue's `math()` sends an older session as
a canvas. The node is the ink box and reports its baseline, so a row of
text and formulas lines up; a new colour repaints the kept formula. Eight
client tests (`crates/eui-client/tests/math.rs`); the largest formula the
limits allow typesets in 0.35 ms in a release build.

**And LilyPond as it is written** (2026-10-18, protocol 11). The engraver
read the Soli engraver's subset and refused the rest, so a file found on
Mutopia — variables, a `\global`, `\new Voice`, `\lyricsto` — was refused
at its first line. It now reads, each construct set beside LilyPond 2.25's
own engraving of the same source while it was written (LilyPond from PyPI,
its fonts the ones the engraver's data was cut from): variables and
`\paper`/`\layout` blocks, `\language` (six), voices side by side with a
`\global` merged into the first, lyrics sung to a voice by name,
`\partial`, cadenzas, spacers anywhere, `\fixed`, `\transpose`, `q`,
`\repeat unfold` and `percent`, grace notes (four kinds), twelve clefs and
their octave figures with keys in LilyPond's places
(`key-signature-interface::alteration-positions`), fingerings, `\markup`,
`\mark`, `\ottava`, phrasing slurs, four ornaments, arpeggios, glissandi,
tremolos, and chord names, drums and a tablature as staves of their own.
Two things it did not do were wrong and are fixed with it: under
`\relative` a second voice was read from the pitch before `<<`, where
LilyPond reads it from the first voice's last; a system of several
staves kept room for the metre on its first bar and drew none; and a bar
line written in one staff was drawn on that staff alone, and spaced as the
first staff's, where LilyPond's is the system's — a lead sheet's `|.` ran
off the edge under its chord names. Four golden pieces now part from the
Soli engraver for the first and the last (`PARTED`).
`eui_score::protocol(src)` says which client a source needs — 9 for every
corpus piece but those three, 11 for the rest — and PROTOCOL_VERSION is 11.
The glyph data gained 17 Emmentaler glyphs through `xtask smufl` (smufl.json
71 848 → 88 446 bytes) and the italic face its letters through `xtask
letters` (10 → 142 characters; letters.json 127 134 → 192 346 bytes), every
existing outline byte for byte as it was. `tests/lilypond.rs` (14 tests)
holds the pitches, bars, chord names, drum places and keys, frets, string
numbers and protocol levels, and nineteen pieces that must engrave and play; with them the
engraver, the protocol, the web engraver and the client pass 614 tests.
`<eui-score>` grew with it: **804 KB, 236 KB with brotli** (built with
`wasm-opt -Oz` and the deploy's flags, measured 2026-10-18), against 593 and
175. `/scores` shows all of it in ten examples — voices, pickup and
transposition, grace notes, clefs, marks, ornaments, repeats, chord names,
drums, a tablature — each drawn, with its source under it; headless
Chromium drew the page's fourteen scores with no error. Setting them beside
LilyPond once more found three things, fixed with them: a string number the
note cannot be played on (`e\3`) gave a negative fret and is now passed
over as LilyPond passes it over, a string number is circled on the staff,
and a rehearsal mark beside an `\ottava`'s figure now stands over it.
Not done: three voices on a staff, several verses of lyrics, a voice
switching staves, `\override`, and the catalogue's Soli engraver, which
still reads only its own subset and the old voice pitches.

**And words that say what they are** (2026-10-13). The Score tab's
"Words" was the tempo's text: it is a **Tempo mark** now — the words, the
beat and its speed together, Printed / Not printed, and beside them what
the score will print over the first bar ("Moderato (♩ = 100)"). Words on a
note are one field with an Above / Below switch, Clear, and thirteen marks
a press each (dolce, espress., cantabile, legato, rit., rall., a tempo,
cresc., dim., poco a poco, sub., pizz., arco). The field sends what it
holds at every keystroke, and each used to be a step to undo — "dolce" was
five; a run of typing on one note's one side is one step now, a mark or
Clear pressed is a step of its own, and the field is keyed by the note, so
another note selected shows its own words. `tests/score_spec.sl` is 116
tests.

**And lyrics** (2026-10-13). `\addlyrics { Frè -- re Jac -- ques }` after a
staff's music, one verse a staff, in both engravers: a syllable a note of
the first voice, centred under its head; a note tied from the one before,
or under a slur after its first, holds the syllable before; `--` a hyphen
0.66 long centred in the gap (shorter where the syllables stand close, none
where they touch), `__` an extender to the last head held over, `_` a note
with none, and any letter a word has — the tokenizer reads the block as
words, not notation. A syllable claims half its width each side of its
head and 0.35 beyond (0.9 after it when a hyphen follows), so the columns
spread; the line stands 0.6 under everything the staff has below it and
never nearer the staff than 1.2, and the line's reach goes 0.6 past the
letters, which keeps a choir's next staff clear. Two new golden pieces
(`lyrics.ly`, `lyrics_choir.ly`) and six refusals: 25 pieces, 44 refusals,
the Rust engraver agreeing with every path and PDF byte; the 23 pieces
without lyrics draw exactly as before. The editor has a Lyrics tab: a
track's words, written after its music in braces, read back from a pasted
source, counted against the notes that take one, a run of typing one step
to undo. A server whose native engraver predates this refuses `\addlyrics`
until lang is built against this `eui-score`. `tests/score_spec.sl` is 121
tests.

**And a second voice that keeps out of the first's way** (2026-10-13). An
eighth written into the second voice on beat 1 and another on beat 2 —
`c''8 s8 c''8`, what Insert mode writes — were beamed together across the
spacer, the beam running through the first voice's notes: the beamer saw
the second voice's notes only, and a spacer is no item. A beam now stops
where a voice is silent between two notes. And voices that cross — the
stem-up voice under the stem-down one, as an added higher note in the
second voice makes them — stood in one column with their stems through
each other's heads: the first voice now stands a head to the right
whenever its lowest head comes within a step of the second's highest, a
unison and a second as before, a crossing too. In both engravers; the
source that showed it is a golden piece (`voices_crossed.ly`): 26 pieces,
no earlier one changed. `tests/score_spec.sl` is 122 tests.

**And two eighths under one quarter** (2026-10-13). In the second voice an
insert-mode press off a note wrote at the start of the first voice's note
nearest it, so the second of two eighths under a quarter — a press past
its middle — landed back on the first, or on the next beat. The press now
falls where it is between two of the first voice's heads, as that much of
the time between them rounded to the value chosen: on a head, its note's
start; half way along a quarter with an eighth chosen, the off-beat.
`tests/score_spec.sl` is 123 tests.

**And a band a staff** (2026-10-13). A note moved in the full score resent
its whole system — one canvas, every staff of it: on Beethoven's
exposition at 8 px a space a system's band is **158–255 KB** of paths. A
system of several staves is a band a staff now, cut half way between one
staff's lowest ink and the next one's highest (the stacking keeps a space
there, so a staff's ink is all in its band). The system is drawn once, as
before; each band takes its staff's paths and whatever else reaches into
it — the bar lines a brace or a bracket draws down from the staff above,
the brace, the bracket, the names — moved to its own top, and the canvas,
which always clips to its box, keeps its share. A staff's band is
**7–29 KB, 17 on average**, and a note moved resends that one: twelve times
less, for the same 623 KB in all (634 before). Drawn clipped and stacked,
the new cut and the old one differ by under a pixel's worth of
anti-aliasing at the seams on the six pieces of several staves (Beethoven:
0.7 of 2.9 million). Both engravers; the goldens hold the bands now, 108 of
them, and `golden.rs` compares each — no change in lang, whose
`eui_score_bands` builds them from the same fields. `tests/score_spec.sl`
is 124 tests.

**And both voices under the pointer** (2026-10-13). A note written into
the second voice leaves the editor in it, and the pointer picked only the
voice being edited: a click on a first-voice note found it in no map and
put the selection out. A click now picks a note of either voice, and
edits that voice; where both stand in one column, or a head apart, the
one whose note is nearest the pitch pressed. The editor's engraving gives
the second voice's map beside the first's. `tests/score_spec.sl` is 125
tests.

**And examples that show it** (2026-10-13). The Examples menu offers four
more public-domain pieces, each for something the editor does: *Au clair
de la lune* with its words (44 syllables for its 44 notes), Petzold's
*Minuet in G* on a piano's two staves, *Ode to Joy* in two voices on one
staff, and *Frère Jacques* as a round for three voices, each with its
words, entering two bars apart. Loading the *Ode* showed that a source's
second voice was read back as more notes of the first — 60 notes on one
voice — so a score with two voices lost them when pasted or reloaded: the
import now gives the second voice its own notes, silent up to each of its
blocks, and what the editor writes reads back the same. `tests/score_spec.sl`
is 126 tests.

## Not started

- The worker sandbox on macOS (`sandbox_init`) and Windows (AppContainer):
  the worker is its own process there, so a crash is contained, but it is
  not confined.
- A session over a pipe (01 §7) in five of the six servers — Python, PHP,
  Node, Go, Rust — and in Soli. The client and the Ruby server speak it.

**Specified, and not built — found by auditing `spec/` against the tree on
2026-09-20, and written here rather than left to be rediscovered.** Each of
these is decodable, several are emitted by the Soli server, and none of them
does anything on a client.

Six came off this list the same day. **`slot` lays out as a column** (03 §1)
now: it fell to the default arm and a `StyleRecord`'s default `display` is
`Row`, so every `slot` laid out as the opposite of the one thing its row in
the table says. The fix is not in the style cache — that is keyed by style id,
and a `slot` and a `box` share id `0` constantly — but in a `by_kind` applied
after it. And **`sizer` is invisible**: it had no arm in `paint.rs` and drew
its background, border and shadow like any box; its children still draw, since
what is invisible is the node and not what is inside it. Vectors in
`eui-layout/tests/layout.rs` and `eui-render/tests/render.rs`.

**`double_click` and `resize`** (06 §1) are emitted now too. Both had a
payload, a coalescing rule, a decoder and a Soli server that maps the word,
and no client had ever produced one — so a view that attached a handler
waited for ever. §2 gained the two rules that were never written down: a
double is a second click on the same *handler* within 500 ms and is emitted
**as well as** that click, and a third click starts a new pair rather than
reporting a second double; a `resize` fires on a change of size and never on
a move, and a node's first layout reports nothing, since a size that was
never anything else has not changed. The watch list for `resize` is rebuilt
when the tree changes rather than walked per frame, so an application that
does not use it pays nothing.

**`paired` motion** (03 §5.3) is resolved now. A node arriving under the key
one that just left was wearing flies out of that node's box instead of coming
from a direction — a whole normative section, a style byte since the format
had one, and `lang`'s `tree.rs` mapping the word, against two sites in
`driver.rs` that both returned `None`. Nothing is laid out to do it: the
arriving node was laid out for this frame and the departing node's box was
recorded on the frame it was last seen, so the pair is one interpolation
resolved once, and the page animation of §5.1 is resolved at paint, where the
painting of the departing subtree still exists. §5.3's bound is 10 §"Going
somewhere"'s eight pairs a change; a ninth is painted where the layout put
it.

**And then it was finished**, because the paragraph above described something
no application could reach and that would have looked wrong if it could.
Three things, each of which the vectors of the day before passed straight
through.

The **offset was between the two corners** and the vertex stage scales about
the arriving node's own **centre** — 03 §5.2's `scale` is 92 % about that
centre, and the painter has one pivot. Composed, they put the element half
the difference in the two sizes away from the box it was supposed to fly out
of: always, since a shared element the same size on both sides is not one.
`paired` is the only motion that carries an offset *and* a scale, which is
how a corner delta stood there looking right — and the vector that pinned it
put both of its nodes at the same origin, where the two conventions agree by
accident. The new one differs in origin and in size, and there is a second, a
layer down in `eui-render`, on the composition itself: every other transform
vector in that file scales by one.

**Departures were read off the exit list**, which never had them. A release
notes only the **root** of what it let go — deliberately, since walking the
subtree would hand a client a hundred thousand ids to throw away — and a
server's diff matches keys among siblings, so a page swap names the page and
nothing inside it. The thumbnail a panel grows out of is never the node the
change names, so pairing fired for a shared element that *was* the page and
for nothing else. It is read from the box map now: a key whose recorded node
the tree no longer holds is a key that left, wherever it sat. That map is
swept at each paint rather than on a timer, which is also §5.2's "no paint
between them" made structural — a box is a partner's for one change and not
for the rest of the session. `Session::exits()` was added for the old route
and has gone with it; `take_exits` is what the page animation uses and is
untouched.

The map is keyed by `(owner, key)` now, not by the bare atom. 01 §2.7 gives
an island its own atom table, so atom 7 on the page and atom 7 in an island
are two different names wearing one number, and a bare key would have let a
page's shared element pair with an island's. (`Arena::by_key`, which a local
handler's `set_style` resolves through, is still bare — a wider fault than
this one and not fixed here.)

`MAX_PAIRS` was sixteen and is eight, which is what 10 §"Going somewhere" has
said all along. Sixteen was also undeliverable: a quad's transform slot is
four bits, `MAX_XFORMS` is fifteen, and the arriving and departing pages take
one each.

The catalogue can ask for one now — `shared_element(name, node)` beside
`nav_page`, restyling rather than wrapping for the reason `nav_page` gives —
and the ERP demo's customers section is one: narrow, the list and the detail
are two pages of a stack, and the account's disc flies from the row into the
header, 24 px to 36 px, across the whole page. Wide, the two are side by side
and nothing leaves, so no pair is made: two live nodes under one name is a
name that means two things.

Last, `EUI_TRACE=1` prints a line per pair — the two boxes when it resolves,
and which of the three ways it failed when it does not. §5.3 makes an
unresolved pair the ordinary case, which is exactly why a key spelt two ways
had been a page where nothing moved and nothing said so.

**06 §4's third check** exists now. The section asks a server to verify that
the node exists, that it carries a handler of that kind, and that the payload
has the shape §1 declares — and named `validate` as the place all three
happen. It did two. `EventKind::payload_fits` is the third, and it lives in
`eui-proto` rather than in a server because it is a fact about the wire
format and there are seven servers: six are separate ports of that crate and
the one in this workspace can call it. An integer is accepted where §1 asks
for a float — a coordinate of exactly zero is an integer to any encoder that
writes the narrowest form of a number — and never the reverse, since a
fractional button or row index is not a narrower spelling of anything.

§4 also said a failure "ends the session", which no implementation has ever
done and which `lang` argues against in twenty lines of comment. The spec now
says what the code does and why: the event is dropped, because ending a
session over one malformed frame costs a person their application for a mouse
movement, and makes a single bad frame an attack on every reader.

The rest are still open:

- **The manifest's `pin` field (01 §2.1).** Listed among the fields and
  absent from the normative key table three lines below it, so there is no
  wire encoding for it; `grep -ri spki crates/` is empty. 08 §1's "a client
  that supports pinning MUST honour them" is satisfied by no client
  supporting it.
- **`Ping` from the client (01 §7).** The rule is symmetric — whichever side
  has been silent for 30 s sends one — and only the server does. The client
  answers a `Ping` and never starts one.
- **`Blob` (01 §6), server to client.** `examples/counter-server` sends one;
  `lang/src/serve/eui/session.rs` refuses it and none of the six SDKs
  implements it. The client half is built and has nothing to talk to.
- Selecting text that is not in a field, and copying it. Selection and
  `Ctrl+C` belong to `input` and `textarea`; a table cell, a label or a
  `code_block` cannot be selected, which is a browser freebie people reach
  for without thinking. Related: there is no find-in-page.
- Printing, and anything that would produce a PDF.

## Scope, stated plainly

Writing a renderer means rewriting what a browser gives away for free: text
shaping, input methods, accessibility, selection. That is the real cost of
this project, and it is not hidden in a later milestone. The first stage
delivered the protocol, the layout engine, a renderer, a working client and
about fifteen widgets; the second added the rest of the catalogue, keyboard
focus, input methods, transitions, shadows and charts; the third put the
decoder in a confined process. Mobile is the fourth, and it is where the
third stops being free: the confined process it bought does not exist on
Android, and saying that plainly is worth more than a fifteenth widget.

## The Soli integration is additive

`lang/` is a production binary at 2.3.7, 294 339 lines. EUI enters it as
`src/serve/eui/` behind a cargo feature, `eui` — a child of `serve` rather
than the planned `src/eui/`, so it can reuse `serve`'s private helpers
instead of duplicating them. With the feature off, none of it is compiled.
It is **on** by default now, and was described here as off long after it
stopped being: it is in `lang/Cargo.toml`'s `default` list, which is why a
stale `rev =` pin on the eui crates takes the whole of `cargo test` down
with it rather than one optional job.
