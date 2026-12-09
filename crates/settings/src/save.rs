//! The save rules: what a value the settings page sent becomes in `config.toml` (one-process plan,
//! C1). Pure decisions about what the file should say, so they live with the schema; the page in
//! `ns-admin` calls them under its save lock.
//!
//! shortcut: String errors as they were in `app/src/admin` (the page sends them on as text), typed
//! when the validators are (Q15).

use crate::document::Setting;
use crate::schema;

/// A bot's name is a label (S5l): at most 64 characters, none of them a control character.
/// Every other field passes.
pub fn a_usable_name(field: &schema::Field, setting: &Setting) -> Result<(), String> {
    if field.owner != schema::Owner::Bot || field.path != "name" {
        return Ok(());
    }
    if let Setting::Text(name) = setting {
        if name.chars().count() > 64 || name.chars().any(char::is_control) {
            return Err(
                "a name is at most 64 characters, with no line breaks or other control \
                 characters"
                    .to_string(),
            );
        }
    }
    Ok(())
}

/// The name of the variable a key pasted into a bot's key field is saved under (page plan 3e):
/// `NS_BOT_{ID}_{PURPOSE}`, the id upper-cased with `-` as `_`, the purpose `LLM_KEY` for
/// `llm.api_key_env` and `TELEGRAM_TOKEN` for `telegram_token_env`; then `_2`, `_3`, … while
/// `taken` says the name is taken (in `.env`, exported, or named by the config: the caller's to
/// say). `None` for a path that is not a key field a paste may fill.
pub fn pasted_key_name(bot: &str, path: &str, taken: &dyn Fn(&str) -> bool) -> Option<String> {
    let purpose = match path {
        "llm.api_key_env" => "LLM_KEY",
        "telegram_token_env" => "TELEGRAM_TOKEN",
        _ => return None,
    };
    let id = bot.trim().to_ascii_uppercase().replace('-', "_");
    let first = format!("NS_BOT_{id}_{purpose}");
    if !taken(&first) {
        return Some(first);
    }
    let mut n: u64 = 2;
    loop {
        let name = format!("{first}_{n}");
        if !taken(&name) {
            return Some(name);
        }
        n = n.saturating_add(1);
    }
}

/// A bot's value as the page sent it (S5l). The same as [`to_setting`], except a bot's
/// `modules` keeps three states: `null` removes the key (the bot takes config.toml's list), and an
/// array is written as it is, an empty one included (`[]` is no modules at all).
pub fn to_bot_setting(field: &schema::Field, value: &serde_json::Value) -> Result<Setting, String> {
    if field.kind == schema::Kind::ModuleRefs {
        if let serde_json::Value::Array(items) = value {
            return Ok(Setting::List(
                items
                    .iter()
                    .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
                    .filter(|s| !s.is_empty())
                    .collect(),
            ));
        }
    }
    to_setting(field, value)
}

/// What the page sent, as the field says it must be. A number that arrived
/// as text is parsed here rather than written as a string, because the
/// config would then refuse to load and the page would blame the save.
pub fn to_setting(field: &schema::Field, value: &serde_json::Value) -> Result<Setting, String> {
    use schema::Kind;
    // Empty means "leave it to the default", which is a removal rather than
    // an empty string.
    if value.is_null() || value.as_str().is_some_and(|s| s.trim().is_empty()) {
        return Ok(Setting::Unset);
    }
    Ok(match field.kind {
        Kind::Number => {
            let n = match value {
                serde_json::Value::Number(n) => n.as_i64(),
                serde_json::Value::String(s) => s.trim().parse::<i64>().ok(),
                _ => None,
            };
            Setting::Number(n.ok_or_else(|| format!("{} takes a number", field.label))?)
        }
        Kind::Flag => Setting::Flag(match value {
            serde_json::Value::Bool(b) => *b,
            serde_json::Value::String(s) => s == "true",
            _ => return Err(format!("{} is on or off", field.label)),
        }),
        Kind::List | Kind::ModuleRefs => {
            let items: Vec<String> = match value {
                serde_json::Value::Array(items) => items
                    .iter()
                    .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
                    .filter(|s| !s.is_empty())
                    .collect(),
                serde_json::Value::String(s) => s
                    .lines()
                    .map(|l| l.trim().to_string())
                    .filter(|l| !l.is_empty())
                    .collect(),
                _ => return Err(format!("{} takes a list", field.label)),
            };
            if items.is_empty() {
                return Ok(Setting::Unset);
            }
            Setting::List(items)
        }
        Kind::Choice => {
            let chosen = value.as_str().unwrap_or_default().to_string();
            if !field.choices.contains(&chosen.as_str()) {
                return Err(format!(
                    "{} is one of: {}",
                    field.label,
                    field.choices.join(", ")
                ));
            }
            Setting::Text(chosen)
        }
        Kind::Text | Kind::Paragraph | Kind::EnvName | Kind::PersonaRef => {
            Setting::Text(value.as_str().unwrap_or_default().to_string())
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Page plan 3e (O3): a pasted key's variable is `NS_BOT_{ID}_{PURPOSE}`, the id upper-cased
    /// with `-` as `_`; a taken name gets `_2`, then `_3`; a field that is not a key gets none.
    #[test]
    fn generated_key_names_and_their_collisions() {
        let free = |_: &str| false;
        assert_eq!(
            pasted_key_name("sales", "llm.api_key_env", &free).as_deref(),
            Some("NS_BOT_SALES_LLM_KEY")
        );
        assert_eq!(
            pasted_key_name("web-shop_2", "telegram_token_env", &free).as_deref(),
            Some("NS_BOT_WEB_SHOP_2_TELEGRAM_TOKEN")
        );
        let one = |name: &str| name == "NS_BOT_SALES_LLM_KEY";
        assert_eq!(
            pasted_key_name("sales", "llm.api_key_env", &one).as_deref(),
            Some("NS_BOT_SALES_LLM_KEY_2")
        );
        let two = |name: &str| ["NS_BOT_SALES_LLM_KEY", "NS_BOT_SALES_LLM_KEY_2"].contains(&name);
        assert_eq!(
            pasted_key_name("sales", "llm.api_key_env", &two).as_deref(),
            Some("NS_BOT_SALES_LLM_KEY_3")
        );
        assert_eq!(pasted_key_name("sales", "memory.window_turns", &free), None);
        assert_eq!(pasted_key_name("sales", "llm.emitter.model", &free), None);
    }
}
