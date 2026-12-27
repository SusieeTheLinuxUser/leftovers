# Contributing to Leftovers

Leftovers is a KDE Plasma 6 widget that shows how much of your AI coding plans you have left, with reset timers.

## Build and test

Build the widget from source (needs Rust):

```sh
git clone https://github.com/SusieeTheLinuxUser/leftovers && cd leftovers
cargo build --release
install -Dm755 target/release/leftovers package/contents/bin/leftovers
kpackagetool6 -t Plasma/Applet -i package   # -u to upgrade
```

Lint and run the tests before opening a PR:

```sh
CARGO_BUILD_JOBS=2 nice -n 19 cargo clippy --all-targets -- -D warnings && cargo test && cargo test -p leftovers-tray
qmllint package/contents/ui/*.qml   # must print nothing
for t in order bestpick names pace; do  # every line must say PASS (qml from Qt 6, e.g. /usr/lib/qt6/bin/qml)
  QT_QPA_PLATFORM=offscreen QT_FORCE_STDERR_LOGGING=1 QT_LOGGING_RULES="*.debug=true;qt.*.debug=false" qml tests/$t.qml
done
```

CI (`.github/workflows/build.yml`) checks every PR and push to `main`: it runs clippy with warnings denied, `cargo test` (helper and tray), a static musl release build, and packages the `.plasmoid`. Its `windows` job runs clippy and the tests on `windows-latest`, builds a release, runs the helper without logins, and takes screenshots of the tray's four views.

## Branches

- `dev` is the default branch. Branch from `dev` and open PRs into `dev`.
- `main` is prod. Releases are a PR from `dev` into `main`. Don't open other PRs into `main`.

## Commits

Keep commits and PRs small and focused. Say what changed and why in the PR description.

AI-assisted PRs are welcome. Say so in the PR description (which tool or model).

## Reporting bugs

Open a GitHub issue at https://github.com/SusieeTheLinuxUser/leftovers/issues with:

- steps to reproduce
- what you expected
- what happened instead
- your distro and the widget version

Security problems: open an issue without exploit details, or say so in the issue and wait to be contacted.

## License

Contributions are under the repo's license, see [LICENSE](LICENSE) (MIT).
