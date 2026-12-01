//! The `[datastore]` section of a company's configuration, and the keys it
//! names.
//!
//! Defined here and nowhere else (Q12 of the plan): the importer reads it,
//! and the chatbot (DS-7) reads it through the same code, so a setting cannot
//! be one value in one and another in the other.
//!
//! ```toml
//! [datastore]
//! url = "http://127.0.0.1:7700"
//! keep_sold_days = 7
//!
//! [datastore.source]
//! kind = "prestashop"
//! url = "https://www.shop.example"
//! key_env = "NS_PRESTASHOP_KEY"
//! currency = "CZK"
//! page_url = "https://www.shop.example"
//!
//! [datastore.source.conditions]
//! open_box = { name = "A - ROZBALENÉ", warranty_months = 24 }
//! ```
//!
//! **Overlay.** A company's `tenants/<id>.toml` beside the base file lays its
//! own `[datastore]` over the base's by the rule of `app/src/tenant.rs`: a key
//! the overlay leaves out keeps the base's value, a key it sets replaces it,
//! tables merge key by key, and every other value, arrays included, replaces
//! wholesale. The rule is a dozen lines, written again here because the app's
//! copy is private to it; the tests below are the app's cases.
//!
//! **Keys** are named by variable, never written here. A variable is read
//! from the process environment, then from the `.env` beside the config.

use crate::contract::Currency;
use crate::error::DatastoreError;
use crate::meili::IndexUid;
use crate::shop::{
    check_address, check_env_name, ConditionGrade, OrderLines, PrestaShopSettings,
    PrestaShopSource, StockCheck,
};
use crate::sync::KeepSold;
use crate::transport::ApiKey;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// Where the overlays are, beside the base file.
pub const TENANT_DIR: &str = "tenants";
/// The file of key values, beside the base file. Gitignored.
pub const ENV_FILE: &str = ".env";

const TENANT_MAX: usize = 64;
const DEFAULT_KEY_ENV: &str = "NS_DATASTORE_KEY";
const DEFAULT_IMPORT_KEY_ENV: &str = "NS_DATASTORE_IMPORT_KEY";
const DEFAULT_KEEP_SOLD_DAYS: u32 = 7;
const DEFAULT_QUICK_EVERY: Duration = Duration::from_secs(60);
const DEFAULT_COMPARE_EVERY: Duration = Duration::from_secs(30 * 60);
const DEFAULT_FULL_SYNC_AT: TimeOfDay = TimeOfDay { minutes: 60 };

fn invalid(field: &'static str, reason: impl Into<String>) -> DatastoreError {
    DatastoreError::Invalid {
        field,
        reason: reason.into(),
    }
}

fn file_error(path: &Path, reason: impl Into<String>) -> DatastoreError {
    DatastoreError::File {
        path: path.display().to_string(),
        reason: reason.into(),
    }
}

/// A company's id: letters, digits, `-` and `_`, at most 64. It names the
/// overlay file, so nothing in it can climb out of `tenants/`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TenantId(String);

impl TenantId {
    pub fn parse(s: &str) -> Result<Self, DatastoreError> {
        let ok = !s.is_empty()
            && s.len() <= TENANT_MAX
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if ok {
            Ok(Self(s.to_string()))
        } else {
            Err(invalid(
                "tenant",
                format!("must be 1 to {TENANT_MAX} of A-Z, a-z, 0-9, '-' and '_'"),
            ))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The name of an environment variable that holds a key.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EnvName(String);

impl EnvName {
    /// `field` names the setting in an error.
    pub fn parse(field: &'static str, s: &str) -> Result<Self, DatastoreError> {
        check_env_name(field, s)?;
        Ok(Self(s.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for EnvName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Whether the company's info index is searched (`info`, default on).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InfoIndex {
    On,
    Off,
}

/// A time of day in UTC, `HH:MM` (the workspace has no time-zone data).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct TimeOfDay {
    minutes: u16,
}

impl TimeOfDay {
    pub fn parse(field: &'static str, s: &str) -> Result<Self, DatastoreError> {
        let bad = || invalid(field, "is not a time of day as HH:MM, 00:00 to 23:59");
        let (h, m) = s.split_once(':').ok_or_else(bad)?;
        let two = |t: &str| t.len() == 2 && t.bytes().all(|b| b.is_ascii_digit());
        if !two(h) || !two(m) {
            return Err(bad());
        }
        let h: u16 = h.parse().map_err(|_| bad())?;
        let m: u16 = m.parse().map_err(|_| bad())?;
        if h > 23 || m > 59 {
            return Err(bad());
        }
        Ok(Self {
            minutes: h * 60 + m,
        })
    }

    /// Minutes after midnight.
    pub fn minutes(self) -> u16 {
        self.minutes
    }
}

/// `90s`, `1m`, `30m`, `2h`: a whole number above zero and one unit.
fn parse_every(field: &'static str, s: &str) -> Result<Duration, DatastoreError> {
    let bad = || invalid(field, "is not a duration such as 90s, 5m or 2h");
    let split = s.len().checked_sub(1).ok_or_else(bad)?;
    let (number, unit) = s.split_at(split);
    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad());
    }
    let n: u64 = number.parse().map_err(|_| bad())?;
    let seconds = match unit {
        "s" => Some(n),
        "m" => n.checked_mul(60),
        "h" => n.checked_mul(3_600),
        _ => None,
    }
    .ok_or_else(bad)?;
    if seconds == 0 {
        return Err(invalid(field, "is zero"));
    }
    Ok(Duration::from_secs(seconds))
}

/// The platforms a source can be. `kind` is the only place one is named.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    PrestaShop,
}

impl SourceKind {
    fn parse(field: &'static str, s: &str) -> Result<Self, DatastoreError> {
        match s {
            "prestashop" => Ok(Self::PrestaShop),
            other => Err(invalid(
                field,
                format!("{other:?} is not a known kind (known: \"prestashop\")"),
            )),
        }
    }
}

/// `[datastore.source]`: the shop the importer reads, with that kind's own
/// settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceConfig {
    PrestaShop(PrestaShopSettings),
}

impl SourceConfig {
    pub fn kind(&self) -> SourceKind {
        match self {
            Self::PrestaShop(_) => SourceKind::PrestaShop,
        }
    }

