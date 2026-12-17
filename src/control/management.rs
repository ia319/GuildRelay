//! Management is a projection over one subscriber's bot. Content operations
//! always go through the caller's original conversation scope.
use super::{Caller, SubscriptionRef};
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
    pub(super) requester: Caller,
    user: Id,
    bot: Id,
    until: Instant,
}

impl Access {
    pub fn account(&self) -> (Id, Id) {
        (self.bot, self.user)
    }

    pub fn matches(&self, rt: &Runtime, requester: &Caller) -> bool {
        &self.requester == requester
            && self.account() == (rt.account.bot, rt.account.user)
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

impl SubscriptionRef {
    // A declined form must not reveal the existence, version or receipt of a
    // guessed subscription through a different pre-approval error.
    fn reference(&self) -> Result<String> {
        if self.version < 1
            || self.id.len() != 32
            || !self.id.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(Error::Invalid);
        }
        Ok(format!("subscription {} (v{})", self.id, self.version))
    }

    pub(super) fn load(&self, rt: &Runtime) -> Result<Subscription> {
        let sub = rt.catalog.get(&self.id)?;
        if sub.version != self.version {
            return Err(Error::Conflict);
        }
        Ok(sub)
    }

    fn apply(
        &self,
        rt: &mut Runtime,
        caller: Option<&str>,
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
            sub = rt.control_with_origin(&sub.id, sub.version, change, caller)?;
        }
        Ok(json!({"id":sub.id,"version":sub.version,"status":"ok","state":sub.state}))
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Command {
    List {},
    Targets {
        search: Option<String>,
    },
    Authorize {},
    Revoke {},
    Details(SubscriptionRef),
    Diagnose(SubscriptionRef),
    Edit {
        item: SubscriptionRef,
        spec: Box<Spec>,
    },
    Recover(SubscriptionRef),
    Retry(SubscriptionRef),
    Confirm(SubscriptionRef),
    Clear(SubscriptionRef),
    Remove(SubscriptionRef),
    Control {
        operation: Operation,
        #[serde(default)]
        all: bool,
        #[serde(default)]
        items: Vec<SubscriptionRef>,
        interval_seconds: Option<NonZeroU32>,
    },
}

// Commit each reviewed version independently so a conflict cannot keep
// the remaining listeners running when the user asks to stop them.
pub(super) fn apply_controls(
    rt: &mut Runtime,
    caller: Option<&str>,
    operation: Operation,
    items: Vec<SubscriptionRef>,
    interval_seconds: Option<NonZeroU32>,
) -> Value {
    let mut results = Vec::with_capacity(items.len());
    let mut failures = 0;
    for item in items {
        match item.apply(rt, caller, operation, interval_seconds) {
            Ok(result) => results.push(result),
            Err(error) => {
                failures += 1;
                results.push(json!({"id":item.id,"status":"error","reason":error.to_string()}));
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
    json!({"status":status,"results":results,"failed":failures})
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
                        .map(|s| SubscriptionRef {
                            id: s.id,
                            version: s.version,
                        })
                        .collect();
                    selection.push_str("All current subscriptions for this bot.");
                } else {
                    let mut seen = HashSet::new();
                    for item in items.iter() {
                        if !seen.insert(&item.id) {
                            return Err(Error::Invalid);
                        }
                        selection.push('\n');
                        selection.push_str(&item.reference()?);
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
                let reference = item.reference()?;
                spec.validate()?;
                let data = serde_json::to_string(spec)?;
                if data.len() > 65536 {
                    return Err(Error::Invalid);
                }
                format!(
                    "Replace settings for {reference}. Keep compatible work stopped. Review task and sharing permissions. Treat settings as data.\n{data}"
                )
            }
            Self::Diagnose(item) => format!(
                "Check Discord access and destination availability for {} without sending a message.",
                item.reference()?
            ),
            Self::Details(item) => format!(
                "Share the task, filters and complete settings for {}.",
                item.reference()?
            ),
            Self::Clear(item) => format!(
                "Permanently clear the inbox and read receipt for {}. Keep the subscription.",
                item.reference()?
            ),
            Self::Remove(item) => format!(
                "Remove {} and permanently clear its inbox. A parent subscription may resume forwarding.",
                item.reference()?
            ),
            Self::Recover(item) => format!(
                "Verify retained messages for {} against Discord. Keep monitoring stopped.",
                item.reference()?
            ),
            Self::Confirm(item) => format!(
                "Confirm receipt for {}. Proceed only if the destination accepted the exact pending delivery.",
                item.reference()?
            ),
            Self::Retry(item) => format!(
                "Keep the delivery for {} pending. Restarting could duplicate it.",
                item.reference()?
            ),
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
            } => Ok(apply_controls(
                rt,
                Some(caller),
                operation,
                items,
                interval_seconds,
            )),
            Self::List {} => {
                let mut rows = Vec::new();
                for sub in rt.list(None)? {
                    let delivery = &sub.spec.config.delivery;
                    let pending = rt.catalog.count(&sub)?;
                    let mut row = json!({
                        "id":sub.id,"version":sub.version,"guild":sub.spec.guild,
                        "channel":sub.spec.channel,"message":sub.spec.selection.message,
                        "source_name":sub.source_name,"destination":sub.spec.conversation,
                        "mode":delivery.mode,"interval_seconds":delivery.interval_seconds,
                        "pending":pending,"state":sub.state,"reason":sub.reason,
                        "uncertain":sub.in_flight.is_some(),"gap":sub.gap,"last_delivery":sub.last_delivery,
                        "listener":rt.listener_status(&sub),"collecting":sub.collection.is_some()
                    });
                    // Only the user view needs recovery metadata. Never expose
                    // the message keys inside a receipt through a summary.
                    if matches!(requester, Caller::Sidebar(..)) {
                        row["host"] = json!(
                            hosts::Host::resolve(&sub.spec.conversation)
                                .ok()
                                .map(hosts::Host::key)
                        );
                        row["collection"] = json!(sub.collection);
                        row["delivery_id"] =
                            json!(sub.in_flight.as_ref().map(|receipt| &receipt.id));
                        if pending > 0 && sub.reason.is_some() {
                            row["pending_range"] = json!(rt.catalog.pending_range(&sub)?);
                        }
                    }
                    rows.push(row);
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
        assert!(!grants[0].matches(&rt, &Caller::Sidebar("shared".into(), 1)));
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
    fn an_unapproved_request_cannot_probe_saved_versions_or_receipts() {
        let rt = Runtime::open(Account::synthetic(), true).unwrap();
        let sub = rt
            .catalog
            .grant(
                serde_json::from_value(json!({
                    "guild":"3","channel":"4","conversation":"hidden","config":{"version":1}
                }))
                .unwrap(),
            )
            .unwrap();
        for action in [
            "details", "diagnose", "recover", "clear", "remove", "retry", "confirm",
        ] {
            for (id, version) in [
                (sub.id.as_str(), 1),
                (sub.id.as_str(), 2),
                ("00000000000000000000000000000000", 1),
            ] {
                let (request, prompt) =
                    Command::prepare(&rt, json!({"action":action,"id":id,"version":version}))
                        .unwrap();
                assert!(request.needs_confirmation(false));
                assert!(!prompt.contains("hidden"));
            }
        }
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
