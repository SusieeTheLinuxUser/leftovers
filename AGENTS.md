# Leftovers

A KDE Plasma 6 widget that shows how much of your AI coding plans is left, plus a Windows tray app (preview) with the same numbers. A Rust helper reads the logins the CLIs already saved, asks each provider's usage page and prints JSON. The widget and the tray draw it. User docs are in README.md.

Keep this file short: only what the next agent would get wrong without it. Delete what's outdated. No progress logs; git and PRs have those.

## Privacy and safety (hard rules)

- The helper reads real API keys, OAuth tokens and emails. Never print a key, token, email or account name.
- A plain `target/release/leftovers` hits the real accounts. Only the main agent may run it, never a subagent, and only with the emails stripped: `... | jq -c '.providers[] |= del(.account)'`.
- Subagents only read the repo code. They never open `~/.claude*`, `~/.codex*`, `~/.grok`, `~/.t3`, `~/.local/share/opencode` or the cache, and run the helper only in the no-accounts form below.
- The helper never refreshes or rewrites a saved login: that would race the CLI's own token rotation and log the user out. (Antigravity only mints a short-lived Google access token. Google doesn't rotate that refresh token.)
- Error text on the card and in the tray is not blurred, so it must never quote a reply or a CLI's output. `clean_other()` in `src/lib.rs` lets only fixed, complete messages through; the rest reads "unexpected value in the reply". A new error message has to be added there. The same goes for stderr, through `diag()`.
- Tests use made-up fixtures, never real accounts.
- The panel is the user's live one: never reload plasmashell, and never open windows to check QML.

## Build and test

```sh
CARGO_BUILD_JOBS=2 nice -n 19 cargo clippy --all-targets -- -D warnings && cargo test && cargo test -p leftovers-tray
qmllint package/contents/ui/*.qml   # must print nothing
for t in order bestpick names pace; do   # every line must say PASS
  QT_QPA_PLATFORM=offscreen QT_FORCE_STDERR_LOGGING=1 QT_LOGGING_RULES="*.debug=true;qt.*.debug=false" /usr/lib/qt6/bin/qml tests/$t.qml
done
```

- CI does not run `qmllint` or the `tests/*.qml` files, so run them yourself. Without the logging variables `console.log` prints nothing.
- To check other QML logic, put it in a small `QtObject` file and run it the same way.
- A plain `cargo build` or `cargo test` at the root covers only the helper. Add `-p leftovers-tray` or `--workspace` for the tray.
- Add a test when you change a parser.
- No-accounts run, must print `{"providers":[]}`:

```sh
env -u CLAUDE_CONFIG_DIR -u CODEX_HOME -u OPENROUTER_API_KEY -u MISTRAL_API_KEY -u CURSOR_AUTH_TOKEN -u CURSOR_API_KEY -u HERMES_HOME VIBE_TEST_DISABLE_KEYRING=1 HOME=/nonexistent target/release/leftovers
```

  `HOME=/nonexistent` alone is not enough: T3 sets `CLAUDE_CONFIG_DIR` in agent shells, and Mistral's key can come from the OS keyring. These are all the variables the helper finds logins through on Linux.
- There is no musl target locally, and agents don't add toolchain targets. Use plain `cargo build --release`; CI makes the static build.

## Branches, releases, git

- `dev` is the default branch. Branch from `origin/dev` and open PRs into `dev` (`gh pr create --base dev`).
- `main` is prod. A release is a PR from `dev` into `main`, merged with a merge commit.
- The ruleset "Protect dev and prod" covers both: no deletion, no force push, changes only through a PR, and CI `build` must pass.
- Delete a feature branch once its PR is merged (`gh pr merge --delete-branch`). Never pass `--delete-branch` on a release PR: its head branch is `dev`.
- A `v*` tag on `main` publishes `leftovers-<version>.plasmoid`, the file that goes to the KDE Store. The tag must match `KPlugin.Version` in `package/metadata.json`; bump `Cargo.toml` with it.
- A `win-v*` tag publishes the Windows tray as a GitHub prerelease. The tag must match the version in `tray/Cargo.toml`. Never use `v*` for the tray.
- GitHub commits must be by `96988330+SusieeTheLinuxUser@users.noreply.github.com`. Check `git log --format=%ae origin/dev..HEAD` before pushing.

## Working on X? Read this first