    /// The variable that holds the shop key.
    pub fn key_env(&self) -> Result<EnvName, DatastoreError> {
        match self {
            Self::PrestaShop(s) => EnvName::parse("datastore.source.key_env", s.key_env()),
        }
    }
}

/// `[datastore.live_stock]`: where the chatbot checks stock at answer time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveStockConfig {
    pub kind: SourceKind,
    pub url: String,
    pub key_env: EnvName,
}

/// The `[datastore]` section, checked. Built only by [`DatastoreConfig::from_texts`]
/// and [`DatastoreConfig::load`], so every field has passed its check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatastoreConfig {
    /// Where the index service answers.
    pub url: String,
    /// The variable of the search key the chatbot reads with.
    pub key_env: EnvName,
    /// The variable of the import key; read by the importer only.
    pub import_key_env: EnvName,
    /// What every index name of this company starts with; the tenant id
    /// unless set.
    pub index_prefix: IndexUid,
    pub info: InfoIndex,
    pub keep_sold: KeepSold,
    pub keep_sold_days: u32,
    pub quick_every: Duration,
    pub compare_every: Duration,
    pub full_sync_at: TimeOfDay,
    pub source: SourceConfig,
    pub live_stock: Option<LiveStockConfig>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSection {
    url: String,
    key_env: Option<String>,
    import_key_env: Option<String>,
    index_prefix: Option<String>,
    info: Option<bool>,
    keep_sold_days: Option<u32>,
    quick_every: Option<String>,
    compare_every: Option<String>,
    full_sync_at: Option<String>,
    source: Option<toml::Table>,
    live_stock: Option<toml::Table>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPrestaShop {
    url: String,
    key_env: String,
    currency: String,
    page_url: String,
    #[serde(default)]
    conditions: BTreeMap<String, RawGrade>,
    order_lines: Option<bool>,
    stock_list_every: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGrade {
    name: String,
    warranty_months: Option<u16>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawLiveStock {
    url: String,
    key_env: String,
}

/// Tables key by key; everything else replaces. `app/src/tenant.rs`'s rule.
fn merge(base: &mut toml::Value, over: toml::Value) {
    match (base, over) {
        (toml::Value::Table(b), toml::Value::Table(o)) => {
            for (k, v) in o {
                match b.get_mut(&k) {
                    Some(slot) => merge(slot, v),
                    None => {
                        b.insert(k, v);
                    }
                }
            }
        }
        (slot, v) => *slot = v,
    }
}

/// A table's `kind`, taken out of it so that the rest can be read as that
/// kind's settings.
fn take_kind(field: &'static str, table: &mut toml::Table) -> Result<SourceKind, DatastoreError> {
    match table.remove("kind") {
        Some(toml::Value::String(kind)) => SourceKind::parse(field, &kind),
        Some(_) => Err(invalid(field, "is not a string")),
        None => Err(invalid(field, "is missing")),
    }
}

fn section_error(e: toml::de::Error) -> DatastoreError {
    invalid("datastore", e.message().to_string())
}

fn prestashop(table: toml::Table) -> Result<PrestaShopSettings, DatastoreError> {
    let raw: RawPrestaShop = table
        .try_into()
        .map_err(|e: toml::de::Error| invalid("datastore.source", e.message().to_string()))?;
    let mut settings = PrestaShopSettings::new(
        &raw.url,
        &raw.key_env,
        Currency::parse(&raw.currency)?,
        &raw.page_url,
    )?;
    for (value, grade) in raw.conditions {
        settings = settings.with_condition(
            &value,
            ConditionGrade::new(&grade.name, grade.warranty_months)?,
        )?;
    }
    if raw.order_lines == Some(true) {
        settings = settings.with_order_lines(OrderLines::On);
    }
    if let Some(every) = raw.stock_list_every {
        settings = settings
            .with_stock_list_every(parse_every("datastore.source.stock_list_every", &every)?)?;
    }
    Ok(settings)
}

fn section(text: &str, what: &'static str) -> Result<Option<toml::Value>, DatastoreError> {
    let mut whole: toml::Table = toml::from_str(text)
        .map_err(|e: toml::de::Error| invalid(what, e.message().to_string()))?;
    Ok(whole.remove("datastore"))
}

impl DatastoreConfig {
    /// The section from the base file's text and, when there is one, the
    /// tenant overlay's. Every other section of either file is left alone:
    /// they belong to the app.
    pub fn from_texts(
        base: &str,
        overlay: Option<&str>,
        tenant: &TenantId,
    ) -> Result<Self, DatastoreError> {
        Self::from_texts_if_present(base, overlay, tenant)?
            .ok_or_else(|| invalid("datastore", "the section is missing"))
    }

    /// As [`from_texts`](Self::from_texts), for a reader to whom the section
    /// is optional (the chatbot): `None` when neither text has `[datastore]`,
    /// and the same checks as `from_texts` when either has.
    pub fn from_texts_if_present(
        base: &str,
        overlay: Option<&str>,
        tenant: &TenantId,
    ) -> Result<Option<Self>, DatastoreError> {
        let mut merged = section(base, "config")?;
        let over = match overlay {
            Some(text) => section(text, "tenant overlay")?,
            None => None,
        };
        if let Some(over) = over {
            match &mut merged {
                Some(slot) => merge(slot, over),
                None => merged = Some(over),
            }
        }
        let Some(merged) = merged else {
            return Ok(None);
        };
        let raw: RawSection = merged.try_into().map_err(section_error)?;
        Self::check(raw, tenant).map(Some)
    }

    /// Reads `config` and, when `tenants/<tenant>.toml` exists beside it, that
    /// overlay. A missing overlay is not an error here, unlike in the app: a
    /// company may have nothing of its own to say about its datastore.
    pub fn load(config: &Path, tenant: &TenantId) -> Result<Self, DatastoreError> {
        let base =
            std::fs::read_to_string(config).map_err(|e| file_error(config, e.to_string()))?;
        let overlay_path = config_dir(config)
            .join(TENANT_DIR)
            .join(format!("{}.toml", tenant.as_str()));
        let overlay = if overlay_path.is_file() {
            Some(
                std::fs::read_to_string(&overlay_path)
                    .map_err(|e| file_error(&overlay_path, e.to_string()))?,
            )
        } else {
            None
        };
        Self::from_texts(&base, overlay.as_deref(), tenant)
    }

    fn check(raw: RawSection, tenant: &TenantId) -> Result<Self, DatastoreError> {
        let url = check_address("datastore.url", &raw.url)?;
        let key_env = EnvName::parse(
            "datastore.key_env",
            raw.key_env.as_deref().unwrap_or(DEFAULT_KEY_ENV),
        )?;
        let import_key_env = EnvName::parse(
            "datastore.import_key_env",
            raw.import_key_env
                .as_deref()
                .unwrap_or(DEFAULT_IMPORT_KEY_ENV),
        )?;
        if key_env == import_key_env {
            return Err(invalid(
                "datastore.import_key_env",
                "is the same variable as key_env; the two keys differ",
            ));
        }
        let index_prefix = IndexUid::parse(raw.index_prefix.as_deref().unwrap_or(tenant.as_str()))?;
        let info = match raw.info {
            Some(false) => InfoIndex::Off,
            Some(true) | None => InfoIndex::On,
        };
        let keep_sold_days = raw.keep_sold_days.unwrap_or(DEFAULT_KEEP_SOLD_DAYS);
        let quick_every = match raw.quick_every {
            Some(s) => parse_every("datastore.quick_every", &s)?,
            None => DEFAULT_QUICK_EVERY,
        };
        let compare_every = match raw.compare_every {
            Some(s) => parse_every("datastore.compare_every", &s)?,
            None => DEFAULT_COMPARE_EVERY,
        };
        let full_sync_at = match raw.full_sync_at {
            Some(s) => TimeOfDay::parse("datastore.full_sync_at", &s)?,
            None => DEFAULT_FULL_SYNC_AT,
        };
        let mut source = raw
            .source
            .ok_or_else(|| invalid("datastore.source", "the section is missing"))?;
        let source = match take_kind("datastore.source.kind", &mut source)? {
            SourceKind::PrestaShop => SourceConfig::PrestaShop(prestashop(source)?),
        };
        let live_stock = match raw.live_stock {
            None => None,
            Some(mut table) => {
                let kind = take_kind("datastore.live_stock.kind", &mut table)?;
                let raw: RawLiveStock = table.try_into().map_err(|e: toml::de::Error| {
                    invalid("datastore.live_stock", e.message().to_string())
                })?;
                Some(LiveStockConfig {
                    kind,
                    url: check_address("datastore.live_stock.url", &raw.url)?,
                    key_env: EnvName::parse("datastore.live_stock.key_env", &raw.key_env)?,
                })
            }
        };
        Ok(Self {
            url,
            key_env,
            import_key_env,
            index_prefix,
            info,
            keep_sold: KeepSold::days(keep_sold_days),
            keep_sold_days,
            quick_every,
            compare_every,
            full_sync_at,
            source,
            live_stock,
        })
    }

    /// The names of this company's indexes.
    pub fn indexes(&self) -> Result<IndexNames, DatastoreError> {
        IndexNames::new(&self.index_prefix)
    }

    /// The chatbot's live stock check: the shop `[datastore.live_stock]`
    /// names, read with the key its `key_env` names; without that section,
    /// the shop of `[datastore.source]` with its own key (the owner's answer,
    /// 2026-12-01: a shop of single pieces must not show a stale count just
    /// because the section was left out). A key set nowhere is
    /// [`DatastoreError::MissingKey`] naming the variable. Builds a client
    /// and sends nothing.
    pub fn live_check(&self, secrets: &Secrets) -> Result<Arc<dyn StockCheck>, DatastoreError> {
        let (settings, key_env) = self.live_target()?;
        let key = secrets.key(&key_env)?;
        Ok(Arc::new(PrestaShopSource::connect(settings, key)?))
    }

    /// Where [`live_check`](Self::live_check) asks and the variable of the
    /// key it asks with, without reading the key: kept apart so a test can
    /// pin the address and the variable of both cases.
    pub(crate) fn live_target(&self) -> Result<(PrestaShopSettings, EnvName), DatastoreError> {
        let Some(live) = &self.live_stock else {
            return match &self.source {
                SourceConfig::PrestaShop(source) => Ok((source.clone(), self.source.key_env()?)),
            };
        };
        match (live.kind, &self.source) {
            // The live check reads products and stock rows by id only, so the
            // source's currency and page address are carried over for the
            // settings' sake and its conditions are not needed.
            (SourceKind::PrestaShop, SourceConfig::PrestaShop(source)) => {
                let settings = PrestaShopSettings::new(
                    &live.url,
                    live.key_env.as_str(),
                    source.currency().clone(),
                    source.page_url(),
                )?;
                Ok((settings, live.key_env.clone()))
            }
        }
    }
}

/// The folder a config file is in: where `tenants/` and `.env` are.
pub fn config_dir(config: &Path) -> PathBuf {
    match config.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

/// The `.env` beside a config file.
pub fn env_file(config: &Path) -> PathBuf {
    config_dir(config).join(ENV_FILE)
}

/// Every index one company has, named from its prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexNames {
    pub products: IndexUid,
    /// Where a full sync builds the new products index before the swap.
    pub products_next: IndexUid,
    pub info: IndexUid,
    /// Where `sync-info` builds the new info index before the swap.
    pub info_next: IndexUid,
    /// The importer's own: the cursor and the times of the last runs.
    pub sync: IndexUid,
    /// The bare prefix, which names the keys.
    pub prefix: IndexUid,
}

impl IndexNames {
    pub fn new(prefix: &IndexUid) -> Result<Self, DatastoreError> {
        let p = prefix.as_str();
        Ok(Self {
            products: IndexUid::parse(&format!("{p}_products"))?,
            products_next: IndexUid::parse(&format!("{p}_products_next"))?,
            info: IndexUid::parse(&format!("{p}_info"))?,
            info_next: IndexUid::parse(&format!("{p}_info_next"))?,
            sync: IndexUid::parse(&format!("{p}_sync"))?,
            prefix: prefix.clone(),
        })
    }
}

/// The values of a `.env`, read as `app/src/admin/secrets.rs` reads one:
/// `NAME=value` lines, `#` comments and blank lines skipped, white space
/// trimmed, one pair of double quotes stripped. Never printed.
fn read_env_text(text: &str) -> BTreeMap<String, String> {
    let mut values = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((name, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        let value = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or(value);
        values.insert(name.trim().to_string(), value.to_string());
    }
    values
}

fn read_env_file(path: &Path) -> Result<BTreeMap<String, String>, DatastoreError> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(read_env_text(&text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(file_error(path, e.to_string())),
    }
}

type EnvLookup = Box<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Where keys come from: the process environment first, then the `.env`
/// beside the config. The environment is a function handed in, so that a
/// test never changes the real one.
pub struct Secrets {
    env: EnvLookup,
    file: BTreeMap<String, String>,
}

impl fmt::Debug for Secrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secrets(..)")
    }
}

impl Secrets {
    /// `env_file` may be missing; it is then empty.
    pub fn load(
        env_file: &Path,
        env: impl Fn(&str) -> Option<String> + Send + Sync + 'static,
    ) -> Result<Self, DatastoreError> {
        Ok(Self {
            env: Box::new(env),
            file: read_env_file(env_file)?,
        })
    }

    /// Over the process's own environment.
    pub fn from_process(env_file: &Path) -> Result<Self, DatastoreError> {
        Self::load(env_file, |name| std::env::var(name).ok())
    }

    fn value(&self, name: &str) -> Option<String> {
        (self.env)(name)
            .filter(|v| !v.is_empty())
            .or_else(|| self.file.get(name).filter(|v| !v.is_empty()).cloned())
    }

    /// Whether the variable has a value in either place.
    pub fn is_set(&self, name: &EnvName) -> bool {
        self.value(name.as_str()).is_some()
    }

    /// The key the variable holds.
    pub fn key(&self, name: &EnvName) -> Result<ApiKey, DatastoreError> {
        let value = self
            .value(name.as_str())
            .ok_or_else(|| DatastoreError::MissingKey {
                variable: name.to_string(),
            })?;
        ApiKey::new(value).map_err(|_| {
            invalid(
                "key",
                format!("the variable {name} holds a space or a control character"),
            )
        })
    }

    /// A variable read from the process environment alone, never from the
    /// file: the master key, which is never put in `.env`.
    pub fn environment_key(&self, name: &EnvName) -> Result<ApiKey, DatastoreError> {
        let value = (self.env)(name.as_str())
            .filter(|v| !v.is_empty())
            .ok_or_else(|| DatastoreError::MissingKey {
                variable: name.to_string(),
            })?;
        ApiKey::new(value).map_err(|_| {
            invalid(
                "key",
                format!("the variable {name} holds a space or a control character"),
            )
        })
    }
}

/// Appends `NAME=value` lines to the `.env` at `path`, creating it. Refuses,
/// writing nothing, when the file already has any of the names: a key in it
/// is never replaced.
pub fn append_env(path: &Path, entries: &[(&EnvName, &ApiKey)]) -> Result<(), DatastoreError> {
    let current = read_env_file(path)?;
    for (name, _) in entries {
        if current.contains_key(name.as_str()) {
            return Err(file_error(
                path,
                format!("already holds {name}, and a key in it is never replaced"),
            ));
        }
    }
    let ends_open = match std::fs::read(path) {
        Ok(bytes) => bytes.last().is_some_and(|b| *b != b'\n'),
        Err(_) => false,
    };
    let mut text = String::new();
    if ends_open {
        text.push('\n');
    }
    for (name, key) in entries {
        text.push_str(name.as_str());
        text.push('=');
        text.push_str(key.expose());
        text.push('\n');
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| file_error(path, e.to_string()))?;
    file.write_all(text.as_bytes())
        .map_err(|e| file_error(path, e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = r#"
[serve]
listen = "127.0.0.1:8080"

[datastore]
url = "http://127.0.0.1:7700"

[datastore.source]
kind = "prestashop"
url = "https://www.shop.example"
key_env = "NS_PRESTASHOP_KEY"
currency = "CZK"
page_url = "https://www.shop.example"
"#;

    fn tenant() -> TenantId {
        TenantId::parse("acme").unwrap()
    }

    fn base_with(extra: &str) -> String {
        BASE.replace(
            "[datastore.source]",
            &format!("{extra}\n[datastore.source]"),
        )
    }

    fn prestashop(cfg: &DatastoreConfig) -> &PrestaShopSettings {
        match &cfg.source {
            SourceConfig::PrestaShop(s) => s,
        }
    }

    #[test]
    fn the_defaults() {
        let cfg = DatastoreConfig::from_texts(BASE, None, &tenant()).unwrap();
        assert_eq!(cfg.url, "http://127.0.0.1:7700");
        assert_eq!(cfg.key_env.as_str(), "NS_DATASTORE_KEY");
        assert_eq!(cfg.import_key_env.as_str(), "NS_DATASTORE_IMPORT_KEY");
        assert_eq!(cfg.index_prefix.as_str(), "acme");
        assert_eq!(cfg.info, InfoIndex::On);
        assert_eq!(cfg.keep_sold_days, 7);
        assert_eq!(cfg.keep_sold, KeepSold::days(7));
        assert_eq!(cfg.quick_every, Duration::from_secs(60));
        assert_eq!(cfg.compare_every, Duration::from_secs(1_800));
        assert_eq!(cfg.full_sync_at.minutes(), 60);
        assert_eq!(cfg.live_stock, None);
        let s = prestashop(&cfg);
        assert_eq!(s.order_lines(), OrderLines::Off);
        assert_eq!(s.stock_list_every(), Duration::from_secs(300));
        assert_eq!(s.condition("open_box"), None);
        let names = cfg.indexes().unwrap();
        assert_eq!(names.products.as_str(), "acme_products");
        assert_eq!(names.products_next.as_str(), "acme_products_next");
        assert_eq!(names.info.as_str(), "acme_info");
        assert_eq!(names.sync.as_str(), "acme_sync");
        assert_eq!(names.prefix.as_str(), "acme");
        assert_eq!(names.info_next.as_str(), "acme_info_next");
    }

    #[test]
    fn every_field() {
        let text = r#"
[datastore]
url = "http://search.internal:7700/"
key_env = "ACME_SEARCH"
import_key_env = "ACME_IMPORT"
index_prefix = "acme2"
info = false
keep_sold_days = 0
quick_every = "90s"
compare_every = "2h"
full_sync_at = "23:59"

[datastore.source]
kind = "prestashop"
url = "https://www.shop.example/"
key_env = "ACME_SHOP"
currency = "EUR"
page_url = "https://www.shop.example/eshop"
order_lines = true
stock_list_every = "10m"

[datastore.source.conditions]
open_box = { name = "A - ROZBALENÉ", warranty_months = 24 }
used = { name = "C - POUŽITÉ" }

[datastore.live_stock]
kind = "prestashop"
url = "https://www.shop.example"
key_env = "ACME_LIVE"
"#;
        let cfg = DatastoreConfig::from_texts(text, None, &tenant()).unwrap();
        assert_eq!(cfg.url, "http://search.internal:7700");
        assert_eq!(cfg.key_env.as_str(), "ACME_SEARCH");
        assert_eq!(cfg.import_key_env.as_str(), "ACME_IMPORT");
        assert_eq!(cfg.index_prefix.as_str(), "acme2");
        assert_eq!(cfg.info, InfoIndex::Off);
        assert_eq!(cfg.keep_sold_days, 0);
        assert_eq!(cfg.quick_every, Duration::from_secs(90));
        assert_eq!(cfg.compare_every, Duration::from_secs(7_200));
        assert_eq!(cfg.full_sync_at.minutes(), 23 * 60 + 59);
        let s = prestashop(&cfg);
        assert_eq!(cfg.source.kind(), SourceKind::PrestaShop);
        assert_eq!(cfg.source.key_env().unwrap().as_str(), "ACME_SHOP");
        assert_eq!(s.url(), "https://www.shop.example");
        assert_eq!(s.currency().as_str(), "EUR");
        assert_eq!(s.page_url(), "https://www.shop.example/eshop");
        assert_eq!(s.order_lines(), OrderLines::On);
        assert_eq!(s.stock_list_every(), Duration::from_secs(600));
        let open = s.condition("open_box").unwrap();
        assert_eq!(open.name(), "A - ROZBALENÉ");
        assert_eq!(open.warranty_months(), Some(24));
        assert_eq!(s.condition("used").unwrap().warranty_months(), None);
        assert_eq!(
            cfg.live_stock,
            Some(LiveStockConfig {
                kind: SourceKind::PrestaShop,
                url: "https://www.shop.example".into(),
                key_env: EnvName::parse("t", "ACME_LIVE").unwrap(),
            })
        );
    }

    #[test]
    fn an_unknown_kind_is_refused_naming_it() {
        let text = BASE.replace("kind = \"prestashop\"", "kind = \"shopify\"");
        let err = DatastoreConfig::from_texts(&text, None, &tenant())
            .unwrap_err()
            .to_string();
        assert!(err.contains("datastore.source.kind"), "{err}");
        assert!(err.contains("shopify"), "{err}");
        let live = format!(
            "{BASE}\n[datastore.live_stock]\nkind = \"woo\"\nurl = \"https://a.example\"\nkey_env = \"K\"\n"
        );
        let err = DatastoreConfig::from_texts(&live, None, &tenant())
            .unwrap_err()
            .to_string();
        assert!(err.contains("datastore.live_stock.kind"), "{err}");
    }

    #[test]
    fn a_misspelt_key_is_refused_not_defaulted() {
        let err = DatastoreConfig::from_texts(&base_with("keep_sold_day = 3"), None, &tenant())
            .unwrap_err()
            .to_string();
        assert!(err.contains("keep_sold_day"), "{err}");
        let err =
            DatastoreConfig::from_texts(&format!("{BASE}order_line = true\n"), None, &tenant())
                .unwrap_err()
                .to_string();
        assert!(err.contains("order_line"), "{err}");
    }

    #[test]
    fn bad_values_are_refused_by_field() {
        for (extra, field) in [
            ("quick_every = \"0m\"", "datastore.quick_every"),
            ("quick_every = \"1d\"", "datastore.quick_every"),
            ("compare_every = \"m\"", "datastore.compare_every"),
            ("full_sync_at = \"24:00\"", "datastore.full_sync_at"),
            ("full_sync_at = \"1:00\"", "datastore.full_sync_at"),
            ("key_env = \"lower\"", "datastore.key_env"),
            ("index_prefix = \"a b\"", "index"),
            (
                "import_key_env = \"NS_DATASTORE_KEY\"",
                "datastore.import_key_env",
            ),
        ] {
            let err = DatastoreConfig::from_texts(&base_with(extra), None, &tenant()).unwrap_err();
            match err {
                DatastoreError::Invalid { field: f, .. } => assert_eq!(f, field, "{extra}"),
                other => panic!("{extra}: {other:?}"),
            }
        }
    }

    #[test]
    fn a_missing_section_is_refused() {
        let err = DatastoreConfig::from_texts("[serve]\nlisten = \"x\"\n", None, &tenant())
            .unwrap_err()
            .to_string();
        assert!(err.contains("datastore"), "{err}");
        let no_source = "[datastore]\nurl = \"http://127.0.0.1:7700\"\n";
        let err = DatastoreConfig::from_texts(no_source, None, &tenant())
            .unwrap_err()
            .to_string();
        assert!(err.contains("datastore.source"), "{err}");
    }

    #[test]
    fn an_optional_reader_gets_none_without_the_section_and_the_same_checks_with_it() {
        let none =
            DatastoreConfig::from_texts_if_present("[serve]\nlisten = \"x\"\n", None, &tenant())
                .unwrap();
        assert_eq!(none, None);
        let none = DatastoreConfig::from_texts_if_present(
            "",
            Some("[persona]\ntext = \"x\"\n"),
            &tenant(),
        )
        .unwrap();
        assert_eq!(none, None);
        let some = DatastoreConfig::from_texts_if_present(BASE, None, &tenant()).unwrap();
        assert_eq!(
            some,
            Some(DatastoreConfig::from_texts(BASE, None, &tenant()).unwrap())
        );
        // Only in the overlay is present too.
        let some = DatastoreConfig::from_texts_if_present("", Some(BASE), &tenant()).unwrap();
        assert_eq!(
            some.map(|c| c.index_prefix.as_str().to_string()),
            Some("acme".into())
        );
        let no_source = "[datastore]\nurl = \"http://127.0.0.1:7700\"\n";
        let err = DatastoreConfig::from_texts_if_present(no_source, None, &tenant())
            .unwrap_err()
            .to_string();
        assert!(err.contains("datastore.source"), "{err}");
    }

    const LIVE: &str = "\n[datastore.live_stock]\nkind = \"prestashop\"\nurl = \"https://live.shop.example\"\nkey_env = \"NS_LIVE_KEY\"\n";

    #[test]
    fn the_live_check_falls_back_to_the_source_shop_and_needs_the_key_it_reads_with() {
        // Was `the_live_check_is_off_without_its_section_...`: the owner chose
        // the fallback on 2026-12-01, so without `[datastore.live_stock]` the
        // check reads the source shop with the source's key.
        let dir = tempfile::tempdir().unwrap();
        let empty = Secrets::load(&dir.path().join(ENV_FILE), |_| None).unwrap();
        let fallback = DatastoreConfig::from_texts(BASE, None, &tenant()).unwrap();
        let err = fallback
            .live_check(&empty)
            .err()
            .map(|e| e.to_string())
            .unwrap();
        assert!(err.contains("NS_PRESTASHOP_KEY"), "{err}");
        let shop_keyed = Secrets::load(&dir.path().join(ENV_FILE), |name| {
            (name == "NS_PRESTASHOP_KEY").then(|| "shop-secret".to_string())
        })
        .unwrap();
        assert!(fallback.live_check(&shop_keyed).is_ok());

        let on = DatastoreConfig::from_texts(&format!("{BASE}{LIVE}"), None, &tenant()).unwrap();
        let err = on.live_check(&empty).err().map(|e| e.to_string()).unwrap();
        assert!(err.contains("NS_LIVE_KEY"), "{err}");
        // The section's own key, not the source's, is the one it needs.
        let err = on
            .live_check(&shop_keyed)
            .err()
            .map(|e| e.to_string())
            .unwrap();
        assert!(err.contains("NS_LIVE_KEY"), "{err}");
        let keyed = Secrets::load(&dir.path().join(ENV_FILE), |name| {
            (name == "NS_LIVE_KEY").then(|| "live-secret".to_string())
        })
        .unwrap();
        assert!(on.live_check(&keyed).is_ok());
    }

    /// Review of DS-7, finding 4: where the live check asks and which key
    /// it needs, pinned for both cases, so swapping the section's address
    /// for the source's turns a test red.
    #[test]
    fn the_live_check_asks_the_live_stock_shop_with_its_key_else_the_source_shop_with_its_own() {
        let source_url = "https://www.shop.example";
        let fallback = DatastoreConfig::from_texts(BASE, None, &tenant()).unwrap();
        let (settings, key_env) = fallback.live_target().unwrap();
        assert_eq!(settings.url(), source_url);
        assert_eq!(key_env.as_str(), "NS_PRESTASHOP_KEY");

        let on = DatastoreConfig::from_texts(&format!("{BASE}{LIVE}"), None, &tenant()).unwrap();
        let (settings, key_env) = on.live_target().unwrap();
        assert_eq!(settings.url(), "https://live.shop.example");
        assert_eq!(settings.key_env(), "NS_LIVE_KEY");
        assert_eq!(key_env.as_str(), "NS_LIVE_KEY");
    }

    /// `tenant.rs`'s `an_absent_overlay_key_keeps_the_base_value`, on this
    /// section: present replaces, absent keeps the base's, and a table the
    /// overlay names keeps the base's other keys.
    #[test]
    fn a_tenant_file_is_laid_over_the_base() {
        let base = base_with(
            "keep_sold_days = 3\n[datastore.source.conditions]\nopen_box = { name = \"A\", warranty_months = 24 }",
        );
        let overlay = r#"
[serve]
listen = "ignored by this section"

[datastore]
keep_sold_days = 10
index_prefix = "acme_shop"

[datastore.source]
order_lines = true

[datastore.source.conditions]
used = { name = "C", warranty_months = 12 }
"#;
        let cfg = DatastoreConfig::from_texts(&base, Some(overlay), &tenant()).unwrap();
        // Present: replaced.
        assert_eq!(cfg.keep_sold_days, 10);
        assert_eq!(cfg.index_prefix.as_str(), "acme_shop");
        // Absent: the base's.
        assert_eq!(cfg.url, "http://127.0.0.1:7700");
        let s = prestashop(&cfg);
        assert_eq!(s.order_lines(), OrderLines::On);
        assert_eq!(s.currency().as_str(), "CZK");
        // A nested table merges key by key.
        assert_eq!(s.condition("open_box").unwrap().name(), "A");
        assert_eq!(s.condition("used").unwrap().name(), "C");
    }

    /// The rest of `tenant.rs`'s rule: a value that is not a table, an array
    /// included, replaces wholesale.
    #[test]
    fn the_merge_replaces_arrays_whole_and_merges_tables() {
        let mut base: toml::Value =
            toml::from_str("a = [1, 2]\nb = 1\n[t]\nx = 1\ny = 2\n").unwrap();
        let over: toml::Value = toml::from_str("a = [3]\n[t]\ny = 5\nz = 6\n").unwrap();
        merge(&mut base, over);
        let want: toml::Value =
            toml::from_str("a = [3]\nb = 1\n[t]\nx = 1\ny = 5\nz = 6\n").unwrap();
        assert_eq!(base, want);
    }

    #[test]
    fn an_overlay_can_bring_the_whole_section() {
        let base = "[serve]\nlisten = \"x\"\n";
        let cfg = DatastoreConfig::from_texts(base, Some(BASE), &tenant()).unwrap();
        assert_eq!(cfg.index_prefix.as_str(), "acme");
    }

    #[test]
    fn load_reads_the_overlay_beside_the_config_when_there_is_one() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.toml");
        std::fs::write(&config, BASE).unwrap();
        let cfg = DatastoreConfig::load(&config, &tenant()).unwrap();
        assert_eq!(cfg.keep_sold_days, 7);
        std::fs::create_dir(dir.path().join(TENANT_DIR)).unwrap();
        std::fs::write(
            dir.path().join(TENANT_DIR).join("acme.toml"),
            "[datastore]\nkeep_sold_days = 2\n",
        )
        .unwrap();
        let cfg = DatastoreConfig::load(&config, &tenant()).unwrap();
        assert_eq!(cfg.keep_sold_days, 2);
        let other = DatastoreConfig::load(&config, &TenantId::parse("other").unwrap()).unwrap();
        assert_eq!(other.keep_sold_days, 7);
    }

    #[test]
    fn a_tenant_id_cannot_leave_the_tenant_folder() {
        for bad in ["", "../acme", "a/b", "a.b", "a\\b"] {
            assert!(TenantId::parse(bad).is_err(), "{bad:?}");
        }
        assert!(TenantId::parse("acme-2_b").is_ok());
    }

    #[test]
    fn a_missing_key_variable_is_named_in_the_error() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = Secrets::load(&dir.path().join(ENV_FILE), |_| None).unwrap();
        let name = EnvName::parse("t", "NS_DATASTORE_IMPORT_KEY").unwrap();
        let err = secrets.key(&name).unwrap_err();
        assert_eq!(
            err,
            DatastoreError::MissingKey {
                variable: "NS_DATASTORE_IMPORT_KEY".into()
            }
        );
        assert!(err.to_string().contains("NS_DATASTORE_IMPORT_KEY"));
    }

    #[test]
    fn a_key_comes_from_the_environment_then_the_env_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(ENV_FILE);
        std::fs::write(
            &path,
            "# keys\nA_KEY = \"from-file\"\nB_KEY=file-b\n\nnot a pair\n",
        )
        .unwrap();
        let secrets = Secrets::load(&path, |name| {
            (name == "B_KEY").then(|| "from-env".to_string())
        })
        .unwrap();
        let a = EnvName::parse("t", "A_KEY").unwrap();
        let b = EnvName::parse("t", "B_KEY").unwrap();
        assert_eq!(secrets.key(&a).unwrap().expose(), "from-file");
        assert_eq!(secrets.key(&b).unwrap().expose(), "from-env");
        // The master key's way: the environment only.
        assert!(matches!(
            secrets.environment_key(&a),
            Err(DatastoreError::MissingKey { .. })
        ));
        assert_eq!(secrets.environment_key(&b).unwrap().expose(), "from-env");
    }

    #[test]
    fn append_env_writes_and_never_replaces() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(ENV_FILE);
        std::fs::write(&path, "OTHER=1").unwrap();
        let a = EnvName::parse("t", "A_KEY").unwrap();
        let ka = ApiKey::new("value-a").unwrap();
        append_env(&path, &[(&a, &ka)]).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "OTHER=1\nA_KEY=value-a\n"
        );
        let other = ApiKey::new("value-b").unwrap();
        let err = append_env(&path, &[(&a, &other)]).unwrap_err().to_string();
        assert!(err.contains("A_KEY"), "{err}");
        assert!(!err.contains("value"), "{err}");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "OTHER=1\nA_KEY=value-a\n"
        );
    }
}
