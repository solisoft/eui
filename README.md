# EUI

A protocol for delivering application interfaces over HTTPS without HTML, CSS,
or JavaScript. The server sends an interface tree that is **already resolved**,
in a compact binary encoding; a native Rust client applies it, lays it out, and
draws it on the GPU.

The point is not the bytes, and it is worth saying why rather than leaving it
as modesty. A 50-row table is 4 619 B against 14 362 B of HTML — but gzip the
pair and the HTML is *smaller*, 910 B to 1 491 B, because its bulk is the same
tag repeated fifty times and that is exactly what a compressor removes. EUI
removed it already, so there is little left to squeeze.

The point is what the client no longer does: no tolerant parse, no selector
matching, no cascade resolution, no reflow of an untyped tree, no JIT.
Compression makes that worse, not better — the machine inflates the page and
then does all of it anyway. And after the first paint the comparison stops
being close: a changed cell is 22 B, where HTML has no update to send at all.

## Layout

```
spec/        00–11, all normative; 09 says what conforming means, 10 has the numbers
crates/
  eui-proto  encode and decode. No dependencies, no unsafe            [built]
  eui-tree   session tables, node arena, patch application           [built]
  eui-theme  roles and scales to pixels; contrast by construction     [built]
  eui-layout flow, stack, grid, scroll, virtualised list             [built]
  eui-text   shaping and glyph rasterisation, embedded fonts only    [built]
  eui-shader what a scene's WGSL must be before the window compiles  [built]
  eui-render one instanced rounded-rect pipeline over wgpu, atlas,
             and a 3D scene rendered off-screen beside it             [built]
  eui-vm     local-handler bytecode: verifier and metered interpreter [built]
  eui-audio  the mixer and the device thread behind a `sound` node     [built]
  eui-video  frames for a `video` node: GIF and animated WebP          [built]
  eui-math   LaTeX formulas rendered as canvas paths or SVG          [built]
  eui-score  LilyPond input engraved into canvas paths, MIDI and PDF:
             the catalogue's score() engraver, native for lang, and
             protocol 11's chords, drums, tablature, voices, graces [built]
  eui-cursor where the pointer is during a drag, which no backend says [built]
  eui-wayland the drop half of 03 §3.2 and the keymap, which winit
              does not report and does not share                       [built]
  eui-client driver, WSS transport and a pipe (eui --pipe), manifest check, assets, winit,
             keyboard focus, editing, IME, AccessKit, transitions,
             file dialogs, touch, a session that survives its socket [built]
  eui-android the shared object Android loads, and its packaging   [untested]
  eui-ios     the static library Xcode links, and its entry point  [untested]
  eui-package `eui package android|ios`: an application's own APK or
              iOS bundle from its eui.toml, nothing compiled  [built; no device yet]
  eui-uikit   the one UIKit question winit does not answer         [untested]
  eui-web     where a page's client starts, on wasm32                 [built]
  eui-score-web  <eui-score>: eui-score on wasm32 drawing SVG, read only [built]
examples/
  counter-server  the counter as a hand-written Rust server, on loopback
  demo-app        counter, todo, a 10 000-row table, a gallery, Atrium —
                  a team messenger — a Tailwind UI-style help desk, a
                  campaign-performance table with sparklines and meters, a
                  score editor that engraves and plays LilyPond input, and a
                  landing page written in tw() classes, as a Soli app; the catalogue (buttons to date pickers to charts)
                  is app/controllers/eui_builders*.sl, and the documentation's
                  tutorial is app/controllers/tutorial_controller.sl
  snapshot        render the counter, or any live Soli component, off-screen
clients/     the protocol's server half in six more languages, each its own
             repository and each with no runtime dependencies: eui-ruby,
             eui-python, eui-php, eui-node, eui-go, eui-rust.
             `clients/eui-ruby/bench` holds the same application written seven
             times and the one driver that times them all
doc/         the documentation site, itself a Soli app
www/         the public site, itself a Soli app
xtask/       `bench` measures the budgets; `conform` runs every vector of spec/09
assets/      the icon: `icon/eui.svg` is the source, and every raster the three
             platforms want is rendered from it by `scripts/make-icons.py`
deny.toml    cargo-deny policy; crates/eui-proto/fuzz has four fuzz targets
rustfmt.toml one formatting, enforced; 200 columns, not rustfmt's default 100
```

