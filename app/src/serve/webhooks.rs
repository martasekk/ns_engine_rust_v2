//! Telegram plan T4 (3d): serve tells Telegram where to deliver each bot's messages, and stops it
//! when a bot's token is removed.
//!
//! One long-lived task does every call, never the request path or the watch: it is handed the
//! latest [`Wanted`] (a `watch` channel, so a newer one replaces one not yet acted on) and
//! compares it, bot by bot, with what Telegram last confirmed. A bot whose call failed is not
//! confirmed, so the next hand-over tries it again even when nothing changed: a save of either
//! file after the retries ran out is that hand-over. A retry it is waiting on is dropped as soon
//! as a newer `Wanted` arrives, so an old token's call never lands after a newer one's.

use crate::factory::TelegramWanted;
use nschannel_http::platform::ReplyTransport;
use nschannel_http::telegram::{self, TelegramBot, WebhookError};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

/// Between the tries of a call that failed for a reason that may pass: three more over about a
/// minute (3d).
pub(super) const RETRIES: [Duration; 3] = [
    Duration::from_secs(5),
    Duration::from_secs(15),
    Duration::from_secs(40),
];

/// Where Telegram should deliver each bot's messages. Empty: to no bot. Deliberately not
/// `Debug`: it holds the tokens.
#[derive(Clone, Default)]
pub(super) struct Wanted {
    bots: Vec<TelegramBot>,
    url: String,
    api_base: String,
}

impl Wanted {
    /// What `wanted` asks of Telegram. A closed webhook asks for no bot, so every bot Telegram
    /// was told about is told to stop: a token removed, or `public_url` or `listen` gone, leaves
    /// no door Telegram should knock on (Q7).
    pub(super) fn of(wanted: &TelegramWanted) -> Wanted {
        match wanted {
            TelegramWanted::Open(open) => Wanted {
                bots: open.bots.clone(),
                url: open.webhook_url.clone(),
                api_base: open.api_base.clone(),
            },
            TelegramWanted::Closed { .. } => Wanted::default(),
        }
    }
}

/// What Telegram confirmed for one bot.
#[derive(Clone, PartialEq, Eq)]
struct Told {
    token: String,
    url: String,
    api_base: String,
}

/// The handle serve and the watch keep: hand it the latest [`Wanted`].
pub(super) struct Webhooks {
    wanted: tokio::sync::watch::Sender<Wanted>,
}

impl Webhooks {
    /// Starts the task, which acts on `first` at once: at start nothing is confirmed, so every
    /// open bot is told, since a token may have changed while serve was stopped (3d).
    pub(super) fn start(
        transport: Arc<dyn ReplyTransport>,
        retries: Vec<Duration>,
        first: Wanted,
    ) -> Webhooks {
        let (wanted, latest) = tokio::sync::watch::channel(first);
        tokio::spawn(run(latest, transport, retries));
        Webhooks { wanted }
    }

    /// Hands the task what the files want now. Every hand-over is acted on, an unchanged one
    /// included: that is how a bot whose calls ran out of retries is tried again.
    pub(super) fn want(&self, wanted: Wanted) {
        self.wanted.send_replace(wanted);
    }
}

/// How a pass over the bots ended.
enum Pass {
    /// Done, or out of retries.
    Settled,
    /// A newer `Wanted` arrived while a retry waited.
    Replaced,
}

async fn run(
    mut latest: tokio::sync::watch::Receiver<Wanted>,
    transport: Arc<dyn ReplyTransport>,
    retries: Vec<Duration>,
) {
    let mut told: BTreeMap<String, Told> = BTreeMap::new();
    loop {
        let wanted = latest.borrow_and_update().clone();
        let pass = settle(
            &wanted,
            &mut told,
            transport.as_ref(),
            &retries,
            &mut latest,
        )
        .await;
        if let Pass::Settled = pass {
            // Serve stopping drops the sender: nothing more will be wanted.
            if latest.changed().await.is_err() {
                return;
            }
        }
    }
}

