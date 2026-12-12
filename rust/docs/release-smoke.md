# Rust artifact staging and smoke checklist

The Rust desktop is not yet a replacement for the Python app.  These steps make
an inspectable native artifact only; they do not install it, update a launcher,
or touch the Python app's data directory.

## Stage an artifact

From the repository root, build and stage into a new disposable directory:

```sh
rust/packaging/stage-release.sh --platform linux --output /tmp/mtga-rust-stage
# On macOS:
rust/packaging/stage-release.sh --platform macos --output /tmp/mtga-rust-stage
```

The helper builds `mtga_app` with Cargo's locked release dependencies unless
`--binary /path/to/executable` is supplied.  It refuses an existing output path
and writes no installation locations.  The staged executable is always
`bin/mtga-draft-tool`.  Linux additionally has
`share/applications/mtga-draft-tool.desktop`; macOS intentionally has only the
native binary.  No code signing or notarization is assumed.

The desktop entry's `StartupWMClass` is `mtga-draft-tool`, matching the normal
Wayland app ID.  Overlay mode instead uses `mtga-draft-tool-overlay`.

## Manual Sway check (do this only on Arch/Sway)

Do not change the live Sway configuration for this check.  Inspect the staged
entry and binary first:

```sh
test -x /tmp/mtga-rust-stage/bin/mtga-draft-tool
cat /tmp/mtga-rust-stage/share/applications/mtga-draft-tool.desktop
```

For a later live session, the optional rule below floats only the compact
read-only overlay.  Put it in a *temporary/manual* Sway config experiment, not
this repository or an installed config, and remove it after verification:

```sway
for_window [app_id="^mtga-draft-tool-overlay$"] floating enable, sticky enable
```

Start the staged executable with `--overlay` and a copied log/data set as
shown below, then verify with Sway's tree or window inspector that its app ID
is `mtga-draft-tool-overlay`.  Verify the normal window separately has
`mtga-draft-tool`.  The app does not request global always-on-top behavior;
the Sway rule is optional.

## Read-only scratch log/data smoke checklist

This checklist deliberately does **not** launch a GUI.  It is suitable before
the manual Sway check and must use copies, never live Arena or Python data.

1. Create a scratch root and copy (do not move) one `Player.log` and only the
   needed `Sets` files into it.  Use paths readable by the current user.
2. Make a separate empty Rust state directory under that scratch root.  Do not
   point `--state-dir` at `~/.config/MTGA_Draft_Tool` or any Python data folder.
3. Confirm the staged binary's command line without a display by reading its
   help output:

   ```sh
   /tmp/mtga-rust-stage/bin/mtga-draft-tool --help
   ```

4. Record the planned live command, but do not run it during this checklist:

   ```sh
   /tmp/mtga-rust-stage/bin/mtga-draft-tool --overlay \
     --log /scratch/Player.log --sets-dir /scratch/Sets --state-dir /scratch/state
   ```

5. Confirm the source log and dataset copies are unchanged (for example,
   `shasum` them before and after any later GUI session).  The app reads the
   log; its only intended persistent Rust writes are under the supplied scratch
   state directory.  Arena remains the only component that makes picks.
