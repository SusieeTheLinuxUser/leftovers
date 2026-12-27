# The Plasma widget

`package/contents/ui/`. The rules for ranking and pace are in the header comments of `bestpick.js` and `pace.js`; the tray has a Rust copy of them (see [windows.md](windows.md)).

## Refreshing

- Every 5 minutes by the wall clock, checked on a 30 s tick (`BestPick.refreshDue`). A QML Timer stands still while the PC sleeps, so don't go back to a plain 5-minute timer.
- Every minute while `BestPick.offline`. Timeouts and "couldn't connect" count as no network. An HTTP error counts as an answer, so a 429 is not retried every minute. A live usage-page result stored as an error (Grok's "nothing used yet…", "no active plan") is an answer too. A Codex-only session-log fallback retries every minute only when that live fetch itself failed to connect or timed out. A `reused` row says nothing about the network.
- As soon as a Claude row's `next_ask` has passed.
- If the helper can't run, the card says why. With old rows on screen it shows "⚠ last refresh failed · last good one at HH:MM" above them, and the best pick hides.

## Panel and tooltip

- The panel shows the limit closest to running out. It leaves out `extra` limits, `stale` rows and a `used` that isn't a number.
- "…" means the first refresh is still running. "–" means there is nothing to count. "?" after the number means it comes from an old read. The card says "Checking…" during that first refresh, not the login prompt.
- A passed reset counts as 0 used, but only when `used` is a number.

## Card

- One section per provider; ‹ › flips accounts. Emails are blurred until clicked, and a custom name hides the email.
- The best pick is matched by its row's index in `providers`, not by the account text: two rows can share an email.
- Header texts have a bounded width and cut off with "…", so a long name never widens the card. The best-pick line wraps instead, so "resets in …" stays readable.
- On the desktop a card near a screen edge grows into the gap. The content moves with the background, so no empty strip is left.
- Black and custom backgrounds recolor only the card (`bg`, `fg`, `dim`). The panel label keeps the theme's colors.
- The pace marker is a line inside the bar with an outline in the opposite tone, so it shows on the fill and on the track and never covers the text.

## Settings

- Defaults are in `package/contents/config/main.xml`.
- `providerOrder` empty means A–Z.
- `accountNames` is a JSON object, `"provider|account"` to name, keyed by the helper's `account` text. A row without that text can't be named.
- "Clear all account names" writes the live config directly. The page has no `cfg_accountNames` on purpose, or Apply would write an old value over a name just saved on the card.
- `hiddenProviders` goes to the helper as `--skip`, so hidden providers aren't even asked.

## Refill notifications

- `BestPick.refills` reports a limit that was at least 95% used and is now at most 50%, or whose reset passed.
- Rows with `error` count only when their reset passed. `stale` rows never count.
- `lastUsed` lives in memory and starts empty, so the first load and a plasmashell restart never notify.
- It uses Plasma's own `plasma_workspace`/`notification` event, so no notifyrc file is needed.
