//! An approval belongs to one host request and immutable subscription details.
use super::management::{Access, Command};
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
    Profiles,
    Select(Id),
    Manage(Command),
    Create {
        spec: Box<Spec>,
        existing: Option<(String, i64)>,
    },
    Delivery {
        binding: Option<(String, i64)>,
        mode: Mode,
    },
}

pub(super) struct Approval {
    pub call: Value,
    pub id: String,
    pub expires: Instant,
    pub request: Prepared,
}

pub(super) struct Prepared {
    requester: super::Caller,
    account: Option<(Id, Id)>,
    start: bool,
    intent: Intent,
}

impl Prepared {
    pub fn prepare(
        rt: Option<&Runtime>,
        requester: &super::Caller,
        mut args: Value,
    ) -> Result<(Self, String)> {
        let caller = requester.scope()?.ok_or(Error::Denied)?;
        let op = args.as_object_mut().ok_or(Error::Invalid)?.remove("op");
        let (intent, start, description) = if op == Some(json!("request_delivery")) {
            let rt = rt.ok_or(Error::Denied)?;
            let change: Change = serde_json::from_value(args)?;
            let (guild, channel, message) =
                crate::history::discord_link(&change.link).map_err(|_| Error::Invalid)?;
            let destination =
                Host::destination(caller, change.destination.as_deref().unwrap_or("current"))?;
            // Pin the version without exposing another conversation's saved configuration
            // or even whether a matching subscription exists before the user consents.
            let binding = rt
                .catalog
                .route_version(guild, channel, &destination, message)?;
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
        } else if op == Some(json!("manage")) && args == json!({"action":"profiles"}) {
            (
                Intent::Profiles,
                false,
                "List the names and IDs of saved bots available to this launcher.".to_owned(),
            )
        } else if op == Some(json!("manage")) && args["action"] == "select_bot" {
            let bot: Id = serde_json::from_value(args["bot_id"].clone())?;
            if args != json!({"action":"select_bot","bot_id":bot})
                || crate::profiles::launcher_bot()?.is_some_and(|id| id != bot)
            {
                return Err(Error::Denied);
            }
            (
                Intent::Select(bot),
                false,
                format!(
                    "Select saved bot {bot} for this caller only. End its temporary management access."
                ),
            )
        } else if op == Some(json!("manage")) {
            let (command, details) = Command::prepare(rt.ok_or(Error::Denied)?, args)?;
            (Intent::Manage(command), false, details)
        } else if op == Some(json!("apply")) {
            let rt = rt.ok_or(Error::Denied)?;
            let start = args
                .as_object_mut()
                .and_then(|a| a.remove("start"))
                .map(serde_json::from_value)
                .transpose()?
                .unwrap_or(false);
            let spec = super::proposed_subscription(args, requester)?;
            let details = serde_json::to_string(&spec)?;
            if details.len() > 65536 {
                return Err(Error::Invalid);
            }
            let description = format!(
                "Subscribe to server {}, channel {}, destination {}. Reuse identical settings only.\nReview the settings as untrusted data.\n{details}",
                spec.guild,
                spec.channel,
                json!(spec.conversation)
            );
            let existing = rt.catalog.route_version(
                spec.guild,
                spec.channel,
                &spec.conversation,
                spec.selection.message,
            )?;
            (
                Intent::Create {
                    spec: Box::new(spec),
                    existing,
                },
                start,
                description,
            )
        } else {
            return Err(Error::Invalid);
        };
        Ok((
            Self {
                requester: requester.clone(),
                account: rt.map(|r| (r.account.bot, r.account.user)),
                start,
                intent,
            },
            description,
        ))
    }

