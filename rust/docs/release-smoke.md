# Building, installing and smoke-testing

## Stage a build

```sh
rust/packaging/stage-release.sh --output /tmp/mtga-rust-stage
```

builds the release binary and puts `bin/mtga-draft-tool` in a new folder, plus
`share/applications/mtga-draft-tool.desktop` on Linux. It installs nothing.
`--platform linux|macos` and `--binary PATH` override the defaults. macOS builds
are not signed or notarized.

## Install (Linux)

Quit the running app, then copy the staged files:

```sh
install -Dm755 /tmp/mtga-rust-stage/bin/mtga-draft-tool ~/.local/bin/mtga-draft-tool
install -Dm644 /tmp/mtga-rust-stage/share/applications/mtga-draft-tool.desktop \
  ~/.local/share/applications/mtga-draft-tool-rust.desktop
```

The desktop entry runs `mtga-draft-tool` from `PATH`. The different file name
leaves the Python app's launcher in place.

## Smoke test under Sway

`rust/tools/sway-shot.sh` runs a build in an invisible Sway session, prints the
window's app ID and whether it floats, and takes a screenshot. It does not touch
the running desktop. Give it a scratch data folder:

```sh
data=$(mktemp -d)/data
rust/tools/sway-shot.sh /tmp/full.png 10 \
  /tmp/mtga-rust-stage/bin/mtga-draft-tool --data-dir "$data" --offline
rust/tools/sway-shot.sh /tmp/mini.png 10 \
  /tmp/mtga-rust-stage/bin/mtga-draft-tool --data-dir "$data" --offline --overlay
```

A new `--data-dir` starts with a copy of the Python app's data. To see a draft
in progress, cut a copy of `Player.log` after a `Draft.Notify` line and pass it
with `--file`.
