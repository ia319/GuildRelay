//! Management is a projection over one subscriber's bot. Content operations
//! always go through the caller's original conversation scope.
use crate::{
    hosts,
    message::Id,
    relay::{Error, Result},
    runtime::Runtime,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const ACCESS_MINUTES: u64 = 15;

pub(super) struct Access {
    caller: String,
    user: Id,
    bot: Id,
    until: Instant,
}

impl Access {
    pub fn matches(&self, rt: &Runtime, caller: &str) -> bool {
        self.caller == caller
            && self.user == rt.account.user
            && self.bot == rt.account.bot
            && self.until > Instant::now()
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Command {
    List {},
    Targets { search: Option<String> },
    Authorize {},
    Revoke {},
}

impl Command {
    pub fn description(&self) -> String {
        match self {
            Self::List {} => "List subscription IDs, sources, destinations, delivery settings and status for this bot. No message access.".into(),
            Self::Targets { search } => format!("Find recent local conversation titles and IDs. Title filter: {}.", json!(search)),
            Self::Authorize {} => format!("For {ACCESS_MINUTES} minutes, allow this conversation to list all subscriptions for this bot, discover Discord sources and look up recent conversation titles and IDs. No access to another conversation's messages."),
            Self::Revoke {} => "End management access for this conversation.".into(),
        }
    }

    pub fn needs_confirmation(&self, authorized: bool) -> bool {
        match self {
            Self::Authorize {} => true,
            Self::Revoke {} => false,
            Self::List {} | Self::Targets { .. } => !authorized,
        }
    }

    pub fn execute(
        self,
        rt: &mut Runtime,
        caller: &str,
        grants: &mut Vec<Access>,
    ) -> Result<Value> {
        match self {
            Self::Authorize {} | Self::Revoke {} => {
                grants.retain(|grant| grant.until > Instant::now() && !grant.matches(rt, caller));
                let active = matches!(self, Self::Authorize {});
                if active {
                    grants.push(Access {
                        caller: caller.to_owned(),
                        user: rt.account.user,
                        bot: rt.account.bot,
                        until: Instant::now() + Duration::from_secs(ACCESS_MINUTES * 60),
                    });
                }
                Ok(json!({"status":"ok","management":active,
                    "minutes":if active {ACCESS_MINUTES} else {0}}))
            }
            Self::List {} => {
                let mut rows = Vec::new();
                for sub in rt.list(None)? {
                    let delivery = &sub.spec.config.delivery;
                    rows.push(json!({
                        "id":sub.id,"version":sub.version,"guild":sub.spec.guild,
                        "channel":sub.spec.channel,"message":sub.spec.selection.message,
                        "source_name":sub.source_name,"destination":sub.spec.conversation,
                        "mode":delivery.mode,"interval_seconds":delivery.interval_seconds,
                        "pending":rt.catalog.count(&sub)?,"state":sub.state,"reason":sub.reason,
                        "uncertain":sub.in_flight.is_some(),"gap":sub.gap,"last_delivery":sub.last_delivery,
                        "collecting":sub.collection.is_some()
                    }));
                }
                Ok(
                    json!({"status":"ok","bot":rt.account.name,"bot_id":rt.account.bot,"subscriptions":rows}),
                )
            }
            Self::Targets { search } => {
                let query = search.unwrap_or_default().trim().to_lowercase();
                if query.len() > 256 {
                    return Err(Error::Invalid);
                }
                let matches = hosts::discover(Some(caller))?
                    .into_iter()
                    .filter(|t| {
                        query.is_empty()
                            || t.name
                                .as_deref()
                                .is_some_and(|n| n.to_lowercase().contains(&query))
                    })
                    .map(|t| json!({"id":t.id,"name":t.name}))
                    .collect::<Vec<_>>();
                Ok(json!({"status":"ok","targets":matches}))
            }
        }
    }
}
