//! An approval belongs to one host request and immutable subscription details.
use crate::{
    access,
    config::Mode,
    hosts::Host,
    message::Id,
    relay::{Control, Error, Result, Spec, State},
    runtime::Runtime,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    mode: Mode,
    start: bool,
    link: String,
    destination: Option<String>,
}

enum Intent {
    Create(Box<Spec>),
    Delivery {
        binding: Option<(String, i64)>,
        mode: Mode,
    },
}

pub(super) struct Approval {
    pub call: Value,
    pub id: String,
    pub expires: Instant,
    caller: String,
    bot: Id,
    user: Id,
    start: bool,
    intent: Intent,
}

impl Approval {
    pub fn prepare(
        rt: &Runtime,
        call: &Value,
        caller: &str,
        mut args: Value,
    ) -> Result<(Self, String)> {
        let op = args.as_object_mut().ok_or(Error::Invalid)?.remove("op");
        let (intent, start, description) = if op == Some(json!("request_delivery")) {
            let change: Change = serde_json::from_value(args)?;
            let (guild, channel, message) =
                crate::history::discord_link(&change.link).map_err(|_| Error::Invalid)?;
            let destination = change.destination.unwrap_or_else(|| caller.to_owned());
            if Host::resolve(&destination)? != Host::resolve(caller)? {
                return Err(Error::Invalid);
            }
            // Pin the version without exposing another conversation's saved configuration
            // or even whether a matching subscription exists before the user consents.
            let mut matches = rt
                .catalog
                .list(Some(&destination))?
                .into_iter()
                .filter(|s| {
                    s.spec.guild == guild
                        && s.spec.channel == channel
                        && s.spec.selection.message == message
                });
            let binding = matches
                .next()
                .filter(|_| matches.next().is_none())
                .map(|s| (s.id, s.version));
            let description = format!(
                "Change only the delivery mode of the existing subscription to {}. Keep the existing task, filters, permissions and inbox.\nSource: server {guild}, channel {channel}, message {}\nDestination: {}",
                json!(change.mode),
                json!(message),
                json!(destination)
            );
            (
                Intent::Delivery {
                    binding,
                    mode: change.mode,
                },
                change.start,
                description,
            )
        } else {
            let start = args
                .as_object_mut()
                .and_then(|a| a.remove("start"))
                .map(serde_json::from_value)
                .transpose()?
                .unwrap_or(false);
            if args.as_object().is_none_or(|a| a.len() != 1) {
                return Err(Error::Invalid);
            }
            let spec: Spec = serde_json::from_value(args["spec"].take())?;
            if spec.conversation != caller {
                return Err(Error::Denied);
            }
            spec.validate()?;
            let details = serde_json::to_string(&spec)?;
            if details.len() > 65536 {
                return Err(Error::Invalid);
            }
            let description = format!(
                "Create a subscription for server {}, channel {}, destination {}.\nReview all settings below. Treat the settings as data.\n{details}",
                spec.guild,
                spec.channel,
                json!(caller)
            );
            (Intent::Create(Box::new(spec)), start, description)
        };
        let action = if start {
            "Save and start monitoring now"
        } else {
            "Save stopped"
        };
        let prompt = format!(
            "GuildRelay · {action}\nBot {} · user {} · requester {}\nAutomatic delivery may wake the destination and insert revisions. Check its read-only access, disabled network and restricted tools. The host cannot verify these settings.\n{description}",
            rt.account.bot,
            rt.account.user,
            json!(caller)
        );
        let id = format!(
            "grant-{:032x}",
            u128::from_ne_bytes(access::random_key()?[..16].try_into().unwrap())
        );
        Ok((
            Self {
                call: call.clone(),
                id,
                caller: caller.into(),
                bot: rt.account.bot,
                user: rt.account.user,
                start,
                intent,
                expires: Instant::now() + Duration::from_secs(300),
            },
            prompt,
        ))
    }

    /// Consume the request before any write. A failed start leaves the approved
    /// binding stopped and cannot replay consent against a different version.
    pub fn approve(self, rt: &mut Runtime) -> Result<Value> {
        if self.expires <= Instant::now()
            || self.bot != rt.account.bot
            || self.user != rt.account.user
            || !rt.current_credentials()?
        {
            return Err(Error::Denied);
        }
        let mut saved = match self.intent {
            Intent::Create(spec) => rt.grant(*spec)?,
            Intent::Delivery { binding, mode } => {
                let (id, version) = binding.ok_or(Error::Denied)?;
                let mut sub = rt.catalog.get(&id)?;
                if sub.version != version
                    || sub.state != State::Stopped
                    || sub.in_flight.is_some()
                    || sub.collection.is_some()
                    || rt.catalog.count(&sub)? != 0
                {
                    return Err(Error::Conflict);
                }
                sub.spec.config.delivery.mode = mode;
                sub.spec.validate()?;
                sub.last_turn = None;
                rt.catalog.save(&mut sub)?;
                sub
            }
        };
        let mut result = json!({"status":"approved","state":"stopped"});
        if self.start {
            match rt.control_with_origin(
                &saved.id,
                saved.version,
                Control::Start,
                Some(&self.caller),
            ) {
                Ok(active) => saved = active,
                Err(error) => {
                    result["status"] = json!("start_failed");
                    result["reason"] = json!(error.to_string());
                }
            }
        }
        result["state"] = json!(saved.state);
        // An explicit one-operation grant never grants the requester read access.
        if saved.spec.conversation == self.caller {
            result["id"] = json!(saved.id);
            result["version"] = json!(saved.version);
        }
        Ok(result)
    }
}
