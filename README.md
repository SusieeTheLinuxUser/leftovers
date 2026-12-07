# Leftovers

A KDE Plasma 6 widget that shows how much of your AI coding plans you have left, with reset timers.

![screenshot](https://github.com/user-attachments/assets/142e8e2a-59f4-47fd-a755-1add5373e318)

| Provider | Reads login from | Limits |
|---|---|---|
| Claude | `~/.claude/.credentials.json` | Session, Weekly, Weekly Opus/Sonnet, plus any extra window Claude reports (e.g. Weekly Fable during a model launch) |
| Codex | `~/.codex/auth.json` (falls back to session logs) | Session, Weekly / Monthly |
| Grok Build | `~/.grok/auth.json` | Weekly credits |
| Antigravity | T3 Code's Antigravity login (`~/.t3/userdata/providers/antigravity/`) | Gemini, Claude & GPT |
| OpenRouter | opencode's saved key, or `OPENROUTER_API_KEY` | Credits left, key budget (in $) |
| Mistral | Vibe's La Plateforme API key (env `MISTRAL_API_KEY`, `~/.vibe/.env`, or the OS keyring) | The two monthly money budgets of `GET /v1/billing/budget`: "Vibe" and "API" as % used with the € values, resetting on the 1st; the plan name comes from `/v1/billing/subscription`. Put a date like `2026-12-23` in `~/.config/leftovers/mistral_free_until` to show "free until Dec 23" |
| OpenCode | opencode's saved login in its database (Go subscription; hidden if there isn't one) | 5h, Weekly, Monthly |
| fx | `fx credits` (Vercel AI Gateway, needs `fx login`) | Credits left (in $) |
| Kiro | kiro-cli's GitHub login (`~/.local/share/kiro-cli/`) | Credits, plus trial credits if any |
| Nous | Hermes Agent's login (`~/.hermes/auth.json`) | Usage windows, or credits left (in $) |

**Multiple accounts:** every config dir is an account. Anything matching `~/.claude*/` or `~/.codex*/`
is picked up automatically, so `CLAUDE_CONFIG_DIR=~/.claude_work claude` or `CODEX_HOME=~/.codex-work codex`
show up as extra accounts: flip between them with the ‹ › arrows next to the provider name.

[T3 Code](https://github.com/pingdotgg/t3code) users get this for free: Claude and Codex instances from
**Settings → Providers** (including Codex shadow homes and ChatGPT accounts added there) are read from
`~/.t3/userdata/settings.json`, so the setups from its
[Claude](https://github.com/pingdotgg/t3code/blob/main/docs/user/providers-claude.md#multiple-accounts-and-presets) and
[Codex](https://github.com/pingdotgg/t3code/blob/main/docs/user/providers-codex.md#use-multiple-accounts) docs
show up without any extra config.

Account emails are blurred until you click one. On the desktop, push the card into a screen corner or
against an edge and it fills the gap and squares off those corners.

**Naming accounts:** click the account label next to a provider's ‹ › arrows on the card (or the small
pencil button) and type a name — "Claude Uni" instead of "1/2". Enter saves, an empty field removes the
name again. A named account shows its name in the section header and in the "Best pick" line (e.g.
"Best pick: Claude Uni · 84% left on Weekly") and in the tooltip; the email stays blurred. Single-account
providers can be named too, and accounts without an account string can't be. Names live only in the
widget's own config — **Clear all account names** in Configure… removes them all.

The panel shows the limit closest to running out (single-model extras like Weekly Fable don't count there). It reads … until the first refresh finishes, and – when that refresh has nothing to count. Logins are only read, never refreshed: if one expires, the widget keeps the last known numbers and updates them after you next use that CLI.

**Pace marker:** bars with a reset time and a known window length also show a thin line at the point where usage would sit if you spent it evenly across the window (the helper reports the window length as `window` where it knows it: Codex's windows, Claude Session/Weekly, Grok's Weekly, Antigravity's weekly quota, and "this month" money bars like Mistral's). If the fill has shrunk past the line you're going too fast — an ↑ hint (tooltip: "at this rate you run out before the reset"); if it hasn't reached the line yet you have spare room — a ↓ hint ("room left for the rest of the window"). The panel tooltip appends "(under pace)"/"(over pace)" per limit.

Hide the providers you don't use in the widget's **Configure…** dialog; hidden ones aren't fetched at all.
The same dialog lists the providers A–Z by default; the ↑ ↓ buttons reorder them and **Reset to A–Z** undoes it.
It has five more settings:

- **Warn below** (default 30% left, or "never"): a bar under that turns red and gets a "!" next to its number.
- **Notifications** (default on): when a limit you had (nearly) used up, 95% or more, refills, Plasma shows "Codex is back!" once.
- **Best pick** (default on): a line at the top of the card names the provider to spend right now, "use it or lose it" style — among providers with at least 10% left on their tightest limit, the one whose spare room runs out soonest wins (% left ÷ hours until the reset, highest first). Credits (no reset) score 0 and only win when nothing resetting qualifies; if nothing has 10% left, the lowest % used wins as before. The ranking excludes cached rows (a failed refresh, errored providers, Codex's session-log fallback) and single-model extra limits like Weekly Fable (the panel excludes those only for its own pick). The line shows when the room resets, e.g. "Best pick: Claude Uni · 84% left on Weekly · resets in 2d 3h"; with several accounts on one provider it says which one (e.g. "2/3", or the account's custom name).
- **Pace marker** (default on): the thin line and the ↑/↓ hint described above, on the card's bars and the panel's bar. Off = just the plain bars.
- **Background** (default system theme): pure black or a custom color instead; text switches light or dark to stay readable.

Offers with an end date (today: Mistral's free period) count down "N days left", in orange for the last 7 days.

## Install

In Plasma: **Add Widgets → Get New Widgets → Download New Plasma Widgets**, search for **Leftovers**
([KDE Store page](https://www.opendesktop.org/p/2380570/)). Or from source:

```sh
git clone https://github.com/SusieeTheLinuxUser/leftovers && cd leftovers
cargo build --release
install -Dm755 target/release/leftovers package/contents/bin/leftovers
kpackagetool6 -t Plasma/Applet -i package   # -u to upgrade
```

Then add **Leftovers** to a panel or the desktop. The store package has a ready-made x86_64 Linux build
(no Python or other dependencies); on other CPUs, build from source as above (needs [Rust](https://rustup.rs)).

Debug the data side with `target/release/leftovers` (it prints the JSON the widget draws); `cargo test` runs the parser tests.

## License

MIT, see [LICENSE](LICENSE).