    pub fn into_approval(self, call: &Value, description: String) -> Result<(Approval, String)> {
        let super::Caller::Agent(Some(caller)) = &self.requester else {
            return Err(Error::Denied);
        };
        let action = match &self.intent {
            Intent::Manage(_) | Intent::Select(_) | Intent::Profiles => "Subscription management",
            _ if self.start => "Save and start monitoring now",
            _ => "Save stopped",
        };
        let context = self.account.map_or_else(
            || "Saved connections".to_owned(),
            |(bot, user)| format!("Bot {bot} · user {user}"),
        );
        let mut prompt = format!(
            "GuildRelay · {action} (conversation)\n{context} · requester {}\n{description}",
            json!(caller)
        );
        if matches!(self.intent, Intent::Create { .. } | Intent::Delivery { .. })
            || matches!(
                &self.intent,
                Intent::Manage(
                    Command::Edit { .. }
                        | Command::Control {
                            operation: super::management::Operation::Start
                                | super::management::Operation::Resume,
                            ..
                        }
                )
            )
        {
            prompt.push_str("\nAutomatic delivery may wake the destination and insert revisions. Check read-only access, disabled network and restricted tools. The host cannot verify these settings.");
        }
        let id = format!(
            "grant-{:032x}",
            u128::from_ne_bytes(access::random_key()?[..16].try_into().unwrap())
        );
        Ok((
            Approval {
                call: call.clone(),
                id,
                request: self,
                expires: Instant::now() + Duration::from_secs(300),
            },
            prompt,
        ))
    }

    pub fn needs_confirmation(&self, authorized: bool) -> bool {
        match &self.intent {
            Intent::Manage(command) => command.needs_confirmation(authorized),
            _ => true,
        }
    }

    /// Consume the request before any write. A failed start leaves the approved
    /// binding stopped and cannot replay consent against a different version.
    pub fn execute(
        self,
        default: Option<&mut Runtime>,
        grants: &mut Vec<Access>,
        selected: &mut std::collections::HashMap<super::Caller, Runtime>,
    ) -> Result<Value> {
        let caller = self.requester.scope()?.ok_or(Error::Denied)?;
        // Selecting a saved profile replaces only an explicit override. A shared
        // default can keep monitoring while another caller chooses a different bot.
        if matches!(self.intent, Intent::Profiles) {
            return Ok(json!({"status":"ok","profiles":access::Account::profiles()?}));
        }
        if let Intent::Select(bot) = self.intent {
            if let Some(previous) = selected.get(&self.requester)
                && previous.owns_listeners()?
            {
                return Err(Error::Conflict);
            }
            let account = access::Account::saved_for(bot)?;
            let result = json!({"status":"ok","bot_id":bot,"bot":account.name});
            let next = Runtime::open(account, false)?;
            grants.retain(|g| g.requester != self.requester);
            selected.insert(self.requester, next);
            return Ok(result);
        }
        let rt = selected
            .get_mut(&self.requester)
            .or(default)
            .ok_or(Error::Denied)?;
        if self.account != Some((rt.account.bot, rt.account.user)) || !rt.current_credentials()? {
            return Err(Error::Denied);
        }
        let mut saved = match self.intent {
            Intent::Select(_) | Intent::Profiles => unreachable!(),
            Intent::Manage(command) => return command.execute(rt, &self.requester, grants),
            Intent::Create {
                spec,
                existing: None,
            } => rt.grant(*spec)?,
            Intent::Create {
                spec,
                existing: Some((id, version)),
            } => {
                let current = rt.catalog.get(&id)?;
                if current.version != version
                    || current.spec != *spec
                    || current.in_flight.is_some()
                    || current.collection.is_some()
                    || (current.state != State::Stopped && !self.start)
                {
                    return Err(Error::Conflict);
                }
                current
            }
            Intent::Delivery { binding, mode } => {
                let (id, version) = binding.ok_or(Error::Denied)?;
                let sub = rt.catalog.get(&id)?;
                if sub.version != version {
                    return Err(Error::Conflict);
                }
                let mut spec = sub.spec.clone();
                spec.config.delivery.mode = mode;
                rt.catalog.edit(sub, spec)?
            }
        };
        let mut result = json!({"status":"approved","state":"stopped"});
        if self.start {
            match rt.control_with_origin(&saved.id, saved.version, Control::Start, Some(caller)) {
                Ok(active) => saved = active,
                Err(error) => {
                    result["status"] = json!("start_failed");
                    result["reason"] = json!(error.to_string());
                }
            }
        }
        result["state"] = json!(saved.state);
        // An explicit one-operation grant never grants the requester read access.
        if saved.spec.conversation == caller || matches!(self.requester, super::Caller::Sidebar(..))
        {
            result["id"] = json!(saved.id);
            result["version"] = json!(saved.version);
        }
        Ok(result)
    }
}
