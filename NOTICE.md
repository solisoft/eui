# Third-party material

eui is © 2026 Olivier Bonnaure: the score engraver (`crates/eui-score`,
`eui-score-web`, `eui-score-server`) under the AGPL 3.0 or later or a commercial
licence, everything else under the MIT licence (`LICENSE`); see `LICENSING.md`.
Except the material below, each under its own licence, whose notices travel with it.

| Material | Where | Licence | Notice |
|---|---|---|---|
| Emmentaler, the music glyph outlines of the engraver (`smufl.json`, a table derived from Emmentaler-20; it stays under the OFL) | `crates/eui-score/data/` | SIL Open Font License 1.1, © the LilyPond authors | `crates/eui-score/data/LICENSE-Emmentaler.txt` |
| TeX Gyre Schola, the letters of the engraver (`letters.json`) | `crates/eui-score/data/` | GUST Font License | `crates/eui-score/data/LICENSE-TeX-Gyre.txt` |
| Inter, JetBrains Mono, Noto Sans Symbols, embedded in the client | `crates/eui-text/fonts/` | SIL Open Font License 1.1 | `crates/eui-text/fonts/OFL.txt` |
| IBM Plex, Instrument Serif, the website's fonts | `www/public/fonts/` | SIL Open Font License 1.1 | `www/public/fonts/OFL.txt` |
| Titillium Web, the documentation's font | `doc/public/fonts/` | SIL Open Font License 1.1 | `doc/public/fonts/OFL.txt` |
| symphonia (audio decoding in the native client) | Cargo dependency of `eui-audio` | MPL-2.0 | source: https://github.com/pdeljanov/Symphonia |

The engraver crates (`eui-score`, `eui-score-web`, `eui-score-server`)
depend on serde_json, and in the browser on wasm-bindgen (MIT or
Apache-2.0); an application that ships them carries their notices (Score
writes them with its modules: `scripts/third-party-notices.py`).
