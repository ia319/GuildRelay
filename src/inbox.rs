//! Per-recipient decisions. No transport, timeouts, or host calls happen here.

use crate::config::{BusyPolicy, Config, Mode, Trigger};
use crate::message::{Author, Effect, Field, Message, MessageKey, MessageState, Observation};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cancelled: Option<Cancelled>,
}

// A stop at the local queue cannot prove that the host did not receive a copy.
// Keep only the revision and a bodyless notice until a matching receipt arrives.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Cancelled {
    revision: u64,
    withdrawal: Pending,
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
            cancelled: None,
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
        self.cancelled = None;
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
        if let Some(original) = self.pending.take() {
            self.cancelled = Some(Cancelled {
                revision: original.revision,
                withdrawal,
            });
            return Decision::Cancel;
        }
        if let Some(cancelled) = &mut self.cancelled {
            // A later deletion supersedes an unconfirmed filter retraction.
            cancelled.withdrawal = withdrawal;
        }
        Decision::Ignore
    }

    /// Acknowledge only a confirmed receipt for this binding, key, and revision.
    /// A receipt for a cancelled first delivery makes its withdrawal pending exactly once.
    /// Other stale receipts cannot consume newer work.
    pub fn acknowledge(&mut self, revision: u64) -> bool {
        if let Some(mut cancelled) = self.cancelled.take_if(|c| c.revision == revision) {
            self.confirmed = Some(revision);
            cancelled.withdrawal.replaces_revision = Some(revision);
            self.pending = Some(cancelled.withdrawal);
            return true;
        }
        let Some(pending) = self.pending.as_ref().filter(|p| p.revision == revision) else {
            return false;
        };
        self.confirmed = match pending.notice {
            Notice::Created | Notice::Updated { .. } => Some(revision),
            Notice::Deleted | Notice::Retracted => None,
        };
        self.pending = None;
        true
    }
}
