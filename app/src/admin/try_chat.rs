//! The test chat's engines as `ns-app` builds them (one-process plan, C1, Q6): the settings page
//! in `ns-admin` asks for them through [`TryChatEngines`], and the parts that need the binary's
//! client plumbing and the process environment are here. Moved from `app/src/admin/try_chat.rs`.

use std::sync::Arc;

use nsadmin::{Model, TryChat, TryChatEngines, TryEngine, TryError};
use nscore::TurnClassifier;

use crate::config::{AppConfig, Role};

// The variable the test chat's classifier key is read from moved with the schema (one-process plan, A3).
use nssettings::schema::JEV_KEY_ENV;

/// The test chat's model and classifier, from `config.toml` and the process environment.
pub(crate) struct AppEngines;

#[async_trait::async_trait]
impl TryChatEngines for AppEngines {
    fn classifier(&self) -> Option<Arc<dyn TurnClassifier>> {
        jev()
    }

    async fn build(&self, chat: TryChat<'_>) -> Result<TryEngine, TryError> {
        let model = configured_model(chat.config().clone())?;
        chat.engine(model).await
    }
}

/// Jev on OpenRouter's Decisions API, when `OPENROUTER_API_KEY` is set (FS-2 measured it). Read per
/// turn, so a key set in the vault while the editor is open takes effect on the next message.
fn jev() -> Option<Arc<dyn TurnClassifier>> {
    let key = crate::env_value(JEV_KEY_ENV).filter(|k| !k.is_empty())?;
    let transport = Arc::new(nsllm::transport::ReqwestTransport::new());
    Some(Arc::new(nsllm::decide::JevClient::new(transport, key)))
}

/// The emitter `cfg` names, with the same overrides `main` applies.
fn configured_model(mut cfg: AppConfig) -> Result<Model, TryError> {
    cfg.apply_llm_overrides(
        crate::env_override("NS_PROVIDER"),
        crate::env_override("NS_MODEL"),
    );
    let target = cfg.llm.role(Role::Emitter).map_err(TryError::Model)?;
    let key = target.key(&crate::env_value).ok_or_else(|| {
        TryError::Model(format!(
            "{} is not set, so the emitter's provider cannot be called. Set it in Settings, or pick a \
             local provider there.",
            target.api_key_env
        ))
    })?;
    let schema_profile = cfg.llm.schema_profile().map_err(TryError::Model)?;
    let (shape, _) = cfg
        .llm
        .shape(target.role, &target.model, nsllm::emitter::default_shape())
        .map_err(TryError::Model)?;
    let transport = Arc::new(nsllm::transport::ReqwestTransport::new());
    let client = crate::client_for(&target, transport, &key, None);
    Ok(Model {
        emitter: Box::new(
            nsllm::emitter::CloudEmitter::new(client, target.model.clone()).with_shape(shape),
        ),
        schema_profile,
        describe: target.describe(),
    })
}
