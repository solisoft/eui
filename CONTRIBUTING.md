# Contributing

Thank you for your interest in eui.

## Licence of contributions

- **The framework (MIT parts).** A contribution to an MIT-licensed crate is
  accepted under the MIT licence: by opening a pull request you state that you
  wrote it, or have the right to submit it, and that you license it under the
  MIT licence.
- **The score engraver (`eui-score`, `eui-score-web`, `eui-score-server`, in
  [`solisoft/eui-score`](https://github.com/solisoft/eui-score)).** These
  crates are offered under the AGPL 3.0 or later **and** under a commercial
  licence (`LICENSING.md`). A contribution to them can only be merged once
  you have signed the contributor licence agreement (`CLA.md`), which lets
  Solisoft distribute your contribution under both licences. Pull requests
  touching these crates without a signed CLA are closed unmerged.

## Origin of the code

Do not submit code copied or adapted from projects under other licences
(GPL engravers such as LilyPond or MuseScore in particular), even partly, and
do not translate their algorithms from their source. Describe the behaviour
you want in your own words and implement it from that description.

## Before opening a pull request

`cargo fmt`, `cargo clippy --all-targets`, `cargo test`, and for the engraver
the gallery comparison described in `CLAUDE.md`.