`doc/docs/eui/status.md` says, crate by crate, what is built and tested,
what is specified, and what is not started — the worker sandbox on macOS
and Windows, and how far the phones have got.

## Get it

Releases are tagged `vX.Y.Z`, and the minor number is the protocol version
the client speaks — `v0.7.0` speaks EUI 7. What each one changed is in
[`CHANGELOG.md`](CHANGELOG.md); between tags, `rolling` is the tip of `main`.

Every push to `main` builds the client for all five platforms and replaces
[the rolling build](https://github.com/solisoft/eui/releases/tag/rolling)
with it, so these links always point at the newest one. Tagged versions are
under [releases](https://github.com/solisoft/eui/releases).

| | download | how it goes on |
|---|---|---|
| Linux | [`eui-x86_64-linux.tar.gz`](https://github.com/solisoft/eui/releases/download/rolling/eui-x86_64-linux.tar.gz) | unpack and run |
| macOS | [`EUI-aarch64-macos.dmg`](https://github.com/solisoft/eui/releases/download/rolling/EUI-aarch64-macos.dmg) | open, drag across |
| Windows | [`eui-x86_64-windows.zip`](https://github.com/solisoft/eui/releases/download/rolling/eui-x86_64-windows.zip) | unpack and run |
| Android | [`eui.apk`](https://github.com/solisoft/eui/releases/download/rolling/eui.apk) | `adb install -r eui.apk` |
| iOS, simulator | [`EUI-ios-simulator.zip`](https://github.com/solisoft/eui/releases/download/rolling/EUI-ios-simulator.zip) | `xcrun simctl install booted EUI.app` |
| iOS, device | [`EUI-ios-device-unsigned.zip`](https://github.com/solisoft/eui/releases/download/rolling/EUI-ios-device-unsigned.zip) | sign it first — see below |

The window carries the commit it was built from in its title, so a build
from the wrong run can be told from the right one at a glance, and
`eui --version` says the same on a terminal: `eui 0.7.1, protocol 7, commit
6563617`.

On anything with a shell, `scripts/install.sh` is the table above done by
`uname`: it picks the build that matches the machine, unpacks it, and leaves
the binary in `~/.local/bin` — or wherever `EUI_DEST` says.

```sh
curl -fsSL https://raw.githubusercontent.com/solisoft/eui/main/scripts/install.sh | sh
```

It says which build it found in place, which it fetched, and which it
installed — read out of each binary rather than asked of it, since a client
older than `--version` would open a window — so an update that changed
nothing says so. It takes a tag, so `| sh -s v0.7.1` installs that release
rather than the rolling one, and it refuses rather than guesses where there
is no build: an Intel Mac and a Linux on ARM both `uname` perfectly well and
have nothing to download. On macOS it installs the bare binary, which is the thing a
`eui wss://…` command line wants; for `EUI.app` in `/Applications`, use the
script below instead.

On macOS, a build fetched by a browser is quarantined by the browser, and
the app is ad-hoc signed rather than notarised, so Gatekeeper refuses that
first launch — every time, on every new download. `scripts/install-macos.sh`
fetches the same zip with `curl`, which sets no quarantine at all, and puts
it in `/Applications`:

```sh
curl -fsSL https://raw.githubusercontent.com/solisoft/eui/main/scripts/install-macos.sh | bash
```

It reports the build it replaces and the one it installs the same way.

The APK is signed with Android's own debug key — the conventional
`~/.android/debug.keystore`, reused where it exists and minted where it does
not — which is what makes it installable without an account or a store. A CI
runner has none to reuse, so each rolling APK is signed afresh: if a device
already has an older one, `adb uninstall org.eui.client` before installing. The iOS device build is **unsigned**, because
no CI runner has an identity to sign with: give it one with
`EUI_IOS_IDENTITY=... ./scripts/make-ios-app.sh device`, or let Xcode or
`ios-deploy` sign it on the way to the phone. The simulator build needs
none of that.

Neither phone build has been run on a device by anyone yet.

Those packages are the client with a shell, for typing an address. An
application gets **its own**, with its name, icon and address, from one
command run in its directory. The command reads an `eui.toml` beside
`soli.toml` and compiles nothing:

```toml
[app]
url       = "https://mail.example.com"
component = "inbox"
label     = "Mail"
icon      = "public/icon.png"

[android]
package = "com.example.mail"

[ios]
bundle_id = "com.example.mail"
```

```sh
eui package android      # → dist/com.example.mail.apk, signed with a key kept in ~/.config/eui
eui package ios --sim    # → dist/Mail.app; on a Mac with [ios] identity, a signed .ipa too
```

[`doc/docs/eui/packaging.md`](doc/docs/eui/packaging.md) has the whole file
and what each step does.

## Try it

```sh
cargo fmt --all                                          # not optional: CI and `conform` both check it
cargo test                                               # 210 tests; pixel tests need any GPU adapter
cargo test -p eui-proto --test size_budget -- --nocapture # the wire numbers
cargo clippy --all-targets                               # must be silent
cargo run --release -p xtask -- bench                    # the budgets in spec/10; exits 1 on a miss
cargo run -p xtask -- conform                            # spec/09: tests, clippy -D warnings, the Soli suite with EUI_SOLI_BIN
cargo deny check                                         # advisories and licences, exceptions in deny.toml
cd doc && soli serve . --dev                             # the docs, on :5011

# The counter, end to end, in a window. It attaches a file and saves one, so
# it wants the two capabilities; stop and restart the server under it and the
# window gets its session back by itself (spec 01 §4.1).
cargo run -p counter-server                              # ws://127.0.0.1:5090
EUI_ALLOW_INSECURE_LOOPBACK=1 cargo run -p eui-client -- ws://127.0.0.1:5090 --allow fs.pick,fs.save

# A Soli app (../lang built with --features eui), with capabilities granted.
# The gallery is Meridian, whose Files section picks and takes files, so it
# wants `fs.pick` and `fs.save`; a capability left off here is a control
# that does nothing, and says so on stderr rather than on the glass.
../lang/target/debug/soli serve examples/demo-app --port 5011
EUI_ALLOW_INSECURE_LOOPBACK=1 cargo run -p eui-client -- ws://127.0.0.1:5011/_eui/session/gallery --allow clipboard.read,fs.pick,fs.save

# Atrium, the messenger. Open it twice against the one server: the two
# windows are two people, and each sees what the other types, sends, reacts
# to and attaches. The second `eui` hands its address to the first and
# exits, so the two windows are two windows of one process -- one adapter,
# one device, one set of pipelines, and still a confined worker each
# (08 §10). `--standalone` keeps a launch in a process of its own. What happened is pushed — `eui_wake` renders the other
# sessions where the counter moves — and what went stale on its own is found
# by the view's `wake` (06 §1.1), a tick, and a sequence number.
# The room lives in a module global, and a global belongs to one realtime
# worker — so the server it is served from wants SOLI_WS_WORKERS=1, or two
# windows land on different threads and hold different rooms.
SOLI_WS_WORKERS=1 ../lang/target/debug/soli serve examples/demo-app --port 5011
EUI_ALLOW_INSECURE_LOOPBACK=1 cargo run -p eui-client -- ws://127.0.0.1:5011/_eui/session/chat --allow fs.pick
```

### The phones

The half of the client with no platform in it builds for either phone with
no toolchain at all — no NDK, no Xcode, nothing but rustup — and `conform`
checks that it still does:

```sh
rustup target add aarch64-linux-android aarch64-apple-ios
cargo check --target aarch64-linux-android -p eui-proto -p eui-tree -p eui-theme -p eui-layout -p eui-text -p eui-vm
cargo check --target aarch64-apple-ios -p eui-proto -p eui-tree -p eui-theme -p eui-layout -p eui-text -p eui-vm
```

Above that they want a real toolchain, because `ring` and `blake3` compile
C. An application is one application and not a browser, so the address it
opens is baked in at build time; leave it out for a development build that
opens the shell and lets an address be typed.

```sh
# Android: wants the SDK and NDK ($ANDROID_HOME, $ANDROID_NDK_ROOT).
cargo install cargo-apk --locked
EUI_ANDROID_URL=wss://example.test/_eui/session/gallery ./scripts/make-android-apk.sh

# iOS: wants a Mac. `sim` needs no account, no profile and no device.
EUI_IOS_URL=wss://example.test/_eui/session/gallery ./scripts/make-ios-app.sh sim
EUI_IOS_URL=... EUI_IOS_IDENTITY="Apple Development: you@example.com" \
    ./scripts/make-ios-app.sh device
```

Either script leaves something installable in `dist/` and prints the command
that installs it. There is no Xcode project in any of this: winit calls
`UIApplicationMain` itself, so the iOS binary is a whole application and a
`.app` is that binary next to an `Info.plist`.

The static library is the other way in, for an Xcode project that already
exists and owns its `main`: link `libeui_ios.a`, declare
`void eui_start(void);` and call it.

Neither has run on a device, and everything past `cargo check` on iOS needs
a Mac. `doc/docs/eui/status.md` says what is done, what is not, and which of
the two matters — the driver runs in the window's process on both, because
Android will not `exec` a second binary out of an application's own storage
and iOS has no `exec` at all, so spec 08 §10's confined worker does not
exist there.

## Desktop commands

Open **Ctrl+K** (**Cmd+K** on macOS) and type part of a command.
Add **Shift** if the focused application uses that shortcut. Move with
the arrows, apply with **Enter**, or cancel with **Escape**. Recent
choices stay at the top for the current tab.

- Preview accent colours, density, text size and corners. These settings
  last for the current session. Reset appearance restores the defaults.
- Choose Phone or Tablet to cap the application width at 390 or 768
  logical pixels. Desktop restores the full window.
- With two tabs open, Split view shows the next tab alongside the active
  one. Click the right pane to bring it to the left for input. Choose
  Desktop to exit.
- Find labelled buttons from the application under **App**. A focused
  text field adds editing commands. **Ctrl/Cmd+Z** undoes a local edit,
  **Ctrl/Cmd+Shift+Z** redoes it. The field keeps up to 32 changes while
  focused. Passwords and values over 8 KiB are excluded from history.
  A replacement from the server starts a new history.

## Inspect a session

### Live desktop inspector

Press **F12** in an active desktop tab to open the native inspector.
The panel floats over the app, keeping its viewport and zoom unchanged.
It starts at the focused component or the root.

- Choose **Pick element** or press **Ctrl+Shift+C** while the panel is open.
  Hover to highlight the component under the pointer. Click to keep the
  selection. That click stays in the inspector. **Escape** cancels picking.
- Click a parent or child to navigate. Scroll over the panel to reach
  hidden rows. Use **Move panel** to see behind it.
- Read the box in logical pixels. Blue outlines the layout rectangle,
  green the inset after padding and orange the outer margin. Spacing
  runs clockwise from the top. IDs show the owner followed by the node.
- The chart tracks up to 60 app paints in the current tab. Amber bars
  exceed 16.67 ms. The time includes the worker round trip and excludes
  inspector rendering, GPU work and presentation. Layouts are cumulative.
  Session bytes count incoming messages and outgoing messages accepted by
  the main connection, excluding separate island and asset connections.
- Cycle the padding and radius scales to preview changes on every node
  sharing the selected style in this session. **Reset shared style** or
  closing the inspector restores the application style.
- Press **F12** again or **Escape** outside picking mode to close.

Opening the inspector does not start recording. The
local worker returns numeric metadata for one component, its parent and
up to eight children per page. It does not send text or property values.

### Offline replay

Open [EUI DevTools](tools/devtools/index.html) directly in a browser to
try the built-in focus example. To record your own desktop app, run the
client from this checkout through the Python 3 helper, then close the window.

```sh
python3 tools/devtools/record.py demo.euitrace target/debug/eui https://eui.solisoft.net/demo/score
```

Choose **Open trace** in the viewer. Click a component in the tree or the
wireframe, then step through frames to follow its focus and geometry.
**Pin frame** keeps a baseline while you scrub or switch sessions.
Select two files together to compare builds with the same node IDs.
**Rust assertion** gives you a check for an existing Driver test after it
has reproduced the interaction.

Recording is off by default. The helper sets `EUI_STANDALONE=1` and
`EUI_DEVTOOLS=1` for one run and saves only lines starting with
`EUI-DT1` from stderr. Use a fresh filename for each run. Keep traces
private. Even without text, key values, URLs or event payloads, timing,
structure and numeric identifiers can reveal activity. The viewer works
offline and accepts up to 48 MiB per selection.

Each driver records up to 16 MiB, the first 1,024 nodes in tree order and
the first 64 events between paints. The viewer flags truncation. Times
measure the driver's paint call, including layout, excluding trace output
and GPU work. Recording itself can slow down the app. Playback shows
layout rectangles in logical pixels and groups events at the next paint.
It does not replay network traffic or recreate the app's pixels.

## Where the design is written down

| | |
|---|---|
| Why it exists, and what it refuses | [`spec/00-rationale.md`](spec/00-rationale.md) |
| HTTPS discovery, manifest, session, framing | [`spec/01-transport.md`](spec/01-transport.md) |
| **Atoms, styles, nodes, patches — byte level** | [`spec/02-wire-format.md`](spec/02-wire-format.md) |
| **Roles, scales, and the resolution algorithm** | [`spec/05-theme.md`](spec/05-theme.md) |
| **The layout algorithm** | [`spec/04-layout.md`](spec/04-layout.md) |
| The numbers, and the tests behind them | [`spec/10-budgets.md`](spec/10-budgets.md) |

## Relationship to Soli

EUI is Soli's native interface layer. An EUI component is a LiveView
component whose view returns a node tree as plain data instead of HTML:

```soli
router_eui("counter", "live#counter", "live#counter_view")
```

The integration lives in `lang/src/serve/eui/` behind the cargo feature
`eui`, one of Soli's defaults; with it off, none of that code is compiled.
To run the counter through Soli:

```sh
(cd ../lang && cargo build --features eui)
../lang/target/debug/soli serve examples/demo-app --port 5011
EUI_ALLOW_INSECURE_LOOPBACK=1 cargo run -p eui-client -- ws://127.0.0.1:5011/_eui/session/counter
# or, headless:
EUI_SOLI_BIN=../lang/target/debug/soli cargo test -p eui-client --test soli_e2e
```

A new application starts with the catalogue in it:

```sh
soli new my-app --eui     # + app/controllers/eui_builders*.sl and a component
```

Those copies come from `examples/demo-app/app/controllers/`, where the
catalogue is edited. It is nine files — `eui_builders.sl` and its `_forms`,
`_charts`, `_feed`, `_markdown`, `_tw`, `_score`, `_smufl` and `_letters` companions — cut where the calls stopped
crossing, and they load into one namespace in no particular order. `scripts/sync-catalogue.sh`
updates the language repository and the mail example. Run
`scripts/sync-catalogue.sh --local --check` to check the example alone.
Omit `--local` to include the language repository. The check reports
missing, changed and obsolete files without modifying either checkout.

## Licence

The eui framework is under the MIT licence. The score engraver
(`crates/eui-score`, `eui-score-web`, `eui-score-server`) is under the GNU AGPL
3.0 or later, or a commercial licence; versions up to commit `b9959f5`
remain MIT. The math engine (`crates/eui-math`) declares GNU AGPL 3.0
or later. See `LICENSING.md`, and `CONTRIBUTING.md` before contributing.
