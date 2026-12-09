//! Page plan O4 (3d): a bot's own key variables are read from `.env` again, so a value changed
//! there rebuilds that bot alone, live; a shared key changed there still needs a restart. Over
//! B5's folder and recording builder, with the bots stamped and the shared keys read from the
//! folder's `.env` as serve's start does. No test here reads a value from or writes one to the
//! process environment.

use super::*;

/// Shared's emitter key.
const SHARED_KEY: &str = "NS_TEST_O4_SHARED_KEY";
/// The key of the bot `sales` on its own provider account.
const SALES_KEY: &str = "NS_TEST_O4_SALES_KEY";
/// The key a `groq:` model reads: the preset's, named by no config.
const GROQ_KEY: &str = "GROQ_API_KEY";

/// A `config.toml` for web bots under JWT auth, Shared on OpenRouter with its emitter's key
/// [`SHARED_KEY`], then the `[[bots]]` entries.
fn shared_config(bots: &str) -> String {
    format!(
        "[llm]\nprovider = \"openrouter\"\n\
         [llm.emitter]\nmodel = \"shop/default\"\napi_key_env = \"{SHARED_KEY}\"\n\
         [serve]\nlisten = {LISTEN:?}\nauth = \"jwt\"\n\
         [auth]\nsigning_key_envs = [\"{KEY}\"]\n\
         {bots}"
    )
}

/// `sales` on its own provider and key, `returns` on Shared's.
const OWN_ACCOUNT: &str = "[[bots]]\nid = \"sales\"\nmodel = \"m-1\"\n\
    llm.provider = \"mistral\"\nllm.api_key_env = \"NS_TEST_O4_SALES_KEY\"\n\
    [[bots]]\nid = \"returns\"\n";

/// A `.env` holding these `(name, value)` pairs.
fn env(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(name, value)| format!("{name}=\"{value}\"\n"))
        .collect()
}

impl Watched {
    /// Saves `.env` by rename, as the page saves a file, so no pass reads it half written.
    fn save_env(&self, text: &str) {
        let saving = self.root.path().join(".env.saving");
        std::fs::write(&saving, text).expect("write");
        std::fs::rename(&saving, self.root.path().join(SECRETS_FILE)).expect("rename");
    }
}

/// O4: a bot with its own provider and key is rebuilt live when its key's value changes in
/// `.env`; the other bot is not, and no line says a restart is needed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bot_s_own_key_changed_in_env_rebuilds_that_bot_alone_without_a_restart() {
    let w = Watched::start_with_env(
        &shared_config(OWN_ACCOUNT),
        &[],
        Some(&env(&[(SHARED_KEY, "shared"), (SALES_KEY, "one")])),
    )
    .await;
    let before = w.passes();

    w.save_env(&env(&[(SHARED_KEY, "shared"), (SALES_KEY, "two")]));
    until("sales's rebuild", || w.builds("sales").len() == 2).await;
    w.passed(before).await;
    assert_eq!(w.builds("returns").len(), 1, "returns is not rebuilt");
    assert_eq!(
        w.said("bot sales runs its change").len(),
        1,
        "{:?}",
        w.said("")
    );
    assert!(w.said("needs a restart").is_empty(), "{:?}", w.said(""));
}

/// O4: Shared's key changed in `.env` is still one "needs a restart" line naming `[llm]`, and
/// rebuilds no bot, a bot on its own account neither.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shared_key_changed_in_env_needs_a_restart_and_rebuilds_nothing() {
    let w = Watched::start_with_env(
        &shared_config(OWN_ACCOUNT),
        &[],
        Some(&env(&[(SHARED_KEY, "one"), (SALES_KEY, "sales")])),
    )
    .await;
    let before = w.passes();

    w.save_env(&env(&[(SHARED_KEY, "two"), (SALES_KEY, "sales")]));
    until("the restart line", || !w.said("needs a restart").is_empty()).await;
    w.passed(before).await;
    let restart = w.said("needs a restart");
    assert_eq!(restart.len(), 1, "{:?}", w.said(""));
    assert!(restart[0].contains("[llm]"), "{restart:?}");
    assert_eq!(w.builds("sales").len(), 1, "sales is not rebuilt");
    assert_eq!(w.builds("returns").len(), 1, "returns is not rebuilt");
}

/// O4: the key of a bot's `provider:` model (`groq:` reads `GROQ_API_KEY`) is that bot's own,
/// so a change to it in `.env` rebuilds that bot live; before, it counted as shared and asked for
/// a restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prefix_model_bot_s_key_changed_in_env_rebuilds_it_live() {
    assert!(
        !crate::env::is_set(GROQ_KEY),
        "{GROQ_KEY} is exported, so this process never reads it from .env: unset it to run this"
    );
    let w = Watched::start_with_env(
        &shared_config(
            "[[bots]]\nid = \"sales\"\nmodel = \"groq:llama-3.1-8b-instant\"\n\
             [[bots]]\nid = \"returns\"\n",
        ),
        &[],
        Some(&env(&[(SHARED_KEY, "shared"), (GROQ_KEY, "one")])),
    )
    .await;
    let before = w.passes();

    w.save_env(&env(&[(SHARED_KEY, "shared"), (GROQ_KEY, "two")]));
    until("sales's rebuild", || w.builds("sales").len() == 2).await;
    w.passed(before).await;
    assert_eq!(w.builds("returns").len(), 1, "returns is not rebuilt");
    assert!(w.said("needs a restart").is_empty(), "{:?}", w.said(""));
}
