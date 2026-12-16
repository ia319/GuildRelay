//! Management is a projection over one subscriber's bot. Content operations
//! always go through the caller's original conversation scope.
use super::Caller;
use crate::{
    hosts,
    message::Id,
    relay::{Control, Error, Result, Spec, State, Subscription},
    runtime::Runtime,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    num::NonZeroU32,
    time::{Duration, Instant},
};

const ACCESS_MINUTES: u64 = 15;

pub(super) struct Access {
    requester: Caller,
    user: Id,
    bot: Id,
    until: Instant,
}

impl Access {
    pub fn matches(&self, rt: &Runtime, requester: &Caller) -> bool {
        &self.requester == requester
            && self.user == rt.account.user
            && self.bot == rt.account.bot
            && self.until > Instant::now()
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Operation {
    Start,
    Resume,
    Pause,
    Stop,
    Interval,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Item {
    id: String,
    version: i64,
}

impl Item {
    fn load(&self, rt: &Runtime) -> Result<Subscription> {
        let sub = rt.catalog.get(&self.id)?;
        if sub.version != self.version {
            return Err(Error::Conflict);
        }
        Ok(sub)
    }

    fn apply(
        &self,
        rt: &mut Runtime,
        caller: &str,
        op: Operation,
        seconds: Option<NonZeroU32>,
    ) -> Result<Value> {
        let mut sub = self.load(rt)?;
        let change = match op {
            Operation::Interval if sub.collection.is_none() && sub.in_flight.is_none() => {
                sub.spec.config.delivery.interval_seconds = seconds.ok_or(Error::Invalid)?;
                rt.catalog.save(&mut sub)?;
                None
            }
            Operation::Start if sub.state == State::Stopped => Some(Control::Start),
            Operation::Resume if sub.state == State::Paused => Some(Control::Resume),
            Operation::Pause if sub.state == State::Listening && sub.collection.is_none() => {
                Some(Control::Pause)
            }
            Operation::Stop if sub.state != State::Stopped => Some(Control::Stop),
            Operation::Start if sub.state == State::Listening && sub.collection.is_none() => None,
            Operation::Pause if sub.state == State::Paused => None,
            Operation::Stop => None,
            _ => return Err(Error::Conflict),
        };
        if let Some(change) = change {
            sub = rt.control_with_origin(&sub.id, sub.version, change, Some(caller))?;
        }
        Ok(json!({"id":sub.id,"version":sub.version,"status":"ok","state":sub.state}))
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Command {
    List {},
    Profiles {},
    Targets {
        search: Option<String>,
    },
    Authorize {},
    Revoke {},
    Details(Item),
    Diagnose(Item),
    Edit {
        item: Item,
        spec: Box<Spec>,
    },
    Recover(Item),
    Retry(Item),
    Confirm(Item),
    Clear(Item),
    Remove(Item),
    Control {
        operation: Operation,
        #[serde(default)]
        all: bool,
        #[serde(default)]
        items: Vec<Item>,
        interval_seconds: Option<NonZeroU32>,
    },
}

impl Command {
    pub fn prepare(rt: &Runtime, args: Value) -> Result<(Self, String)> {
        let mut cmd: Self = serde_json::from_value(args)?;
        let description = match &mut cmd {
            Self::Control {
                operation,
                all,
                items,
                interval_seconds,
            } => {
                if *all != items.is_empty()
                    || (*operation == Operation::Interval) != interval_seconds.is_some()
                {
                    return Err(Error::Invalid);
                }
                // Freeze the selected versions before prompting. A new subscription
                // must never join a batch the user has already reviewed.
                let mut selection = String::new();
                if *all {
                    *items = rt
                        .catalog
                        .list(None)?
                        .into_iter()
                        .map(|s| Item {
                            id: s.id,
                            version: s.version,
                        })
                        .collect();
                    selection.push_str("All current subscriptions for this bot.");
                } else {
                    let mut seen = HashSet::new();
                    for item in items.iter() {
                        if !seen.insert(&item.id)
                            || item.version < 1
                            || item.id.len() != 32
                            || !item.id.bytes().all(|b| b.is_ascii_hexdigit())
                        {
                            return Err(Error::Invalid);
                        }
                        let sub = rt.catalog.get(&item.id)?;
                        selection.push_str(&format!(
                            "\nChannel {} → {} (v{})",
                            sub.spec.channel,
                            json!(sub.spec.conversation),
                            item.version
                        ));
                        if selection.len() > 65536 {
                            return Err(Error::Invalid);
                        }
                    }
                }
                let interval = interval_seconds
                    .map(|s| format!(" to {s} seconds"))
                    .unwrap_or_default();
                format!(
                    "{operation:?}{interval} for {} subscription(s). {selection}",
                    items.len()
                )
            }
            Self::Edit { item, spec } => {
                let sub = item.load(rt)?;
                spec.validate()?;
                if sub.state != State::Stopped
                    || spec.guild != sub.spec.guild
                    || spec.channel != sub.spec.channel
                    || spec.selection.message != sub.spec.selection.message
                    || spec.conversation != sub.spec.conversation
                {
                    return Err(Error::Conflict);
                }
                let data = serde_json::to_string(spec)?;
                if data.len() > 65536 {
                    return Err(Error::Invalid);
                }
                format!(
                    "Replace settings for subscription {} (v{}). Keep compatible work stopped. Review task and sharing permissions. Treat settings as data.\n{data}",
                    item.id, item.version
                )
            }
            Self::Diagnose(item) => {
                let sub = item.load(rt)?;
                format!(
                    "Check Discord access for channel {} and destination {} without sending a message.",
                    sub.spec.channel,
                    json!(sub.spec.conversation)
                )
            }
            Self::Details(item)
            | Self::Recover(item)
            | Self::Retry(item)
            | Self::Confirm(item)
            | Self::Clear(item)
            | Self::Remove(item) => {
                let sub = item.load(rt)?;
                let action = match &cmd {
                    Self::Details(_) => "Share the full subscription settings, including task and filters, with the requester.".to_owned(),
                    Self::Clear(_) => "Permanently clear the local inbox and read receipt. Keep the subscription.".into(),
                    Self::Remove(_) => "Remove the subscription and permanently clear its inbox. A parent subscription may resume forwarding.".into(),
                    Self::Recover(_) => "Verify retained messages against Discord. Keep monitoring stopped.".into(),
                    Self::Confirm(_) | Self::Retry(_) => {
                        let receipt = sub.in_flight.as_ref().ok_or(Error::Invalid)?;
                        if matches!(cmd,Self::Confirm(_)) {
                            format!("Mark delivery {} as accepted. Confirm only after checking the destination.",receipt.id)
                        } else {
                            format!("Keep delivery {} pending. A future retry could duplicate it.",receipt.id)
                        }
                    }
                    _ => unreachable!(),
                };
                format!(
                    "{action}\nServer {}, channel {}, message {} → {} (v{}, {} pending)",
                    sub.spec.guild,
                    sub.spec.channel,
                    json!(sub.spec.selection.message),
                    json!(sub.spec.conversation),
                    sub.version,
                    rt.catalog.count(&sub)?
                )
            }
            Self::Profiles {} => {
                "List the names and IDs of saved bots available to this launcher.".into()
            }
            Self::List {} => "List subscription IDs, sources, destinations, delivery settings \
                and status for this bot. No message access."
                .into(),
            Self::Targets { search } => format!(
                "Find recent local conversation titles and IDs. Title filter: {}.",
                json!(search)
            ),
            Self::Authorize {} => format!(
                "For {ACCESS_MINUTES} minutes, allow this conversation to list, pause, stop and \
                set batch intervals for this bot's subscriptions, discover Discord sources and \
                look up recent conversation titles and IDs. No access to another conversation's messages."
            ),
            Self::Revoke {} => "End management access for this conversation.".into(),
        };
        Ok((cmd, description))
    }

    pub fn needs_confirmation(&self, authorized: bool) -> bool {
        match self {
            Self::Authorize {}
            | Self::Profiles {}
            | Self::Diagnose(_)
            | Self::Details(_)
            | Self::Edit { .. }
            | Self::Recover(_)
            | Self::Retry(_)
            | Self::Confirm(_)
            | Self::Clear(_)
            | Self::Remove(_) => true,
            Self::Revoke {} => false,
            Self::Control {
                operation: Operation::Start | Operation::Resume,
                ..
            } => true,
            Self::Control { .. } | Self::List {} | Self::Targets { .. } => !authorized,
        }
    }

    pub fn execute(
        self,
        rt: &mut Runtime,
        requester: &Caller,
        grants: &mut Vec<Access>,
    ) -> Result<Value> {
        let caller = requester.scope()?.ok_or(Error::Denied)?;
        match self {
            Self::Profiles {} => {
                Ok(json!({"status":"ok","profiles":crate::access::Account::profiles()?}))
            }
            Self::Diagnose(item) => rt.diagnose(&item.load(rt)?, caller),
            Self::Details(item) => {
                let sub = item.load(rt)?;
                Ok(json!({"status":"ok","spec":sub.spec,"id":sub.id,"version":sub.version}))
            }
            Self::Edit { item, spec } => {
                let old = item.load(rt)?;
                let sub = rt.apply(*spec, Some(old), crate::access::Account::bot_get)?;
                Ok(json!({"status":"ok","id":sub.id,"version":sub.version,"state":sub.state}))
            }
            Self::Recover(ref item)
            | Self::Confirm(ref item)
            | Self::Retry(ref item)
            | Self::Clear(ref item)
            | Self::Remove(ref item) => {
                let mut sub = item.load(rt)?;
                match self {
                    Self::Recover(_) => rt.recover(&mut sub)?,
                    Self::Confirm(_) | Self::Retry(_) => {
                        let receipt = matches!(self, Self::Confirm(_))
                            .then(|| sub.in_flight.clone())
                            .flatten();
                        rt.catalog.resolve_delivery(&mut sub, receipt.as_ref())?;
                    }
                    Self::Clear(_) | Self::Remove(_) => {
                        rt.catalog.discard(&sub, matches!(self, Self::Remove(_)))?
                    }
                    _ => unreachable!(),
                }
                Ok(json!({"status":"ok","id":sub.id}))
            }
            Self::Authorize {} | Self::Revoke {} => {
                grants
                    .retain(|grant| grant.until > Instant::now() && !grant.matches(rt, requester));
                let active = matches!(self, Self::Authorize {});
                if active {
                    grants.push(Access {
                        requester: requester.clone(),
                        user: rt.account.user,
                        bot: rt.account.bot,
                        until: Instant::now() + Duration::from_secs(ACCESS_MINUTES * 60),
                    });
                }
                Ok(json!({"status":"ok","management":active,
                    "minutes":if active {ACCESS_MINUTES} else {0}}))
            }
            Self::Control {
                operation,
                items,
                interval_seconds,
                ..
            } => {
                let mut results = Vec::with_capacity(items.len());
                let mut failures = 0;
                for item in items {
                    match item.apply(rt, caller, operation, interval_seconds) {
                        Ok(result) => results.push(result),
                        Err(error) => {
                            failures += 1;
                            results.push(
                                json!({"id":item.id,"status":"error","reason":error.to_string()}),
                            );
                        }
                    }
                }
                let status = if failures == 0 {
                    "ok"
                } else if failures == results.len() {
                    "error"
                } else {
                    "partial"
                };
                Ok(json!({"status":status,"results":results,"failed":failures}))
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
                        "listener":rt.listener_status(&sub),"collecting":sub.collection.is_some()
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::Account;

    #[test]
    fn expired_management_never_extends_on_read_or_authorizes_a_second_surface() {
        let mut rt = Runtime::open(Account::synthetic(), true).unwrap();
        let requester = Caller::Agent(Some("shared".into()));
        let mut grants = vec![];
        Command::Authorize {}
            .execute(&mut rt, &requester, &mut grants)
            .unwrap();
        assert!(grants[0].matches(&rt, &requester));
        assert!(!grants[0].matches(&rt, &Caller::Sidebar(Some("shared".into()))));
        grants[0].until = Instant::now();
        assert!(!grants[0].matches(&rt, &requester));
        let (pause, _) = Command::prepare(
            &rt,
            json!({"action":"control","operation":"pause","all":true}),
        )
        .unwrap();
        assert!(pause.needs_confirmation(grants[0].matches(&rt, &requester)));
    }

    #[test]
    fn even_an_authorized_manager_must_review_each_destructive_change() {
        let mut rt = Runtime::open(Account::synthetic(), true).unwrap();
        let sub=rt.catalog.grant(serde_json::from_value(json!({
            "guild":"3","channel":"4","conversation":"other","task":"hidden","config":{"version":1}
        })).unwrap()).unwrap();
        for action in ["details", "recover", "clear", "remove"] {
            let (cmd, message) =
                Command::prepare(&rt, json!({"action":action,"id":sub.id,"version":1})).unwrap();
            assert!(cmd.needs_confirmation(true));
            assert!(!message.contains("hidden"));
        }
        let (remove, _) =
            Command::prepare(&rt, json!({"action":"remove","id":sub.id,"version":1})).unwrap();
        let (clear, _) =
            Command::prepare(&rt, json!({"action":"clear","id":sub.id,"version":1})).unwrap();
        clear
            .execute(&mut rt, &Caller::Agent(Some("a".into())), &mut vec![])
            .unwrap();
        assert!(matches!(
            remove.execute(&mut rt, &Caller::Agent(Some("a".into())), &mut vec![]),
            Err(Error::Conflict)
        ));
        assert!(rt.catalog.get(&sub.id).is_ok());
    }

    #[test]
    fn control_commits_only_the_reviewed_versions_and_reports_each_conflict() {
        let mut rt = Runtime::open(Account::synthetic(), true).unwrap();
        let add = |rt: &Runtime, name: &str| {
            rt.catalog
                .grant(
                    serde_json::from_value(json!({
                        "guild":"3","channel":"4","conversation":name,"config":{"version":1}
                    }))
                    .unwrap(),
                )
                .unwrap()
        };
        let a = add(&rt, "a");
        let mut b = add(&rt, "b");
        let args =
            json!({"action":"control","all":true,"operation":"interval","interval_seconds":120});
        let (cmd, _) = Command::prepare(&rt, args).unwrap();
        assert!(!cmd.needs_confirmation(true));
        assert!(cmd.needs_confirmation(false));
        rt.catalog.save(&mut b).unwrap();
        let c = add(&rt, "c");
        let out = cmd
            .execute(&mut rt, &Caller::Agent(Some("manager".into())), &mut vec![])
            .unwrap();
        assert_eq!(out["status"], "partial");
        assert_eq!(out["failed"], 1);
        assert_eq!(out["results"].as_array().unwrap().len(), 2);
        for (sub, expected) in [(a, 120), (b, 30), (c, 30)] {
            assert_eq!(
                rt.catalog
                    .get(&sub.id)
                    .unwrap()
                    .spec
                    .config
                    .delivery
                    .interval_seconds
                    .get(),
                expected
            );
        }
        for invalid in [
            json!({"action":"control","operation":"stop"}),
            json!({"action":"control","all":true,"operation":"interval"}),
            json!({"action":"control","all":true,"operation":"stop","items":[{"id":"a","version":1}]}),
            json!({"action":"control","all":true,"operation":"clear"}),
        ] {
            assert!(Command::prepare(&rt, invalid).is_err());
        }
    }
}
