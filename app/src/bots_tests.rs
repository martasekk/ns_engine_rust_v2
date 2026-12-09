//! The one `bots.rs` test that needs `app`: it asks `crate::models::remote_encoder`, which stays in `app`,
//! while `bots.rs` moved to `ns-settings` (one-process plan, A2). Moved here whole, assertions unchanged.

use crate::bots::load_bots;

/// S5b: the shared sections without an `[llm]`, which each model test writes itself.
/// A copy of the one in `nssettings::bots`'s tests, which are private to that crate.
const MODEL_BASE: &str = "[store]\npath = \"ns.sqlite\"\n";

/// S5b: what every bot shares stays on config.toml's account whatever a bot names: the
/// store's hosted encoder and the judge read `shared_llm()`. The first bot being the one on
/// another provider changes nothing, and neither does the order.
#[test]
fn a_bot_s_model_leaves_the_store_and_encoder_on_shared_llm() {
    let dir = tempfile::tempdir().expect("tempdir");
    let text = |first: &str, second: &str| {
        format!(
            "{MODEL_BASE}[llm]\nprovider = \"openrouter\"\n\
             [llm.emitter]\nmodel = \"shop/default\"\napi_key_env = \"S5B_ENCODER_TEST_KEY\"\n\
             [recall]\nencoder = \"remote\"\nembed_model = \"shop/embed\"\n\
             rerank_model = \"shop/rerank\"\n\
             {first}{second}"
        )
    };
    let mistral = "[[bots]]\nid = \"returns\"\nmodel = \"mistral:mistral-small-latest\"\n";
    let plain = "[[bots]]\nid = \"plain\"\n";
    for order in [text(mistral, plain), text(plain, mistral)] {
        let bots = load_bots(&order, dir.path()).expect("loads");
        for bot in &bots {
            let shared = bot
                .app
                .shared_llm()
                .role(crate::config::Role::Emitter)
                .expect("resolves");
            assert_eq!(shared.model, "shop/default", "{}", bot.id);
            assert_eq!(shared.api_key_env, "S5B_ENCODER_TEST_KEY", "{}", bot.id);
            assert!(
                !shared.base_url_or_default().contains("mistral"),
                "{}: {}",
                bot.id,
                shared.base_url_or_default()
            );
            // The encoder itself asks for config.toml's key variable (unset here).
            let refused = crate::models::remote_encoder(&bot.app)
                .err()
                .expect("no key in the test environment");
            assert!(
                refused.contains("S5B_ENCODER_TEST_KEY"),
                "{}: {refused}",
                bot.id
            );
        }
    }
}
