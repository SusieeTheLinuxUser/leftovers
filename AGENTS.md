# AGENTS.md

Handoff notes for coding agents. User-facing docs are in README.md.

## Status

- 0.11 (new since 0.10): "Best pick" line at the top of the card with a setting to hide it (#51); the Gemini/Antigravity stale-status fix (#50); the helper marks Codex session-log rows `stale` and keeps a null `used` null past a reset.
- 0.12 (new since 0.11): the Mistral Vibe and API monthly budget rows (#54); custom account names — the `accountNames` config entry (a JSON object `{"provider|account": "Name"}`, keyed by the account string the helper returns), set on the card itself, shown in the best-pick line, the section header and the tooltip. (#55). The pace marker (#56) — every limit with a `resets` and a `window` gets a thin line at the even-pace point plus an under/over-pace hint (`showPaceMarker` config toggle, default on); the panel tooltip appends "(under pace)"/"(over pace)". And the best pick now ranks "use it or lose it": with ≥10% left on a provider's tightest limit, the highest %left ÷ hours-to-reset wins; credits (no reset) score 0 and only win when nothing resetting qualifies, and below 10% room everywhere the old lowest-used rule applies. The line appends "· resets in 2d 3h".

## Branches (since 2026-11-28)

- `dev` is the default branch. Branch from `origin/dev` and open PRs into `dev` (`gh pr create --base dev`).
- `main` is prod: `v*` tags on it build the `.plasmoid` release. A release is a PR from `dev` into `main`, merged with a merge commit.
- Both branches are protected by the ruleset "Protect dev and prod": no deletion, no force push, changes only through a PR, and CI `build` must pass.
- Nothing else lives on GitHub: delete a feature branch once its PR is merged (`gh pr merge --delete-branch`). Never pass `--delete-branch` on a release PR (`dev` into prod): its head branch is `dev`.

## Files
- `src/lib.rs` (Rust; `Cargo.toml` at the root): everything the helper does, `pub fn report(skip)` returns the JSON; `src/bin/leftovers.rs` is the 5-line binary `leftovers` that prints it (the tray app reuses the lib). Reads each CLI's
  saved login, calls the usage APIs, prints JSON
  (`{"providers": [{name, account, limits: [{name, used, resets, window?, value?, ends?, extra?}], tickets?, error?}]}`).
  The optional `window` (seconds) is the reset window's length for the widget's pace marker, set only where it's
  known: Codex (`limit_window_seconds`, and `window_minutes`×60 in session logs), Claude's fixed keys (Session 5h,
  the weekly ones 7d), Grok's weekly period, Antigravity's `weekly` buckets, and calendar-month money bars
  (Mistral's budgets, OpenRouter's "Key this month": `month_window()` = 1st of the month to `resets`). Everything
  else omits it and the widget draws no marker.
  Never rotates saved logins (Antigravity only mints a short-lived Google access token). `fx` runs its CLI (`fx credits`) instead of calling an API, and Antigravity prefers its own CLI (`antigravity usage --json`) with the API as a fallback.
  Providers (since 2026-12-02): Claude, Codex, Grok Build, Antigravity, OpenRouter, Mistral, OpenCode, fx, Kiro, Nous. A new one needs: fetch + parser fn, entry in `main()`, a name in `configGeneral.qml`, a tint in `main.qml`, a README row.
  `--skip Name,Name` skips providers entirely (main.qml passes the ones hidden in Configure…; `"Grok"` is aliased to `"Grok Build"` in `skipped()` and migrated in `main.qml` / `configGeneral.qml` for pre-rename configs). Expired logins stay read-only; the widget shows cached numbers and says they update after the next CLI use. A Codex session-log fallback row (live fetch failed, numbers from the last CLI run) prints with `stale: true` so the widget can rank it out of the best pick; the cache does not store `stale` — its limits are written like any successful fetch, keeping the same account's ticket count.
  Ported from `limits.py` on 2026-11-08 (same JSON, same cache; compared provider by provider on real accounts).
- `package/contents/bin/leftovers`: where main.qml runs the helper from. Not in git: CI or the `install` step in README puts it there.
- `.github/workflows/build.yml`: clippy, tests, static musl build, then `leftovers-<version>.plasmoid` as the
  `plasmoid` artifact of every run (and a GitHub release asset on `v*` tags). That file is what goes to the KDE Store.
- `package/contents/config/main.xml` + `package/contents/config/config.qml`: the settings (KConfigXT:
  `hiddenProviders`, `providerOrder` (StringList, empty = A–Z), `warnLeft` Int default 30, `notifyRefills` Bool default true, `showBestPick` Bool default true, `showPaceMarker` Bool default true, `accountNames` String default `{}` — a JSON object of `"provider|account"` to a custom name, local only, never sent to the helper, `background` String system/black/custom, `customBackground` Color) and the Configure… page list.
- `package/contents/ui/configGeneral.qml`: one checkbox per provider (unticked ones are not fetched or shown) with ↑ ↓ buttons and "Reset to A–Z" that write `providerOrder`,
  the "Warn below" spin box (0 = "never"), the refill-notification, best-pick and pace-marker checkboxes, the "Clear all account names" button (writes `accountNames` back to `{}`) and the Background combo + color button. main.qml derives `bg`/`fg`/`dim` from them (card only; the panel label keeps the theme).
- `package/contents/ui/main.qml`: runs `bin/leftovers` every 5 min (shows a clear message if it can't run, or a "⚠ last refresh failed · last good one at HH:MM" line above the old bars), picks the lowest limit for the panel,
  draws the card with one section per provider and ‹ › to flip accounts. At the top of the card (when `showBestPick` is on) a "Best pick: … · 84% left on Weekly · resets in 2d 3h" line names the provider to spend right now, ranked by `bestpick.js` (see its header comment for the rule). A custom account name (names.js) replaces the "Provider k/n" part of that line, the section header's counter and is prefixed in the tooltip; click the account label or the pencil in a section header for an inline name field (Enter saves, empty removes, Escape cancels).
  The panel shows … until the first refresh finishes, then – when there is nothing to count (no account, or only `extra` limits or limits whose `used` is not a number — the panel's list/pick in `bestpick.js` skips both, and a passed reset never turns a null `used` into 0).
  `notifyRefills()` runs after each good parse: a limit key `provider|account|name` that was ≥95% used and is now
  ≤50% (or its `resets` passed) sends one KNotification (`org.kde.notification`, Plasma's generic
  `plasma_workspace`/`notification` event, so no notifyrc ships). `lastUsed` lives in memory and starts empty,
  so the first load (and a plasmashell restart) never notifies; keys survive a fetch where the provider is missing. A row with `error` (cached numbers) only counts when its `resets` passed. Notifications use `autoDelete`.
  Each Bar gets `marker`/`pace` from pace.js (its `resets`/`window`) gated on `showPaceMarker`, the panel's own bar
  gets `panelMarker` the same way, and the tooltip appends "(under pace)"/"(over pace)" per limit when on.
- `package/contents/ui/order.js`: `sorted(names, saved)` (saved names first, rest A–Z); main.qml sorts `groups` with it, the config page orders its rows. Test: `QT_QPA_PLATFORM=offscreen qml tests/order.qml` (add the logging vars from **Test**).
- `package/contents/ui/bestpick.js`: `pick(providers, nowSecs)` ranks the "best pick", "use it or lose it" — per provider the tightest (highest-used) non-`extra` limit (passed `resets` = 0 used for numeric usage; `error`/`stale` rows and nonnumeric `used` are skipped first). With ≥10% left on it, score = % left ÷ hours until its reset (highest wins, ties to the sooner reset); no reset or a passed reset scores 0, and when nothing resetting qualifies (or nothing has 10% left) the fallback is the old rule: lowest tightest used, ties to the soonest reset. It returns the winning row's index in `providers`, so main.qml's top line can name the account by position even when two rows share an email (hidden while a refresh failed). `fmt(secs)` is the compact duration ("2d 3h") the best-pick line appends as "· resets in …". `allLimits(providers, nowMs)` builds the panel's flat row list (a passed reset counts as 0 used only for a numeric `used`; null stays null) and `lowest(all)` picks the panel's row, skipping `extra` and nonnumeric rows. Test: `qml tests/bestpick.qml` (same offscreen vars).
- `package/contents/ui/names.js`: the custom account names — `parse`/`lookup`/`set` for the `accountNames` JSON string (key `provider|account`, the helper's `.account`; rows without one can't be named, an empty name removes) plus `bestPickLabel` (the best-pick line's name in place of "Provider k/n"). main.qml renders the section-header name via `lookup` as its own elided, width-bounded label with the "k/n" counter next to it; configGeneral.qml uses `parse` for the clear button, which writes `Plasmoid.configuration.accountNames` directly (the page deliberately declares no `cfg_accountNames`, so Apply can't write a stale value over a name saved on the card while the dialog was open). Test: `qml tests/names.qml` (same offscreen vars).
- `package/contents/ui/pace.js`: the pace maths — `elapsed(resets, window, nowSecs)` = 1 − (resets − now)/window clamped to 0..1 (null without a valid reset/window), `marker()` = 1 − elapsed (the bar fill uses the "% left" scale, so the line sits at the even-pace fill edge), `state()` = "under"/"on"/"over" vs elapsed×100 with a 3-point margin. Test: `qml tests/pace.qml` (same offscreen vars).
- `package/contents/ui/Bar.qml`: one limit row (label, reset countdown, "N days left" for `ends`, % or `value`, bar).
  `low` (remaining < `warnLeft`) turns the bar and number `negativeTextColor` and adds " !".
  `daysLeft` = ceil((ends − now) / 1 day), shown in `neutralTextColor` (orange) when ≤ 7.
  `marker` (var: fraction of the bar width, null = none), `pace` ("under"/"on"/"over") and `showMarker` draw the pace marker: a 2px line inside the bar (so it never covers the text), white on a dark card / dark on a light one (from `fg`'s brightness), plus an ↑/↓ hint next to the countdown with a tooltip ("Over pace: at this rate you run out before the reset" / "Under pace: room left for the rest of the window"). main.qml computes all three from the limit's `resets`/`window` via pace.js.
- Optional limit field `ends` (epoch secs): when an offer runs out. Only Mistral sets it (from
  `mistral_free_until`, null once past). Grok has no renewal date in its billing reply while subscribed
  (`currentPeriod.end` is the credit window, already shown as `resets`), so it has none.

## Test
- `CARGO_BUILD_JOBS=2 nice -n 19 cargo clippy --all-targets -- -D warnings && cargo test`: the parsers on
  synthetic fixtures (no real accounts). Add a test when you change the parsing.
- `env -u CLAUDE_CONFIG_DIR -u CODEX_HOME -u OPENROUTER_API_KEY -u MISTRAL_API_KEY VIBE_TEST_DISABLE_KEYRING=1 HOME=/nonexistent target/release/leftovers` must print `{"providers":[]}`.
  Unset those four, the only env vars the helper reads logins from: T3 sets `CLAUDE_CONFIG_DIR` in agent shells,
  and `HOME=/nonexistent` alone still reads that account. `VIBE_TEST_DISABLE_KEYRING=1` (the same kill switch
  Vibe's own keyring module honours) keeps Mistral's keyring read off too — the keyring is not under `$HOME`.
- QML: `qmllint package/contents/ui/*.qml` must print nothing. To check QML logic without opening a window
  (the panel is the user's live one; never reload plasmashell), put it in a small `QtObject` file and run
  `QT_QPA_PLATFORM=offscreen QT_FORCE_STDERR_LOGGING=1 QT_LOGGING_RULES="*.debug=true;qt.*.debug=false" /usr/lib/qt6/bin/qml t.qml`
  (without the logging vars, `console.log` prints nothing). The checked-in ones are `tests/order.qml`, `tests/bestpick.qml`, `tests/names.qml` and `tests/pace.qml`.
- A plain `target/release/leftovers` hits the real accounts. Only the main agent may run it,
  never a subagent, and only with the emails stripped:
  `... | jq -c '.providers[] |= del(.account)'`

## Privacy
- The helper reads real API keys, OAuth tokens and emails. Subagents only read the repo code: they never
  open `~/.claude*`, `~/.codex*`, `~/.grok`, `~/.t3`, `~/.local/share/opencode` or the cache, and never
  run the helper without the `env -u … HOME=/nonexistent` from **Test**. Never print a key or email.

## Packaging (decided 2026-11-08)
- A `.plasmoid` can't compile anything, and store users are on every distro. Options weighed:
  (a) a static x86_64 musl binary inside the package, built by CI: installs like before, no Python, no
  compiler, any x86_64 distro; other CPUs get a clear message in the card. **Picked.**
  (b) binary on GitHub releases fetched by an install.sh: store installs never run install.sh, so broken for them.
  (c) binary + limits.py fallback: two implementations to keep in sync, and still needs Python.
- The executable bit survives `kpackagetool6`/store installs (tested). main.qml appends ` || exit` so the
  command goes through a shell: run directly, a wrong-CPU binary fails without any newData (tested, 0/5).
  The helper path and the `--skip` list are single-quoted, with any `'` in them escaped, so a path or a saved name can't break out of that command.
- Add an aarch64 build to CI when someone asks for it.
- Locally there's no musl target (and agents don't add toolchain targets): build with plain `cargo build --release`.

## Windows (since 2026-12-07)
- `tray/` (workspace member `leftovers-tray`; a plain `cargo build`/`test` at the root still builds only the helper, use `--workspace` or `-p leftovers-tray`): `tray/src/logic.rs` ports pace.js, bestpick.js (`pick`, `fmt` as `fmt_dur`), names.js (read-only `lookup`/`best_pick_label`), order.js and main.qml's `groups`/`bestPickText()` (`best_pick_line`); its tests mirror `tests/*.qml`. Change the JS and the port together. `tray/src/config.rs`: `~/.config/leftovers/tray.json` (`names`, `order`, `hidden`), the 127-char tooltip and popup placement.
- `tray/src/main.rs` (egui/eframe 0.38 on wgpu + `tray-icon` 0.28; picked over Slint (its royalty-free license wants an attribution badge, and it has no tray either) and raw Win32 (lightest, but hand-drawn GDI and no macOS path)): one process. The window starts hidden; tray/menu events go through a channel plus `request_repaint()`, and eframe 0.38 runs `App::logic` for hidden windows, which shows/hides the popup and sets the tooltip. A thread runs `leftovers::report()` every 5 min (or on "Refresh now"). The popup hides on focus loss (a tray click within 400 ms after that doesn't reopen it) or Escape, sizes itself to the content, and sits above/below the click (`config::place`). Clicking a provider name copies `Provider|account` for `tray.json`. On Linux there is no tray (`tray-icon` is Windows/macOS-only here): `cargo run -p leftovers-tray` just opens the popup, and closing it quits. `LEFTOVERS_TRAY_DEMO=<file.json>` shows that file instead of fetching and opens the popup at once: CI's `windows` job runs it on made-up numbers and uploads a `tray-popup` screenshot artifact.
- The helper builds and runs on Windows; CI's `windows` job (windows-latest) is the only Windows machine: clippy, tests, a release build and an empty-profile run that must print `{"providers":[]}`. Nobody has tried it on real hardware.
- `home()` is `HOME`, else `USERPROFILE` (via `env::home_dir`), so every path stays `~/.claude`, `~/.codex`, `~/.cache/leftovers.json` … under the user profile. `normpath()` turns `\` into `/` on Windows only, so mixed-slash dirs dedupe.
- `cmd_run` has a Windows twin: a reader thread plus `recv_timeout`, `CREATE_NO_WINDOW` (no console flash), and `taskkill /F /T` on timeout so a grandchild holding the pipe dies too. `exe()`/`is_exec()` add `.exe` and drop the exec-bit check there.
- Not on Windows: Vibe's keyring (Credential Manager isn't read; `MISTRAL_API_KEY` or `~/.vibe/.env` work), the cache's 0600 mode (the profile dir is already private), and npm `.cmd` shims (`fx.cmd`) — `Command` only finds `.exe`, so fx shows "fx CLI not found".

## Cache
- `~/.cache/leftovers.json` (0600, written via temp file + rename) keeps the last good numbers per `Provider:dir`. When a fetch fails, the
  widget shows those with `error` set ("last known numbers · …"). Codex keeps the last ticket count.
  `leftovers.json.lock` is held across the final re-read and write, so two widgets can't drop each other's updates. Fetches stay outside the lock. On the same key the last writer wins, not the freshest fetch (a slow widget can put back slightly older numbers until the next refresh); a Codex update with no ticket count keeps the stored one, only when it is the same account. Best effort: if the lock file can't be opened or locked, the merge still writes (a lost update beats losing this run's numbers); if another helper holds it for ~2 s, this run skips its cache write and still prints its numbers.
- `migrate_cache()` moves legacy `"Grok:<dir>"` entries to `"Grok Build:<dir>"` on startup (without overwriting a newer `"Grok Build:<dir>"` entry).

## Data shapes (checked 2026-11-07)
- Antigravity (checked 2026-12-02): the helper first runs Antigravity's own CLI — `antigravity usage --json` (a standalone `agy` on PATH, else the newest `~/.t3/tools/antigravity-acp/<arch>/versions/<hash>/antigravity` by mtime; no env needed, ~1 s). It prints `command.data.groups[].buckets[]` with snake_case `remaining_fraction`/`reset_time`; `disabled` buckets are skipped and group names lose a trailing " Models" ("Gemini Models" → "Gemini", "Claude & GPT Models" → "Claude & GPT"). The account label is `id_token_email` in the account dir's `antigravity-oauth-token`. The CLI has its own login (system keyring, not T3's file) and its JSON names no account, so the helper runs `antigravity --log-file <$XDG_RUNTIME_DIR/leftovers-antigravity-<pid>-<n>.log> usage --json`, reads the last "authenticated successfully as <email>" line (checked 2026-12-04), deletes the log, and uses the CLI numbers only when that email matches. A group whose `buckets` is missing or not an array is an error. The API below stays as the fallback when no binary is found, it times out, exits non-zero, `status != "SUCCESS"`, or the account doesn't match. (API details checked 2026-11-26): use `daily-cloudcode-pa.googleapis.com` for `v1internal:` calls. `retrieveUserQuotaSummary` returns groups of buckets with `window`, `resetTime`, `remainingFraction`, and optional `disabled`; the main `cloudcode-pa.googleapis.com` host's Claude/GPT numbers can be fake (`remainingFraction: 1` with a rolling now+7d reset). A missing `remainingFraction` (fetchAvailableModels drops it, e.g. when used up) is unknown, not empty: that model is skipped, a summary bucket without it hides only that group's model bar, while its known sibling summary bars (e.g. 5h) stay (the model bar is not the weekly quota), a model whose reset passed counts as 0 when picking the group's bar, and an API reply with no numbers left is an error (cache kept). The CLI JSON always sends `remaining_fraction`; a bucket without it falls back to the API. Each CLI fallback reason and a failed quota summary go to stderr through `diag()` (error kind, key name or HTTP status only; never reply values, emails or tokens).
- Claude `api/oauth/usage` (checked 2026-11-10): the fixed keys `five_hour`, `seven_day`, `seven_day_opus`,
  `seven_day_sonnet` hold `utilization` + `resets_at`; ~20 more codenamed keys (`omelette_promotional`,
  `promo_credits`, …) were all null. A `limits` list carries every window with a display name:
  `{kind, group, percent, resets_at, scope: {model: {display_name}, surface} | null}`. During the Fable launch it
  had `session`, `weekly_all` and a `weekly_scoped` one for model "Fable". `claude_parse` shows every entry that
  isn't `session`/`weekly_all` (or a name already shown) as "<Group> <display name>" (e.g. "Weekly Fable"), or the
  kind in words when there's no scope, with `extra: true`; main.qml leaves `extra` limits out of the panel's pick
  (one model's bucket running out leaves the others usable). Promo gone from `limits` = line gone.
  The launch's free reset sits in `cedar_ember.grants` (label "New model launch: one Fable reset…") and is
  already counted as 🎟.
- Codex `wham/usage`: `rate_limit.primary_window` / `secondary_window` hold `used_percent`,
  `limit_window_seconds` and `reset_at` (epoch seconds). The Go plan has a single 30-day window
  (shown as "Monthly"), and `secondary_window` is null.
- Codex session logs (`sessions/YYYY/MM/DD/rollout-*.jsonl`): `payload.rate_limits.primary` /
  `secondary` with `window_minutes`, `used_percent` and `resets_at` (epoch seconds). Either window can be null,
  and a line with a window whose `used_percent` isn't a number is skipped whole, so the fallback keeps scanning back instead of showing a full bar or dropping that window.
- T3 `~/.t3/userdata/settings.json`: `providerInstances` is a dict, and some instances have no
  `config` key at all.
- Grok Build `cli-chat-proxy.grok.com/v1/billing?format=credits` (checked 2026-11-08, re-verified 2026-12-02 on `grok` 1.0.97 "Grok Build TUI" + `~/.grok/auth.json`): `config.creditUsagePercent`
  plus `currentPeriod` {type, end}. After the plan lapsed, `creditUsagePercent` is gone (only
  `currentPeriod`, `prepaidBalance`, billing dates): `grok_limits()` returns [] and the widget says "no active plan".
- Mistral (checked 2026-12-08 against the public OpenAPI spec `https://docs.mistral.ai/openapi.yaml` and Vibe's own client): `GET https://api.mistral.ai/v1/billing/budget` and `GET .../v1/billing/subscription` work with a standard La Plateforme key (`Authorization: Bearer`; the spec's `x-api-key` scheme also works; 403 on /budget = the key lacks `see_org_inference_usage`, and the helper then falls back to the plan-only row). Budget reply `{vibe_budget, api_budget}`, each with `usage_percentage` (0-100), `initial_budget` (an amount in `currency`), `currency` (ISO 4217, null when no budget could be derived), `reset_at` (ISO, start of the next period = the 1st) and `payg_enabled` — the billing page's "Included Vibe usage" / "Included API usage" meters; shown as the "Vibe" and "API" money bars (`used` = usage_percentage, `value` = "€28.95/€255", `resets` = reset_at, next 1st UTC as fallback, computed from a timestamp read immediately after the budget reply (before the subscription request) so a fetch crossing midnight UTC on the 1st neither zeroes the new period nor gives the old one a reset a month late). Subscription reply `{plan_name: FREE|INDIVIDUAL|EDU|TEAM, payg_enabled, vibe_payg_enabled, enterprise}` gives the plan label. The key is resolved like Vibe resolves it: env `MISTRAL_API_KEY`, then `~/.vibe/.env`, then the OS keyring via `secret-tool lookup service ai.mistral.vibe|vibe username MISTRAL_API_KEY` (`VIBE_TEST_DISABLE_KEYRING=1` skips it). No key (OIDC login): fall back to `~/.vibe/whoami_cache.json` — `{<hash of key>: {stored_at_timestamp, payload: {plan_type: "chat", plan_name: ...}}}`; the newest `chat` entry's plan_name is the plan line. The console's own admin.mistral.ai routes need a browser session and the Admin API is Enterprise-only — neither is used. The free-offer end date isn't in any API: `~/.config/leftovers/mistral_free_until` (`YYYY-MM-DD`, user-made) turns the plan line's text into "free until Dec 23" with `ends`. The plan line stays `extra` with `used: 0`.
- OpenCode (NOT tested live, no Go login on the dev machine; read from opencode's own binary 2026-12-02): `GET https://opencode.ai/zen/go/v1/usage` with `Authorization: Bearer <access|key>` (+ `x-opencode-org-id` when the credential has `metadata.orgID`) returns `{usage: {rolling|weekly|monthly: {status: "ok"|"rate-limited", percent, resetsAt}}}`. Credential rows: `credential` table, `integration_id` `opencode` or `opencode-go`, JSON `{type, access|key, metadata?}`; every active row is tried newest first (a Console login without Go can sit next to a Go key). HTTP 403 = that login has no Go plan (next row; none left = hidden), 401 = login expired (shown only if no other row works). Any other error tries the next row too, and is shown if none of them work. `resetsAt` may be an ISO string or epoch (`reset_secs` takes both). Whether `percent` is 0-100 is unconfirmed.
- fx (checked 2026-12-02): `fx credits` prints `[credits] balance=…` / `[credits] used=…`; the helper runs the CLI (10 s cap) instead of calling the gateway: the stored `fx login` OAuth token is rejected by `ai-gateway.vercel.sh/v1/credits` (401, wants an API key). Hidden when `~/.fx/auth.json` or the `fx` program is missing. An `[credits] error:` line (or `no data returned by gateway`) with no numbers is that error; a non-zero exit with no numbers is "fx credits failed". Stdout is read while the CLI runs, so a reply bigger than the pipe buffer can't stall the 10 s cap. The child is its own process group: on timeout the whole group is killed, so a grandchild still holding the pipe can't keep the read blocked. Output over 1 MiB fails as "output too large".
- Kiro (checked 2026-12-02): kiro-cli's login is in `~/.local/share/kiro-cli/data.sqlite3`, table `auth_kv`, key `kirocli:social:token` (`access_token`, `expires_at`, `profile_arn`). `GET https://q.us-east-1.amazonaws.com/getUsageLimits?origin=KIRO_CLI&profileArn=…&resourceType=AGENTIC_REQUEST` returns `usageBreakdownList[{displayNamePlural, currentUsageWithPrecision, usageLimitWithPrecision, nextDateReset (epoch secs, float), freeTrialInfo}]` and `subscriptionInfo.subscriptionTitle` ("KIRO FREE", 50 credits). The `freeTrialInfo` shape (`freeTrialStatus` "ACTIVE", usage/limit, `freeTrialExpiry`) is from memory, not seen live; the trial bar gets no reset (an expiry in `resets` would make Bar show it refilled). Builder-ID/IdC logins (`kirocli:odic:token`) aren't read.
- Nous (checked 2026-12-02): `GET <portal_base_url>/api/oauth/account` with the Hermes login's `providers.nous.access_token` (short-lived, ~30 min: usually the widget shows cached numbers until Hermes runs again). Free plan: `subscription {plan: "Free", monthly_credits: 0, credits_remaining: 0, current_period_end}` + `purchased_credits_remaining`; no `usage_window`. Window plans (not seen live; shape from Hermes' `agent/usage_gauges.py`) send `usage_window.gauges: [{id, scope, label, used_bp (0..10000), resets_at_ms}]`, shown one bar each; `scope: "top_tier"` ones are `extra`. The credits fallback is `extra` so a $0 free account doesn't pin the panel at 0%.
- CodeBuddy (skipped 2026-12-02): no balance API in its CLI (only per-session `credit-usage` history lines); the balance is on codebuddy.ai behind a browser login.

## Errors
- A provider that returns no limits gets `error: "no active plan"` and its cache becomes [] (no stale bar).
- Printed JSON only (`refill_passed()`): a limit with a numeric `used` whose `resets` has passed gets `used: 0` and loses its stale `value`, fresh or cached, like main.qml does. A null `used` (no measurement, e.g. OpenCode's percent null) stays null even past a reset — 0 would fabricate a reading. The cache keeps the real numbers. Agents read this JSON directly, so it must not say "empty" past a reset.
- `why()` turns a missing JSON key (`Err::Missing`) into "<Provider> changed its usage page (no <key>)" for every provider. `Err::NotFound` (no login file) hides that account.

## Git
- GitHub commits must be by `96988330+SusieeTheLinuxUser@users.noreply.github.com`: check
  `git log --format=%ae origin/dev..HEAD` before pushing. The owner merges PRs.
