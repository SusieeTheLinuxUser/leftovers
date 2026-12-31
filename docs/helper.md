# The helper: JSON, cache, identity, errors

All of this is in `src/lib.rs`. Provider details are in [providers.md](providers.md).

## What it prints

```
{"providers": [{name, account, limits: [{name, used, resets, window?, value?, extra?}],
                tickets?, tickets_fetched?, fetched?, reused?, stale?, offline?, answered?, who?, error?, next_ask?}]}
```

- `used`: 0–100, or null for "no measurement". Numbers are clamped once, in `clamp_used()`.
- `resets`: epoch seconds or null. `value`: text shown instead of the percentage ("€28.95/€255").
- `window`: the length of the reset window in seconds, for the pace marker. Set it only on allowances that reset, never on prepaid money. For calendar-month plans (Mistral, Kiro) it comes from `month_window()`. Without it there is no marker.
- `extra`: running out leaves the rest of the provider usable. Kept out of the panel's pick and the best pick.
- `tickets`: banked free resets (🎟).
- `tickets_fetched` gives the saved ticket time on a Codex session-log fallback. The tray counts each login once, preferring live counts and then the newest saved count, including zero.
- `fetched`: when these numbers were read. Next to `error` they are old ones. Rows from a session log don't have it.
- `stale`: Codex numbers from a session log, not from this fetch.
- `reused`: a Claude row shown without asking.
- `next_ask`: on a rate-limited Claude row. Nobody asks for that account before this time.

Arguments: `--skip Name,Name` leaves providers out completely (not even their login is read), `--live` asks Claude although its last read is recent.

`refill_passed()` runs on the printed JSON only: a limit with a number in `used` whose `resets` has passed gets `used: 0` and loses its `value`. Agents read this JSON directly, so it must not say "empty" past a reset. Negative reset times become null so neither display treats them as a refill. The cache keeps the real numbers.

## Cache

`~/.cache/leftovers.json` (0600, it holds emails) keeps the last good numbers per `Provider:dir`.

- Written to a temp file and renamed. The temp file is removed on any error, not only on a failed rename.
- `leftovers.json.lock` is held only around the last read-and-write, so two widgets can't drop each other's updates. Fetches stay outside it. If the lock can't be opened, the write happens anyway. If someone holds it for about 2 s, this run skips its write and still prints.
- For the same account the newer read wins. `fetched` is when the run started asking, so a slow provider doesn't make the others look newer.
- `pause:Claude:<id>` = `{until}` is an account's pause after a 429, shared by every dir with that login. It has its own key, so it never touches the numbers. A login that names no account gets none.
- `migrate_cache()` moves old `Grok:<dir>` entries to `Grok Build:<dir>`.
- Entries from before `window` existed get the fixed ones back from `known_window()`.

## Whose numbers are these?

After a login into another account in the same dir, a failed fetch must not show the old account's bars.

- Codex entries store `id` = `account_id`. Claude entries store `<accountUuid>/<organizationUuid>`. It is taken from the login file the fetch itself read (`note_cache_id()`), never read again later.
- `id` is only in the cache. It must never reach the printed row, error rows included.
- `same_account()` compares the ids. Without one it compares the label (the email, or empty). For Claude and Codex, which have ids, an empty label matches nothing, because it proves nothing. For the other providers an empty label is normal and does match.
- When a failed fetch knows the current id but has no label to compare, only a matching cached id can supply bars. If the login itself is unreadable, keep the old account and its own tag.

## Stale rows (Codex)

When Codex’s page fails, the helper can use a session log only with a matching saved entry and an unshared sessions folder. That fallback gets `stale: true`. On a first run without a saved entry, the row shows the live error and no bars.

- If the cache holds a live read of the same account, the row shows that one, unless the log line is newer. The line's time travels as `seen`, which is never printed or cached.
- A shared `sessions` folder (T3 Code extra accounts) can hold another account's newest line. If the live fetch fails there, the helper keeps the live error instead of those log numbers. This account's own cached bars still show when the cache id matches.
- After a login switch in the same folder, the old account's rollouts are still on disk. If the cache is missing or belongs to another login, the helper keeps the live error instead of those log numbers.
- A stale row whose live fetch failed with "couldn't connect" or "timed out" also gets `offline: true`, so the widget can retry every minute. A live HTTP reply such as a 429 sets `answered: true` so another provider timing out cannot trigger a quick retry.
- `who` is a short tag for the cache identity, not the id itself. Two Claude organisations that share an email get different tags.
- Stale rows are never written to the cache.
- The log has no ticket count, so the last known one is kept, for the same account only.

## Errors

- `Err::NotFound` hides the account: no login file, no login in it, or a CLI database without its login table.
- `Err::LoginField(key)` names a missing or invalid field in a saved login. Only pass a fixed field name. Nous, Kiro and Grok Build use it and keep the last reading.
- `Err::Missing(key)` reads "<Provider> changed its usage page (no <key>)" and keeps the cache. Use it for a reply that is there but gives no bars.
- `Ok` with no limits reads "no active plan" (Grok Build: "nothing used yet this week, or no active plan") and empties the cache, so no old bar comes back.
- `Err::Other(text)` goes through `clean_other()`. Only complete, fixed messages pass, plus `HTTP Error <status>`. Don't match on a prefix or an ending: a CLI's own error line could then slip through with a token in it.
- A panic in a fetch thread becomes that account's error row (`joined()`).

## Running a CLI

`cmd_run()` gives a CLI 10 s (the keyring lookup 5 s) and 1 MiB of output.

- On Linux the child gets its own process group and the whole group is killed. A grandchild that still holds the pipe would otherwise block the read.
- Windows can't do non-blocking pipes, so a thread reads, and `taskkill /T` ends the whole tree. `CREATE_NO_WINDOW` keeps a console from flashing up.
