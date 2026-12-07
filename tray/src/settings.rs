//! The Settings window's working copy: what it edits, and how Save turns it back into a `Config`.
//! No UI here, so it is tested like the rest of the logic.

use crate::config::Config;
use crate::logic;
use serde_json::Value;

/// One provider row: shown (fetched) or not, in display order.
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderRow {
    pub name: String,
    pub shown: bool,
}

/// One account the last refresh returned, with the name being typed for it.
#[derive(Debug, Clone, PartialEq)]
pub struct AccountRow {
    pub provider: String,
    pub account: String,
    /// "Claude 2/3", or just "Claude" for a single account.
    pub label: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Draft {
    pub providers: Vec<ProviderRow>,
    pub accounts: Vec<AccountRow>,
    pub refresh_minutes: u64,
    /// The state `Draft::new` built this from, so Save applies only what the user changed and
    /// a hand edit made to the file while Settings was open survives.
    original: Original,
}

#[derive(Debug, Clone, PartialEq)]
struct Original {
    providers: Vec<ProviderRow>,
    accounts: Vec<AccountRow>,
    refresh_minutes: u64,
}

fn a_to_z() -> Vec<String> {
    let all: Vec<String> = leftovers::provider_names().map(String::from).collect();
    logic::sorted(&all, &[])
}

impl Draft {
    /// From the saved config and the last refresh's rows (`providers` from the helper's JSON).
    /// Accounts without an account string can't be named, like in the widget.
    pub fn new(cfg: &Config, rows: &[Value]) -> Self {
        let all: Vec<String> = leftovers::provider_names().map(String::from).collect();
        let providers: Vec<ProviderRow> = logic::sorted(&all, &cfg.order)
            .into_iter()
            .map(|name| ProviderRow {
                shown: !cfg.hidden.contains(&name),
                name,
            })
            .collect();
        let mut accounts: Vec<AccountRow> = vec![];
        for g in logic::groups(rows, &cfg.order) {
            let n = g.accounts.len();
            for (k, &i) in g.accounts.iter().enumerate() {
                let account = rows[i]["account"].as_str().unwrap_or("").to_string();
                if account.is_empty() {
                    continue;
                }
                // two dirs can hold the same email: one editor per saved name, or a blank
                // duplicate would overwrite the other row's name on Save
                if accounts
                    .iter()
                    .any(|a| a.provider == g.name && a.account == account)
                {
                    continue;
                }
                let label = if n > 1 {
                    format!("{} {}/{n}", g.name, k + 1)
                } else {
                    g.name.clone()
                };
                let name = logic::lookup(&cfg.names, &g.name, &account);
                accounts.push(AccountRow {
                    provider: g.name.clone(),
                    account,
                    label,
                    name,
                });
            }
        }
        let original = Original {
            providers: providers.clone(),
            accounts: accounts.clone(),
            refresh_minutes: cfg.refresh_minutes,
        };
        Draft {
            providers,
            accounts,
            refresh_minutes: cfg.refresh_minutes,
            original,
        }
    }

    /// Swap provider `i` with the one above it (no-op at the top).
    pub fn move_up(&mut self, i: usize) {
        if i > 0 && i < self.providers.len() {
            self.providers.swap(i - 1, i);
        }
    }

    pub fn move_down(&mut self, i: usize) {
        if i + 1 < self.providers.len() {
            self.providers.swap(i, i + 1);
        }
    }

    /// "Reset to A–Z": the order only; shown/hidden stays as it is.
    pub fn reset_order(&mut self) {
        let order = a_to_z();
        self.providers
            .sort_by_key(|p| order.iter().position(|o| *o == p.name));
    }