| Working on | Read |
|---|---|
| One provider: its login, usage page, reply shape, rate limit | [docs/providers.md](docs/providers.md) |
| The JSON the helper prints, the cache, account identity, error rows | [docs/helper.md](docs/helper.md) |
| The card, the panel, settings, best pick, pace marker, refresh timing | [docs/widget.md](docs/widget.md) |
| The Windows tray app, its updater, Windows paths | [docs/windows.md](docs/windows.md) |
| Why something is the way it is | [docs/history.md](docs/history.md) |

The provider reply shapes come from undocumented pages and are hard to find again. When one changes, update docs/providers.md with the new shape and the date you saw it.

## Code map

- `src/lib.rs`: the whole helper. `report(skip, live)` returns the JSON; the tray calls it in its own process.
- `src/bin/leftovers.rs`: the small binary that prints it.
- `package/contents/ui/main.qml`: runs the helper, draws the panel and the card. `Bar.qml`: one limit row. `configGeneral.qml`: the Configure page.
- `package/contents/ui/*.js`: logic without UI. `bestpick.js` (ranking, panel pick, refills, refresh timing), `pace.js`, `names.js`, `order.js`. Tests are in `tests/*.qml`.
- `package/contents/config/main.xml`: the settings and their defaults.
- `package/contents/bin/leftovers`: where the widget runs the helper from. Not in git; CI or README's `install` step puts it there.
- `tray/`: the Windows tray app (workspace member `leftovers-tray`). `tray/src/logic.rs` is a Rust port of the widget's JS.
- `.github/workflows/build.yml`: checks, the `.plasmoid`, the Windows job. `windows-release.yml`: the tray release.

## Adding a provider

It touches more places than the parser:

- `src/lib.rs`: a fetch function, a parser, a `*_dirs()` function, a line in `PROVIDERS`, and any new fixed error text in `clean_other()`.
- `configGeneral.qml`: the `names` list.
- `main.qml`: `tints` (and `lightTints` for a pale color), the `hidden.length >= 10` count and the "Log in to…" text.
- `tray/src/main.rs`: `tint()`.
- `README.md`'s table, `package/metadata.json`'s description, docs/providers.md, and any new login variable in the no-accounts command above.

## Decisions (don't "fix" these)

- The `.plasmoid` carries one static x86_64 binary. No Python, no download step, no second implementation. Add aarch64 when someone asks for it.
- Expired logins stay read-only: the card shows old numbers, marked as old, until the user uses that CLI again.
- Signed out on purpose means the row is hidden. A login the server refused says "signed out" and how to sign in again, where the file shows the difference.
- Use `Err::LoginField` with a fixed field name for incomplete logins. `Err::Missing` blames the usage page.
- Prepaid money (OpenRouter, fx) gets no pace marker. Only allowances that reset do.
- The best pick is "use it or lose it": most room per hour until the reset, not simply the most room.
- Custom account names stay in the widget's or the tray's own config. The helper never sees them.
- The release profile has no `panic = "abort"`: one provider's panic must become that account's error row, not kill the tray.
- "Check for updates…" in the tray is manual only.

## Gotchas

- Codex session logs can survive a login switch. Only use them with a matching cache entry. A stale row with `answered: true` still counts as a live HTTP reply for retry timing.
- **Null is not zero.** A `used` of null means "no measurement". `100 - null` is 100 in JS, so an unguarded sum shows a full bar. Null shows as "?" or "unknown", and stays null past its reset.
- **An empty limits list wipes the cache.** `Ok` with `[]` means "no active plan". A reply that is there but gives no bars is a changed page: return `Err::Missing`, so the old numbers stay.
- **Never turn a missing Grok percentage into 0.** An ended plan sends the same reply as an unused week.
- **`extra: true`** marks a limit that leaves the rest of the provider usable (one model's week, a $0 free account). It stays out of the panel's pick and the best pick.
- **Rows with `error` or `stale` hold old numbers.** The best pick skips both. The panel skips `stale` and adds a "?" to the rest.
- **Claude gives each account about one answer every 2 minutes**, shared with T3 Code and Claude Code. Don't loop on `--live`, and read docs/providers.md before you touch `CLAUDE_RECENT` or `CLAUDE_PAUSE`.
- **Change the JS and `tray/src/logic.rs` together**, with their tests.
- **`main.qml` ends the command with ` || exit`** so it runs through a shell. Run directly, a binary for another CPU fails without any reply. Keep the path and the `--skip` list quoted through `shellQuote()`.
- **`configGeneral.qml` has no `cfg_accountNames` on purpose.** Apply would write an old value over a name just saved on the card.
- The provider is called "Grok Build". The old name "Grok" is still migrated in the helper, `main.qml` and `configGeneral.qml`.
- On Windows, start system programs by their full path. A bare name can run a file lying next to the exe.
