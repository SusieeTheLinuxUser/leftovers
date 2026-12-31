# Providers: logins, usage pages, reply shapes

Most of these pages are undocumented. The shapes below were worked out by hand, so keep the dates. "Checked" is when a real reply was last seen. The parsers are in `src/lib.rs`, one section per provider.

Privacy: these files and replies hold real keys, tokens and emails. The rules at the top of [AGENTS.md](../AGENTS.md) apply.

## Where accounts come from

- Claude: `CLAUDE_CONFIG_DIR`, `~/.claude`, every `~/.claude*` dir, and T3 Code's `claudeAgent` instances (`homePath`).
- Codex: `CODEX_HOME`, `~/.codex`, every `~/.codex*` dir, T3 Code's `codex` instances (`homePath`, `shadowHomePath`), and `~/.t3/userdata/providers/codex/*/shadow` (accounts added with T3 Code's own login button).
- Antigravity: `~/.t3/userdata/providers/antigravity/*/antigravity-acp`.
- The others have one account each.
- T3 Code's `~/.t3/userdata/settings.json`: `providerInstances` is a dict, and some instances have no `config` key at all (checked 2026-11-07).

## Claude

`GET https://api.anthropic.com/api/oauth/usage?cedar_ember=1&skip_spend=1` (checked 2026-11-10)

- Login: `<dir>/.credentials.json`, `claudeAiOauth`. The account info is in `oauthAccount` of `~/.claude.json` for the default dir, and of `<dir>/.claude.json` for the others.
- It must look like the CLI: `User-Agent: claude-cli/<real version> (external, cli)`. Generic clients get a 429, and a made-up version loses the free resets. When no CLI is found, `CLAUDE_CLI_PINNED_VERSION` is used.
- Fixed keys `five_hour`, `seven_day`, `seven_day_opus`, `seven_day_sonnet` hold `utilization` and `resets_at`. The last two are one model's week, so they are `extra`. About 20 more codenamed keys were all null.
- `limits` lists every window with a display name: `{kind, group, percent, resets_at, scope: {model: {display_name}, surface} | null}`. Kinds seen: `session`, `weekly_all`, and `weekly_scoped` for the model "Fable" during its launch. Every entry that isn't `session`, `weekly_all` or a name already shown becomes an `extra` bar ("Weekly Fable"). When the promo leaves `limits`, the bar goes too.
- Free resets (the 🎟 count) are in `cedar_ember.grants`: `resets_left`, `usable_now`, `paused`, `ends_at`, with `eligible` next to `grants`.

### Its rate limit (worked out 2026-12-22)