    /// The config Save writes, merged into `cfg` (the file as it is now, so hand edits to keys
    /// this dialog didn't touch survive). Only fields the user changed since the draft was
    /// opened are applied; an untouched field keeps `cfg`'s value. An empty name removes the
    /// key (names.js `set`), and clearing/resetting counts as a change. An order equal to A–Z
    /// is saved as empty, so a provider added later still sorts in A–Z instead of landing last.
    pub fn apply(&self, cfg: &Config) -> Config {
        let mut out = cfg.clone();
        for a in &self.accounts {
            let original = self
                .original
                .accounts
                .iter()
                .find(|o| o.provider == a.provider && o.account == a.account)
                .map(|o| o.name.as_str())
                .unwrap_or("");
            if a.name == original {
                continue; // this editor was not touched: keep the file's current value
            }
            let key = format!("{}|{}", a.provider, a.account);
            match a.name.trim() {
                "" => {
                    out.names.remove(&key);
                }
                name => {
                    out.names.insert(key, name.into());
                }
            }
        }
        if self.providers != self.original.providers {
            let order: Vec<String> = self.providers.iter().map(|p| p.name.clone()).collect();
            out.order = if order == a_to_z() { vec![] } else { order };
            out.hidden = self
                .providers
                .iter()
                .filter(|p| !p.shown)
                .map(|p| p.name.clone())
                .collect();
        }
        if self.refresh_minutes != self.original.refresh_minutes {
            out.refresh_minutes = self.refresh_minutes.clamp(1, 60);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rows() -> Vec<Value> {
        vec![
            json!({"name": "Claude", "account": "w@x", "limits": []}),
            json!({"name": "Claude", "account": "u@x", "limits": []}),
            json!({"name": "OpenRouter", "account": "", "limits": []}),
            json!({"name": "Codex", "account": "c@x", "limits": []}),
        ]
    }

    #[test]
    fn draft_from_config_and_rows() {
        let mut cfg = Config {
            order: vec!["Codex".into()],
            hidden: vec!["Kiro".into()],
            ..Default::default()
        };
        cfg.names.insert("Claude|u@x".into(), json!("Uni"));
        let d = Draft::new(&cfg, &rows());
        assert_eq!(d.providers.len(), 10);
        assert_eq!(
            d.providers[0],
            ProviderRow {
                name: "Codex".into(),
                shown: true
            }
        );
        assert_eq!(d.providers[1].name, "Antigravity"); // the rest A–Z
        assert!(!d.providers.iter().find(|p| p.name == "Kiro").unwrap().shown);
        // OpenRouter has no account string: it can't be named
        let labels: Vec<_> = d
            .accounts
            .iter()
            .map(|a| (a.label.as_str(), a.name.as_str()))
            .collect();
        assert_eq!(
            labels,
            [("Codex", ""), ("Claude 1/2", ""), ("Claude 2/2", "Uni")]
        );
        assert_eq!(d.refresh_minutes, 5);
    }

    #[test]
    fn apply_names_order_hidden_minutes() {
        let mut cfg = Config::default();
        cfg.names.insert("Gone|old@x".into(), json!("Kept"));
        cfg.names.insert("Claude|u@x".into(), json!("Uni"));
        let mut d = Draft::new(&cfg, &rows());
        let mut name = |acc: &str, s: &str| {
            d.accounts
                .iter_mut()
                .find(|a| a.account == acc)
                .unwrap()
                .name = s.into()
        };
        name("w@x", "  Work ");
        name("u@x", " "); // blank removes it
        d.providers
            .iter_mut()
            .find(|p| p.name == "fx")
            .unwrap()
            .shown = false;
        d.refresh_minutes = 90;
        let out = d.apply(&cfg);
        assert_eq!(out.names.get("Claude|w@x"), Some(&json!("Work")));
        assert_eq!(out.names.get("Claude|u@x"), None);
        assert_eq!(out.names.get("Gone|old@x"), Some(&json!("Kept")));
        assert_eq!(out.hidden, ["fx"]);
        assert_eq!(out.order, Vec::<String>::new()); // untouched A–Z saves as empty
        assert_eq!(out.refresh_minutes, 60);
        // the input config is untouched
        assert_eq!(cfg.names.len(), 2);
    }

    #[test]
    fn duplicate_account_key_gets_one_editor() {
        let rows = vec![
            json!({"name": "Codex", "account": "c@x", "limits": []}),
            json!({"name": "Codex", "account": "c@x", "limits": []}), // same email in another dir
        ];
        let d = Draft::new(&Config::default(), &rows);
        let codex: Vec<_> = d
            .accounts
            .iter()
            .filter(|a| a.provider == "Codex")
            .collect();
        assert_eq!(codex.len(), 1, "one editor per (provider, account) key");
    }

    #[test]
    fn apply_keeps_untouched_fields_from_the_current_file() {
        let mut cfg = Config::default();
        cfg.names.insert("Claude|u@x".into(), json!("Uni"));
        let d = Draft::new(&cfg, &rows());
        // while Settings was open, the file changed on disk
        let mut on_disk = Config {
            hidden: vec!["Kiro".into()],
            refresh_minutes: 15,
            ..Default::default()
        };
        on_disk.names.insert("Claude|u@x".into(), json!("Work"));
        let out = d.apply(&on_disk); // the draft changed nothing
        assert_eq!(
            out.names.get("Claude|u@x"),
            Some(&json!("Work")),
            "hand edit survives"
        );
        assert_eq!(out.hidden, vec!["Kiro"]);
        assert_eq!(out.refresh_minutes, 15);
        assert_eq!(out.order, Vec::<String>::new());
    }

    #[test]
    fn reorder_and_reset() {
        let mut d = Draft::new(&Config::default(), &[]);
        let first = d.providers[0].name.clone();
        d.move_up(0); // no-op at the top
        d.move_down(9); // no-op at the bottom
        d.move_down(0);
        assert_eq!(d.providers[1].name, first);
        let out = d.apply(&Config::default());
        assert_eq!(out.order.len(), 10);
        assert_eq!(out.order[1], first);
        d.providers[3].shown = false;
        d.reset_order();
        assert_eq!(d.providers[0].name, first);
        assert_eq!(d.apply(&Config::default()).order, Vec::<String>::new());
        assert_eq!(d.providers.iter().filter(|p| !p.shown).count(), 1);
    }
}