/// One pass: brings Telegram to `wanted`, trying again after each of `retries` what failed for
/// a reason that may pass.
async fn settle(
    wanted: &Wanted,
    told: &mut BTreeMap<String, Told>,
    transport: &dyn ReplyTransport,
    retries: &[Duration],
    latest: &mut tokio::sync::watch::Receiver<Wanted>,
) -> Pass {
    // Bots Telegram refused for good in this pass (a bad token, a URL it will not take): not
    // tried again until the next hand-over.
    let mut refused = BTreeSet::new();
    let mut waits = retries.iter();
    loop {
        let failed = step(wanted, told, &mut refused, transport).await;
        if failed.is_empty() {
            return Pass::Settled;
        }
        let Some(wait) = waits.next() else {
            eprintln!(
                "telegram: gave up telling Telegram about {}; saving config.toml or .env tries \
                 again",
                failed.join(", ")
            );
            return Pass::Settled;
        };
        eprintln!(
            "telegram: trying again in {} s for {}",
            wait.as_secs_f32(),
            failed.join(", ")
        );
        tokio::select! {
            () = tokio::time::sleep(*wait) => {}
            changed = latest.changed() => match changed {
                Ok(()) => return Pass::Replaced,
                // Serve is stopping: finish this pass's retries anyway.
                Err(_) => tokio::time::sleep(*wait).await,
            },
        }
    }
}

/// One try at every bot whose webhook is not as wanted. Returns the bots whose call failed for
/// a reason that may pass.
async fn step(
    wanted: &Wanted,
    told: &mut BTreeMap<String, Told>,
    refused: &mut BTreeSet<String>,
    transport: &dyn ReplyTransport,
) -> Vec<String> {
    let mut failed = Vec::new();
    let mut bots: BTreeSet<String> = told.keys().cloned().collect();
    bots.extend(wanted.bots.iter().map(|b| b.bot.clone()));
    for bot in bots {
        let want = wanted.bots.iter().find(|b| b.bot == bot).map(|b| {
            (
                b,
                Told {
                    token: b.token.clone(),
                    url: wanted.url.clone(),
                    api_base: wanted.api_base.clone(),
                },
            )
        });
        let was = told.get(&bot).cloned();
        if let (Some((_, now)), Some(was)) = (&want, &was) {
            if now == was {
                continue;
            }
        }
        // A token gone or replaced, or another Bot API: the old token's webhook is deleted
        // first, so a token that is another Telegram bot's stops delivering to us. A moved URL
        // alone is a `setWebhook`, which replaces it.
        if let Some(was) = &was {
            let same_bot = want
                .as_ref()
                .is_some_and(|(_, now)| now.token == was.token && now.api_base == was.api_base);
            if !same_bot {
                let old = TelegramBot {
                    bot: bot.clone(),
                    token: was.token.clone(),
                };
                match telegram::delete_webhook(transport, &was.api_base, &old).await {
                    Ok(()) => {
                        eprintln!("telegram: Telegram no longer delivers {bot}'s messages here");
                        told.remove(&bot);
                    }
                    Err(e) if passes(&e) => {
                        eprintln!("telegram: deleteWebhook for {bot} failed: {e}");
                        failed.push(bot);
                        // The new token waits until the old one's webhook is gone.
                        continue;
                    }
                    Err(e) => {
                        // A revoked token is refused here: nothing more can be done with it.
                        eprintln!(
                            "telegram: deleteWebhook for {bot} with its old token was refused: \
                             {e}"
                        );
                        told.remove(&bot);
                    }
                }
            }
        }
        let Some((bot_now, now)) = want else {
            continue;
        };
        if refused.contains(&bot) {
            continue;
        }
        match telegram::set_webhook(transport, &now.api_base, bot_now, &now.url).await {
            Ok(()) => {
                eprintln!(
                    "telegram: Telegram delivers {bot}'s messages to {}",
                    now.url
                );
                told.insert(bot, now);
            }
            // `told` keeps what Telegram last confirmed: a token removed later is still deleted.
            Err(e) if passes(&e) => {
                eprintln!("telegram: setWebhook for {bot} failed: {e}");
                failed.push(bot);
            }
            Err(e) => {
                eprintln!(
                    "telegram: setWebhook for {bot} was refused: {e}; fix the token or \
                     [http] public_url and save again"
                );
                refused.insert(bot);
            }
        }
    }
    failed
}

/// Whether trying again may help: Telegram not reached, too many requests, or its own error.
fn passes(e: &WebhookError) -> bool {
    match e {
        WebhookError::Unreached(_) => true,
        WebhookError::Refused { status, .. } => *status == 429 || *status >= 500,
    }
}

#[cfg(test)]
mod tests;
