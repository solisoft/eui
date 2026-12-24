# What works today

This page is the honest summary. If it disagrees with the repository, the
repository is right.

```sh
cargo test --workspace                                     # client and protocol tests
cargo test -p eui-proto --test size_budget -- --nocapture  # wire numbers
cargo run -p xtask -- conform                              # spec/09 vectors
cargo run --release -p xtask -- bench                      # spec/10 budgets
```

## Crates at a glance

| Crate | Purpose | License | Status |
|---|---|---|---|
| `eui-proto` | Wire format encode/decode, zero deps, `#![forbid(unsafe_code)]`, panic lints denied | MIT | Built and tested |
| `eui-tree` | Session tables, node arena, `apply`, quotas, `#![forbid(unsafe_code)]` | MIT | Built and tested |
| `eui-theme` | OKLab/OKLCH resolution, contrast guaranteed by construction, `EUIT` codec | MIT | Built and tested |
| `eui-layout` | Flow, stack, grid, scroll, virtualised list, hit-testing, scroll fast-path | MIT | Built and tested |
| `eui-text` | `cosmic-text` shaping & rasterisation, embedded OFL faces only, font roles | MIT | Built and tested |
| `eui-shader` | `naga` verifier for scene WGSL modules | MIT | Built and tested |
| `eui-render` | Single instanced rounded-rect `wgpu` pipeline, R8/RGBA atlases, offscreen 3D scene | MIT | Built and tested |
| `eui-vm` | Local-handler bytecode verifier and fuel-metered interpreter | MIT | Built and tested |
| `eui-audio` | Mixer and device thread for `audio` nodes | MIT | Built and tested |
| `eui-video` | GIF and animated WebP decoding for `video` nodes | MIT | Built and tested |
| `eui-cursor` / `eui-wayland` / `eui-uikit` | Isolated platform `unsafe` shims | MIT | Built (`eui-uikit` untested on device) |
| `eui-client` | Driver, WSS/pipe transport, winit/wgpu window, worker sandbox, DevTools | MIT | Built and tested on Linux desktop |
| `eui-web` | Browser `wasm32` entry point | MIT | Built |
| `eui-package` | `eui package android|ios` bundle assembler | MIT | Built, untested on devices |
| `eui-android` / `eui-ios` | Phone entry points | MIT | Untested on devices |

### Extracted engravers (`solisoft/eui-score`)

The AGPL-3.0-or-later engraver crates (`eui-score`, `eui-score-server`,
`eui-score-web`, `eui-math`) live in the separate
[`solisoft/eui-score`](https://github.com/solisoft/eui-score) repository.
In `eui-client`, both are **optional Cargo features** (`score` and `math`,
enabled by default). Building with `--no-default-features` (omitting `score`
and `math`) yields a pure **MIT** client with zero AGPL dependencies.

## Key desktop capabilities (`eui-client`)

- **Driver:** session, layout, input dispatch (spec 06, no bubbling), local
  editing, theme mode switching, tested without a window or socket.
- **Transport:** WSS over TLS (binary frames only). `ws://` is refused unless
  the host is loopback and `EUI_ALLOW_INSECURE_LOOPBACK=1` is set (or the
  browser document itself was served from loopback).
- **Desktop commands:** **Ctrl+K** / **Cmd+K** (add Shift when the page claims
  K). Search labelled application buttons, contextual editing actions,
  session-local appearance previews, Phone/Tablet/Desktop widths, and Split view.
- **Text editing:** local undo/redo (**Ctrl/Cmd+Z**, **Ctrl/Cmd+Shift+Z**) up
  to 32 edits while focused; passwords and values over 8 KiB excluded.
- **DevTools:** **F12** opens the native inspector; **Ctrl+Shift+C** picks a
  component from the last layout. Parent/child navigation, box measurements,
  focus, paint timing and main connection byte totals are read-only; padding
  and corner controls preview shared-style overrides locally.
- **Offline replay:** `python3 tools/devtools/record.py demo.euitrace eui https://eui.solisoft.net`
  records desktop driver snapshots for inspection in `tools/devtools/index.html`.
- **Window:** `winit` in `ControlFlow::Wait` over `wgpu` 30 — no render loop;
  redraws only on incoming frames, input, or OS requests.

## Six more servers

`clients/eui-{ruby,python,php,node,go,rust}` each carry their own port of the
wire framing with no runtime dependencies. Protocol changes must be mirrored
across those six SDKs and `../lang`.

## Known gaps and not started

- **Mobile devices:** Android and iOS build and package, but **have not been
  run on a physical device**. Spec 08 §10's confined worker process does not
  exist on Android, iOS, or the web (`panic = "abort"` runs inside the app).
- **Pipe transport (01 §7):** spoken by the client and Ruby server; not yet
  in Python, PHP, Node, Go, Rust, or Soli.
- **`Arena::by_key`:** still keyed by bare atom instead of `(owner, key)`,
  unlike the paired-motion box map.
- **Manifest `pin` field (01 §2.1):** not yet encoded on the wire or enforced.
- **Client-initiated `Ping` (01 §7):** client replies to `Ping` but never starts one.
- **Server-to-client `Blob` (01 §6):** client half is built; `lang` and the six
  SDKs do not emit it.
- **Non-input text selection & copy:** only `input` and `textarea` support
  selection/`Ctrl+C`; no find-in-page and no PDF printing.

## Scope, stated plainly

Writing a renderer means rewriting what a browser gives away for free: text
shaping, input methods, accessibility, selection. That is the real cost of
this project. Detailed release-by-release history lives in
[`CHANGELOG.md`](https://github.com/solisoft/eui/blob/main/CHANGELOG.md) and
git history.

## Soli integration

EUI integrates into `../lang` behind the `eui` Cargo feature (`src/serve/eui/`),
which is enabled by default in `lang/Cargo.toml`.
