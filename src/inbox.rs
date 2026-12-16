//! Per-recipient decisions. No transport, timeouts, or host calls happen here.

use crate::config::{BusyPolicy, Config, Mode, Trigger};
use crate::message::{Author, Effect, Field, Message, MessageKey, MessageState, Observation};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::ops::RangeInclusive;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum Notice {
    #[serde(rename = "message.create")]
    Created,
    #[serde(rename = "message.update")]
    /// Send the full current [`Entry::message`] even when this is the first delivery.
    /// A missing `replaces_revision` means the recipient has no confirmed baseline.
    Updated { changed_fields: Vec<Field> },
    #[serde(rename = "message.delete")]
    Deleted,
    #[serde(rename = "subscription.retract")]
    Retracted,
}

/// The caller determines eligibility from its trusted binding and active turn ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostState {
    Idle,
    EligibleTurn,
    UnrelatedTurn,
    /// Approval wait, manual interruption, revoked permission, or an unavailable host.
    Blocked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Hold,
    ReadOnDemand,
    Batch,
    Start,
    Queue,
    Steer,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pending {
    pub revision: u64,
    pub replaces_revision: Option<u64>,
    pub received_at: DateTime<Utc>,
    pub notice: Notice,
    pub mode: Mode,
    pub busy_policy: BusyPolicy,
}

impl Pending {
    /// Classify the next operation. The scheduler still owns rate limits and batching.
    pub fn action(&self, host: HostState) -> Action {
        if host == HostState::Blocked {
            return Action::Hold;
        }
        match (self.mode, host, self.busy_policy) {
            (Mode::OnDemand, _, _) => Action::ReadOnDemand,
            (Mode::Batch, _, _) => Action::Batch,
            (_, HostState::Idle, _) => Action::Start,
            (_, HostState::EligibleTurn, BusyPolicy::Steer) => Action::Steer,
            (_, _, BusyPolicy::Queue) => Action::Queue,
            _ => Action::Hold,
        }
    }
}

/// One authorized target's view of one source message. Never share it across bindings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    key: MessageKey,
    state: MessageState,
    confirmed: Option<u64>,
    pending: Option<Pending>,
    // An edit can supersede a first submission before its receipt arrives.
    // Preserve only eligible revision ranges, leaving gaps for excluded versions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    superseded: Vec<RangeInclusive<u64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    deferred_withdrawal: Option<Pending>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// No change to the pending work.
    Ignore,
    /// Resolve only an authorized, previously observed message before retrying.
    NeedSnapshot,
    /// The pending notice now supersedes any earlier unsent version.
    Pending,
    /// Discard the old pending item without notifying the target.
    Cancel,
}

impl Entry {
    pub fn new(key: MessageKey) -> Self {
        Self {
            key,
            state: MessageState::default(),
            confirmed: None,
            pending: None,
            superseded: Vec::new(),
            deferred_withdrawal: None,
        }
    }

    pub fn key(&self) -> MessageKey {
        self.key
    }

    pub fn pending(&self) -> Option<&Pending> {
        self.pending.as_ref()
    }

    pub fn message(&self) -> Option<&Message> {
        self.state.message()
    }

    /// Apply only an observation already matched to this authorized subscription and
    /// message key. A filtered item retains ordering metadata but discards its contents.
    pub fn observe(&mut self, config: &Config, event: Observation) -> Decision {
        let Observation {
            key,
            position,
            received_at,
            change,
        } = event;
        if key != self.key {
            return Decision::Ignore;
        }
        let (notice, trigger) = match self.state.apply(position, change) {
            Effect::Stale | Effect::Unchanged => return Decision::Ignore,
            Effect::NeedsSnapshot if self.state.revision() == 0 => return Decision::Ignore,
            Effect::NeedsSnapshot => return Decision::NeedSnapshot,
            Effect::Deleted => return self.withdraw(Notice::Deleted, received_at, config),
            Effect::Retracted => return self.withdraw(Notice::Retracted, received_at, config),
            Effect::Created => (Notice::Created, Trigger::Create),
            Effect::Updated(changed_fields) => {
                (Notice::Updated { changed_fields }, Trigger::Update)
            }
        };
        let message = self
            .state
            .message()
            .expect("a new or edited message is live");
        let own = matches!(message.author, Author::Bot {id} if id == key.bot_id);
        if (own && config.scope.ignore_self) || !config.filter.matches(message) {
            self.state.discard_content();
            return self.withdraw(Notice::Retracted, received_at, config);
        }
        let fields = match &notice {
            Notice::Updated { changed_fields } => changed_fields.as_slice(),
            _ => &[],
        };
        let (mode, busy_policy) = config.strategy(message, trigger, fields);
        self.remember_unconfirmed();
        self.deferred_withdrawal = None;
        self.pending = Some(Pending {
            revision: self.state.revision(),
            replaces_revision: self.confirmed,
            received_at,
            notice,
            mode,
            busy_policy,
        });
        Decision::Pending
    }