- Each account gets one answer per 120–125 s and saves up 3–5. A refused request costs nothing. `Retry-After` is 0 or missing (anthropics/claude-code#30930, #31637).
- Whoever asks first gets the answer. T3 Code alone takes 2 per account every 5 minutes: one itself, one through the Claude CLI.
- So a matching read younger than `CLAUDE_RECENT` (4 min) is shown again without asking, and after a 429 that account is left alone for `CLAUDE_PAUSE` (3 min, or a longer `Retry-After`, up to 1 h).
- When the login identifies the account and organisation, a saved read from v0.14 without an id cannot verify both. Ask again even if the read is recent, respecting any pause. If the login has expired, those bars stay hidden until a successful refresh.
- `--live` asks even when the last read is recent. It still waits out the pause. Use it only when `fetched` isn't recent enough for you.

Traps when changing the numbers:

- The pause must stay shorter than the reuse, or a retry also asks for the accounts that did answer.
- The pause must not be a multiple of 5 minutes, or the widget keeps coming right after T3 Code and gets the 429 every time.
- Don't put `next_ask` on a reused row: the widget would refresh 2–4 times as often, all other providers included.

How the values were picked is in [history.md](history.md).

## Codex

`GET https://chatgpt.com/backend-api/wham/usage`, with the header `ChatGPT-Account-Id` (checked 2026-11-07)

- Login: `<dir>/auth.json`, `tokens` {`access_token`, `account_id`, `id_token`}. A file without `tokens` is an API key login and is hidden. The email comes from `id_token` and is only a label.
- `rate_limit.primary_window` and `secondary_window` hold `used_percent`, `limit_window_seconds` and `reset_at` (epoch seconds). The Go plan has one 30-day window ("Monthly") and a null `secondary_window`.
- Free resets: `rate_limit_reset_credits.available_count`.
- When the page fails, the newest session log can be used only with a matching saved entry: `sessions/YYYY/MM/DD/rollout-*.jsonl`, `payload.rate_limits.primary` and `secondary` with `window_minutes`, `used_percent`, `resets_at`. Either window can be null. A line where a window's `used_percent` isn't a number is skipped whole, so the scan goes on to an older line.
- A log line doesn't name its account, and T3 Code links the `sessions` folder of its extra accounts to the main one. Shared folders skip the log fallback entirely. After a login switch in the same folder, a failed fetch also keeps the live error instead of the previous login's log numbers. See "Stale rows" in [helper.md](helper.md).

## Grok Build

`GET https://cli-chat-proxy.grok.com/v1/billing?format=credits` (checked 2026-12-02)

- Login: `~/.grok/auth.json`, one entry per login. The one with the latest `expires_at` wins, compared as a time and not as text (mixed offsets sort wrong).
- Reply: `config.creditUsagePercent` and `config.currentPeriod` {`type`, `start`, `end`}.
- After a plan ended, `creditUsagePercent` is gone. A live plan with nothing used since the reset looks exactly the same. So a missing percentage is never 0: the row says "nothing used yet this week, or no active plan". (T3 Code reads that reply as 0%.)

Fallback when that call fails for any reason (usually a stale or missing login): the Cursor dashboard, a read-only status call that spends nothing.

- `POST https://api2.cursor.sh/aiserver.v1.DashboardService/GetCurrentPeriodUsage`, body `{}`, headers `Authorization: Bearer`, `Content-Type: application/json` (without it: 415), `connect-protocol-version: 1`, `x-cursor-client-type: cli`.
- Token: `CURSOR_AUTH_TOKEN`, else `accessToken` in `~/.config/cursor/auth.json` (`%APPDATA%\Cursor\auth.json` on Windows), else a `CURSOR_API_KEY` traded at `POST https://api2.cursor.sh/auth/exchange_user_api_key` for an `accessToken`.
- Reply: `billingCycleStart` and `billingCycleEnd` (epoch ms, sometimes as a quoted string) and `planUsage.{totalPercentUsed, autoPercentUsed, apiPercentUsed}`. The API percentage is pay-as-you-go and is not shown.
- It counts only when the cycle is 6–8 days long. A month-long cycle is Cursor's own plan, not Grok Build's week: then the row keeps the grok error and any old Grok numbers. With no grok login but old numbers, the error is `CURSOR_MONTHLY` instead, because `NotFound` would hide the row. With neither, the row is hidden.

## Antigravity

Its own CLI comes first (checked 2026-12-04):

- `agy` on PATH, else the newest `~/.t3/tools/antigravity-acp/<arch>/versions/<hash>/antigravity`. The command is `usage --json`, about 1 s.
- It prints `status: "SUCCESS"` and `command.data.groups[].buckets[]` with `window`, `remaining_fraction`, `reset_time`, `disabled`. Disabled buckets are skipped. Group names lose a trailing " Models".
- The CLI has its own login (the system keyring), and its JSON names no account. So it runs with `--log-file`, and its numbers count only when the log's last "authenticated successfully as <email>" line matches `id_token_email` in the account's `antigravity-oauth-token`. The log holds the email. It goes to `$XDG_RUNTIME_DIR`, else to the private `~/.cache/leftovers`, and to the system temp dir only when that can't be made. It is deleted right after the run, but a failed delete is not noticed.
- Anything odd falls back to the API: no binary, a timeout, a non-zero exit, another account, a missing key, or no enabled bucket. The reason goes to stderr.

The API fallback (checked 2026-11-26):

- Login: `acp_token.json`. It mints a Google access token from the saved refresh token.
- Use `daily-cloudcode-pa.googleapis.com` for the `v1internal:` calls. The main `cloudcode-pa.googleapis.com` host can send fake Claude/GPT numbers (`remainingFraction: 1` with a reset that keeps rolling 7 days ahead).
- Calls: `loadCodeAssist`, `fetchAvailableModels`, `retrieveUserQuotaSummary`. The real Claude & GPT numbers are only in the summary: groups of buckets with `window`, `resetTime`, `remainingFraction` and an optional `disabled`.
- A missing `remainingFraction` means unknown, not empty. `fetchAvailableModels` drops it, for example when a model is used up. That model is skipped. A summary bucket without it also hides its group's model bar, because that bar is not the weekly quota.
- A reply with no numbers left is an error, so the cache stays.

## OpenRouter

- Key: `OPENROUTER_API_KEY`, else opencode's database (`~/.local/share/opencode/opencode.db`, table `credential`, `integration_id = 'openrouter'`, active). The copy in opencode's `auth.json` can be an old dead one.
- `GET https://openrouter.ai/api/v1/credits` (`total_credits`, `total_usage`) and `/api/v1/key` (`limit`, `limit_remaining`, `limit_reset`: daily, weekly, monthly or null). Key limits reset at midnight UTC, on Mondays or on the 1st.
- Prepaid money: no `window`, no pace marker. With `total_credits` 0 (a key that only uses free models) the Credits bar is `extra`, so it can't pin the panel at 0%.

## Mistral

`GET https://api.mistral.ai/v1/billing/budget` (checked 2026-12-08 against the public spec, `https://docs.mistral.ai/openapi.yaml`)

- A normal La Plateforme key is enough. It is found the way Vibe finds it: `MISTRAL_API_KEY`, `~/.vibe/.env`, then the OS keyring (`secret-tool lookup service ai.mistral.vibe|vibe username MISTRAL_API_KEY`; Credential Manager on Windows). `VIBE_TEST_DISABLE_KEYRING=1` skips the keyring.
- No key (an OIDC login) hides the row. A 403 means the key lacks `see_org_inference_usage`: that is an error row, so old numbers stay.
- Reply: `{vibe_budget, api_budget}`, each null or `{usage_percentage (0-100), initial_budget, currency, reset_at, payg_enabled}`. A null budget is skipped, so there can be 2, 1 or 0 bars. A null `currency` or a budget of 0 shows "no budget" with a null `used`.
- When `reset_at` is missing, the next 1st (UTC) is worked out from a time read right after the reply. Read earlier, a fetch crossing midnight on the 1st would get the wrong month.
- Not used: the console's admin.mistral.ai routes (they need a browser session) and the Admin API (Enterprise only).

## OpenCode (Go plan)

`GET https://opencode.ai/zen/go/v1/usage`. **Never tested with a real Go login.** The shape was read from opencode's own binary on 2026-12-02.

- Login: opencode's database, table `credential`, `integration_id` `opencode` or `opencode-go`, JSON `{type, access|key, metadata?}`. `metadata.orgID` is sent as `x-opencode-org-id`.
- Every active row is tried, newest first, because a Console login without Go can sit next to a Go key. 403 means no Go plan, 401 means expired. Any other error tries the next row too, and is shown only if none works.
- Reply: `{usage: {rolling|weekly|monthly: {status: "ok"|"rate-limited", percent, resetsAt}}}`. `resetsAt` may be an ISO string or epoch. Whether `percent` is 0–100 is not confirmed.

## fx (Vercel AI Gateway)

- The helper runs `fx credits` and reads `[credits] balance=…` and `[credits] used=…` (checked 2026-12-02). It doesn't call the gateway itself: `ai-gateway.vercel.sh/v1/credits` answers 401 to the token `fx login` saves.
- Hidden when `~/.fx/auth.json` is missing. With a login but no `fx` on PATH it says "fx CLI not found".
- An `[credits] error: …` line shows as "fx credits failed". Its own text is never shown, because it can hold anything.

## Kiro

`GET https://q.us-east-1.amazonaws.com/getUsageLimits?origin=KIRO_CLI&profileArn=…&resourceType=AGENTIC_REQUEST` (checked 2026-12-02)

- Login: `~/.local/share/kiro-cli/data.sqlite3`, table `auth_kv`, key `kirocli:social:token` {`access_token`, `expires_at`, `profile_arn`}. Builder ID and IdC logins (`kirocli:odic:token`) aren't read.
- Reply: `usageBreakdownList[{displayNamePlural, currentUsageWithPrecision, usageLimitWithPrecision, nextDateReset (epoch seconds, float), freeTrialInfo}]`. The free plan has 50 credits.
- `freeTrialInfo` (`freeTrialStatus` "ACTIVE", usage and limit) is from memory, never seen live. The trial bar gets no reset: an expiry date in `resets` would make an ended trial look refilled.

## Nous (Hermes Agent)

`GET <portal_base_url>/api/oauth/account` (checked 2026-12-02)

- Login: `providers.nous` in Hermes' `auth.json`: `$HERMES_HOME`, else `~/.hermes` (`%LOCALAPPDATA%\hermes` on Windows). The token lives about 30 minutes. If `expires_at` is absent, the helper tries the saved access token once per refresh. An expired or malformed timestamp still stops the request. Failed reads keep the last numbers and their age.
- Free plan: `subscription {plan, monthly_credits: 0, credits_remaining: 0, current_period_end}` and `purchased_credits_remaining`, no `usage_window`. This Credits bar is `extra`, so a $0 account can't pin the panel at 0%.
- Paid plans (never seen live; the shape is from Hermes' `agent/usage_gauges.py`): `usage_window.gauges: [{id, scope, label, used_bp (0..10000), resets_at_ms}]`. `scope: "top_tier"` ones are `extra`.
- Guests are hidden: with nobody signed in, Hermes can store `auth_method: "anonymous"` there, for its connectors or its free trial (that one has a token).

## Signed out, expired or refused

Tried on made-up logins on 2026-12-23 (Mistral Vibe's was only read in its code):

| What happened | What the CLI leaves | What the row does |
|---|---|---|
| The user logs out | The login is removed | Hidden. Except Antigravity: an older runtime's `acp_token.json` stays, so the card stays too. Grok too: Cursor's login can answer for it — a 6–8 day cycle shows live numbers; a monthly plan keeps old numbers with `CURSOR_MONTHLY`, or hides the row when there are none |
| Server refuses the login: Claude Code | Both tokens blank | "signed out, run /login…" |
| Server refuses the login: Hermes | No tokens, `last_auth_error.relogin_required` | "signed out, run "hermes auth add nous"…" |
| Server refuses the login: Grok, Kiro | Grok empties its file, Kiro deletes its row | Hidden, unless Cursor's login answers for Grok as after a logout: live numbers for a 6–8 day cycle, or old numbers with `CURSOR_MONTHLY` for a monthly plan |
| Server refuses the login: Codex, opencode, fx | Nothing changes | Codex: with a matching saved entry and an unshared log, show the newer reading. Otherwise show the error with any verified saved numbers. On first use without a saved entry, show only the error. opencode: "updates after next opencode use"; fx: "fx credits failed" |

## Looked at and skipped

- CodeBuddy (2026-12-02): its CLI has no balance call, only per-session history lines. The balance is on codebuddy.ai behind a browser login.
