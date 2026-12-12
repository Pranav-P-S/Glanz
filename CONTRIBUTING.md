# Contributing to Glanz

Thanks for helping! The most valuable contributions are reports and fixes for hardware Glanz does not
handle yet. Every laptop and GPU exposes slightly different sysfs files.

## Reporting

- **Bugs:** open an issue with the full `glanz --probe` output, your distribution and desktop
  (X11/Wayland), and what you expected.
- **Missing hardware:** use the *Hardware support* template. Include `glanz --probe` and the sysfs
  listing it asks for.
- **Security issues:** report them privately, see [SECURITY.md](SECURITY.md).

## Development

```sh
make test                      # unit tests (no hardware or root needed)
make lint                      # rustfmt --check + clippy -D warnings (CI runs the same)
make probe                     # what this machine exposes
GLANZ_DRY_RUN=1 cargo run      # external commands become sleeps: click everything safely
RUST_LOG=glanz=debug cargo run
GLANZ_PROFILE=1 cargo run --release   # where the CPU time goes (sampler sources, UI frame)
cargo test -- --ignored --nocapture   # live checks against this machine (process sorts)
```

Rust 1.95 or newer. The architecture overview is in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Guidelines

- **Detect, don't assume.** Add support by probing what the kernel exposes. Do not match on laptop
  model names unless there is no other signal, and then comment why.
- **Every reading is optional.** A missing file means a hidden element, never an error or a panic.
- **Don't wake devices.** Check runtime-PM state before reading from a discrete GPU or other device
  that can suspend.
- **Keep the UI thread free.** No blocking I/O, D-Bus or process spawning in `ui/`. Use the sampler
  or a `control::Actions` worker.
- **`glanz-helper` stays tiny.** Standard library only, no new commands without validation against
  sysfs, and no paths taken from the caller. Changes there get extra review.
- Keep commits focused, and write messages that explain *why*.

## Releasing (maintainers)

1. Bump `version` in the root `Cargo.toml`, `packaging/arch/PKGBUILD`, `packaging/rpm/glanz.spec`
   and the metainfo `<releases>`. Update `CHANGELOG.md`.
2. `git tag vX.Y.Z && git push --tags`. The release workflow builds tarballs, `.deb` and `.rpm` for
   x86_64 and aarch64.