    /// Recompute scheduling without inventing a Discord revision. A changed filter
    /// cannot silently consume an excluded item or turn it into a delivery.
    pub(crate) fn reschedule(&mut self, config: &Config) -> bool {
        let Some(pending) = self.pending.as_mut().or(self.deferred_withdrawal.as_mut()) else {
            return true;
        };
        let (mode, busy_policy) = if let Some(message) = self.state.message() {
            let own = matches!(message.author, Author::Bot {id} if id == self.key.bot_id);
            if (own && config.scope.ignore_self) || !config.filter.matches(message) {
                return false;
            }
            match &pending.notice {
                Notice::Created => config.strategy(message, Trigger::Create, &[]),
                Notice::Updated { changed_fields } => {
                    config.strategy(message, Trigger::Update, changed_fields)
                }
                _ => return false,
            }
        } else {
            let mode = if config.delivery.mode == Mode::OnDemand {
                Mode::OnDemand
            } else {
                Mode::Immediate
            };
            (mode, BusyPolicy::Steer)
        };
        pending.mode = mode;
        pending.busy_policy = busy_policy;
        true
    }

    fn remember_unconfirmed(&mut self) {
        if self.confirmed.is_some() {
            return;
        }
        let Some(previous) = self.pending.as_ref() else {
            return;
        };
        let revision = previous.revision;
        if let Some(last) = self.superseded.last_mut()
            && last.end().checked_add(1) == Some(revision)
        {
            *last = *last.start()..=revision;
        } else {
            self.superseded.push(revision..=revision);
        }
    }

    fn withdraw(
        &mut self,
        notice: Notice,
        received_at: DateTime<Utc>,
        config: &Config,
    ) -> Decision {
        let mode = if config.delivery.mode == Mode::OnDemand {
            Mode::OnDemand
        } else {
            Mode::Immediate
        };
        let withdrawal = Pending {
            revision: self.state.revision(),
            replaces_revision: self.confirmed,
            received_at,
            notice,
            mode,
            busy_policy: BusyPolicy::Steer,
        };
        if self.confirmed.is_some() {
            self.pending = Some(withdrawal);
            return Decision::Pending;
        }
        self.remember_unconfirmed();
        if !self.superseded.is_empty() {
            self.deferred_withdrawal = Some(withdrawal);
        }
        if self.pending.take().is_some() {
            Decision::Cancel
        } else {
            Decision::Ignore
        }
    }

    /// Acknowledge only a confirmed receipt for this binding, key, and revision.
    /// A receipt for a cancelled first delivery makes its withdrawal pending exactly once.
    /// Returns false if no work was consumed or released. A superseded receipt can
    /// establish a baseline but must leave a newer, still eligible notice pending.
    pub fn acknowledge(&mut self, revision: u64) -> bool {
        if self
            .superseded
            .iter()
            .any(|range| range.contains(&revision))
        {
            self.confirmed = Some(revision);
            self.superseded.clear();
            if let Some(mut withdrawal) = self.deferred_withdrawal.take() {
                withdrawal.replaces_revision = Some(revision);
                self.pending = Some(withdrawal);
                return true;
            }
            if let Some(current) = &mut self.pending {
                current.replaces_revision = Some(revision);
            }
            return false;
        }
        let Some(pending) = self.pending.as_ref().filter(|p| p.revision == revision) else {
            return false;
        };
        self.confirmed = match pending.notice {
            Notice::Created | Notice::Updated { .. } => Some(revision),
            Notice::Deleted | Notice::Retracted => None,
        };
        self.pending = None;
        self.superseded.clear();
        true
    }
}
