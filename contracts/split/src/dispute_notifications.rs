//! Issue #1262 / #1349: dispute event notifications with preferences,
//! detection, dispatch, live status updates, retries and escalation.

use soroban_sdk::{contracttype, Env, String, Vec};

pub const MAX_NOTIFICATIONS: u32 = 128;
/// Default delivery attempts before a failed notification is escalated.
pub const DEFAULT_MAX_DELIVERY_ATTEMPTS: u32 = 3;

#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DisputeNotificationEvent {
    Opened,
    EvidenceSubmitted,
    DecisionMade,
    Resolved,
    RecoveryRequired,
    Escalated,
}

#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DisputeStage {
    Opened,
    EvidenceSubmitted,
    DecisionMade,
    Resolved,
    RecoveryRequired,
}

#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NotificationChannel {
    Email,
    Webhook,
}

#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeliveryStatus {
    Pending,
    Delivered,
    Failed,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NotificationPreferences {
    pub enabled: bool,
    pub email: bool,
    pub webhook: bool,
    /// Bit mask of enabled events; all bits set enables all events by default.
    pub event_mask: u32,
}

impl Default for NotificationPreferences {
    fn default() -> Self {
        Self {
            enabled: true,
            email: true,
            webhook: true,
            event_mask: u32::MAX,
        }
    }
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DisputeNotification {
    pub id: u64,
    pub dispute_id: u64,
    pub event: DisputeNotificationEvent,
    pub channel: NotificationChannel,
    pub destination: String,
    pub status: DeliveryStatus,
    pub created_at: u64,
    /// Number of delivery attempts made so far.
    pub attempts: u32,
    /// Timestamp of the most recent delivery attempt (0 before first attempt).
    pub last_attempt_at: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EscalationPolicy {
    pub max_attempts: u32,
}

impl Default for EscalationPolicy {
    fn default() -> Self {
        Self {
            max_attempts: DEFAULT_MAX_DELIVERY_ATTEMPTS,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DispatchReport {
    pub attempted: u32,
    pub delivered: u32,
    pub failed: u32,
    pub escalated: u32,
}

fn event_bit(event: DisputeNotificationEvent) -> u32 {
    match event {
        DisputeNotificationEvent::Opened => 1 << 0,
        DisputeNotificationEvent::EvidenceSubmitted => 1 << 1,
        DisputeNotificationEvent::DecisionMade => 1 << 2,
        DisputeNotificationEvent::Resolved => 1 << 3,
        DisputeNotificationEvent::RecoveryRequired => 1 << 4,
        DisputeNotificationEvent::Escalated => 1 << 5,
    }
}

/// Detect the notification event implied by a dispute stage transition.
/// Returning `None` means the stage did not change so nothing is emitted.
pub fn detect_event(
    previous: DisputeStage,
    current: DisputeStage,
) -> Option<DisputeNotificationEvent> {
    if previous == current {
        return None;
    }
    Some(match current {
        DisputeStage::Opened => DisputeNotificationEvent::Opened,
        DisputeStage::EvidenceSubmitted => DisputeNotificationEvent::EvidenceSubmitted,
        DisputeStage::DecisionMade => DisputeNotificationEvent::DecisionMade,
        DisputeStage::Resolved => DisputeNotificationEvent::Resolved,
        DisputeStage::RecoveryRequired => DisputeNotificationEvent::RecoveryRequired,
    })
}

/// Detect the most urgent notification event from raw dispute update flags.
/// Recovery outranks resolution, which outranks a decision, which outranks new
/// evidence. Returns `None` when nothing changed.
pub fn detect_event_from_update(
    previous_evidence_count: u32,
    current_evidence_count: u32,
    decision_made: bool,
    resolved: bool,
    recovery_required: bool,
) -> Option<DisputeNotificationEvent> {
    if recovery_required {
        Some(DisputeNotificationEvent::RecoveryRequired)
    } else if resolved {
        Some(DisputeNotificationEvent::Resolved)
    } else if decision_made {
        Some(DisputeNotificationEvent::DecisionMade)
    } else if current_evidence_count > previous_evidence_count {
        Some(DisputeNotificationEvent::EvidenceSubmitted)
    } else {
        None
    }
}

/// Check preferences before creating a notification.
pub fn should_notify(
    preferences: &NotificationPreferences,
    event: DisputeNotificationEvent,
    channel: NotificationChannel,
) -> bool {
    preferences.enabled
        && preferences.event_mask & event_bit(event) != 0
        && match channel {
            NotificationChannel::Email => preferences.email,
            NotificationChannel::Webhook => preferences.webhook,
        }
}

#[derive(Clone, Debug)]
pub struct NotificationQueue {
    next_id: u64,
    records: Vec<DisputeNotification>,
    escalation_policy: EscalationPolicy,
}

impl NotificationQueue {
    pub fn new(env: &Env) -> Self {
        Self {
            next_id: 1,
            records: Vec::new(env),
            escalation_policy: EscalationPolicy::default(),
        }
    }

    pub fn with_escalation_policy(env: &Env, escalation_policy: EscalationPolicy) -> Self {
        Self {
            next_id: 1,
            records: Vec::new(env),
            escalation_policy,
        }
    }

    /// Enqueue a notification, returning `None` when preferences or capacity
    /// reject it. Duplicate `(dispute, event, channel, destination)` entries
    /// are ignored while a previous delivery is still pending.
    pub fn enqueue(
        &mut self,
        env: &Env,
        dispute_id: u64,
        event: DisputeNotificationEvent,
        channel: NotificationChannel,
        destination: String,
        preferences: &NotificationPreferences,
    ) -> Option<u64> {
        if !should_notify(preferences, event, channel) || self.records.len() >= MAX_NOTIFICATIONS {
            return None;
        }
        for record in self.records.iter() {
            if record.dispute_id == dispute_id
                && record.event == event
                && record.channel == channel
                && record.destination == destination
                && record.status == DeliveryStatus::Pending
            {
                return None;
            }
        }
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        self.records.push_back(DisputeNotification {
            id,
            dispute_id,
            event,
            channel,
            destination,
            status: DeliveryStatus::Pending,
            created_at: env.ledger().timestamp(),
            attempts: 0,
            last_attempt_at: 0,
        });
        Some(id)
    }

    pub fn acknowledge(&mut self, id: u64, delivered: bool) -> bool {
        for index in 0..self.records.len() {
            let mut record = self.records.get(index).unwrap();
            if record.id == id {
                if record.status != DeliveryStatus::Pending {
                    return false;
                }
                record.status = if delivered {
                    DeliveryStatus::Delivered
                } else {
                    DeliveryStatus::Failed
                };
                self.records.set(index, record);
                return true;
            }
        }
        false
    }

    /// Explicitly update the delivery status of a pending notification.
    pub fn update_status(&mut self, id: u64, status: DeliveryStatus) -> bool {
        for index in 0..self.records.len() {
            let mut record = self.records.get(index).unwrap();
            if record.id != id {
                continue;
            }
            if record.status != DeliveryStatus::Pending {
                return false;
            }
            record.status = status;
            self.records.set(index, record);
            return true;
        }
        false
    }

    /// Enqueue an escalation notification for a dispute, bypassing event
    /// preferences (escalations must always reach a destination). Returns
    /// `None` only when the queue is full.
    pub fn escalate(
        &mut self,
        _env: &Env,
        dispute_id: u64,
        channel: NotificationChannel,
        destination: String,
        now: u64,
    ) -> Option<u64> {
        if self.records.len() >= MAX_NOTIFICATIONS {
            return None;
        }
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        self.records.push_back(DisputeNotification {
            id,
            dispute_id,
            event: DisputeNotificationEvent::Escalated,
            channel,
            destination,
            status: DeliveryStatus::Pending,
            created_at: now,
            attempts: 0,
            last_attempt_at: 0,
        });
        Some(id)
    }

    /// Dispatch up to `max_items` pending notifications using `deliver`.
    ///
    /// A successful delivery marks the notification `Delivered`. Failed
    /// deliveries increment the attempt counter and stay `Pending` until the
    /// escalation policy's `max_attempts` is reached, at which point the record
    /// becomes `Failed` and an `Escalated` notification is appended to the
    /// queue. Records created during the call are not dispatched in the same
    /// pass.
    pub fn dispatch_pending<F>(
        &mut self,
        env: &Env,
        now: u64,
        max_items: u32,
        mut deliver: F,
    ) -> DispatchReport
    where
        F: FnMut(&DisputeNotification) -> bool,
    {
        let mut report = DispatchReport::default();
        let initial_len = self.records.len();
        let max_attempts = if self.escalation_policy.max_attempts == 0 {
            1
        } else {
            self.escalation_policy.max_attempts
        };
        let mut index: u32 = 0;
        while index < initial_len && report.attempted < max_items {
            let mut record = self.records.get(index).unwrap();
            if record.status == DeliveryStatus::Pending
                && record.event != DisputeNotificationEvent::Escalated
            {
                let delivered = deliver(&record);
                record.attempts = record.attempts.saturating_add(1);
                record.last_attempt_at = now;
                report.attempted = report.attempted.saturating_add(1);
                if delivered {
                    record.status = DeliveryStatus::Delivered;
                    report.delivered = report.delivered.saturating_add(1);
                    self.records.set(index, record);
                } else {
                    report.failed = report.failed.saturating_add(1);
                    if record.attempts >= max_attempts {
                        record.status = DeliveryStatus::Failed;
                        let dispute_id = record.dispute_id;
                        let channel = record.channel;
                        let destination = record.destination.clone();
                        self.records.set(index, record);
                        if self.records.len() < MAX_NOTIFICATIONS {
                            let id = self.next_id;
                            self.next_id = self.next_id.saturating_add(1);
                            self.records.push_back(DisputeNotification {
                                id,
                                dispute_id,
                                event: DisputeNotificationEvent::Escalated,
                                channel,
                                destination,
                                status: DeliveryStatus::Pending,
                                created_at: now,
                                attempts: 0,
                                last_attempt_at: 0,
                            });
                            report.escalated = report.escalated.saturating_add(1);
                        }
                    } else {
                        // Keep Pending so the next dispatch pass retries it.
                        self.records.set(index, record);
                    }
                }
            }
            index = index.saturating_add(1);
        }
        let _ = env;
        report
    }

    pub fn get(&self, id: u64) -> Option<DisputeNotification> {
        self.records.iter().find(|record| record.id == id)
    }

    pub fn list(&self, env: &Env, dispute_id: u64) -> Vec<DisputeNotification> {
        let mut result = Vec::new(env);
        for record in self.records.iter() {
            if record.dispute_id == dispute_id {
                result.push_back(record);
            }
        }
        result
    }

    /// List pending notifications, optionally filtered by dispute.
    pub fn pending(&self, env: &Env, dispute_id: Option<u64>) -> Vec<DisputeNotification> {
        let mut result = Vec::new(env);
        for record in self.records.iter() {
            if record.status == DeliveryStatus::Pending
                && dispute_id.map(|id| record.dispute_id == id).unwrap_or(true)
            {
                result.push_back(record);
            }
        }
        result
    }

    pub fn len(&self) -> u32 {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dest(env: &Env, value: &str) -> String {
        String::from_str(env, value)
    }

    fn enqueue_sample(
        env: &Env,
        queue: &mut NotificationQueue,
        event: DisputeNotificationEvent,
    ) -> Option<u64> {
        queue.enqueue(
            env,
            1,
            event,
            NotificationChannel::Email,
            dest(env, "ops@example.com"),
            &NotificationPreferences::default(),
        )
    }

    #[test]
    fn should_notify_respects_preferences_and_channels() {
        let prefs = NotificationPreferences::default();
        assert!(should_notify(
            &prefs,
            DisputeNotificationEvent::Opened,
            NotificationChannel::Email
        ));
        assert!(should_notify(
            &prefs,
            DisputeNotificationEvent::Escalated,
            NotificationChannel::Webhook
        ));

        let disabled = NotificationPreferences {
            enabled: false,
            ..NotificationPreferences::default()
        };
        assert!(!should_notify(
            &disabled,
            DisputeNotificationEvent::Opened,
            NotificationChannel::Email
        ));

        let webhook_only = NotificationPreferences {
            email: false,
            event_mask: 1 << 0,
            ..NotificationPreferences::default()
        };
        assert!(!should_notify(
            &webhook_only,
            DisputeNotificationEvent::Opened,
            NotificationChannel::Email
        ));
        assert!(should_notify(
            &webhook_only,
            DisputeNotificationEvent::Opened,
            NotificationChannel::Webhook
        ));
        assert!(!should_notify(
            &webhook_only,
            DisputeNotificationEvent::Resolved,
            NotificationChannel::Webhook
        ));
    }

    #[test]
    fn enqueue_creates_notification_and_deduplicates_pending() {
        let env = Env::default();
        let mut queue = NotificationQueue::new(&env);
        let first = enqueue_sample(&env, &mut queue, DisputeNotificationEvent::Opened).unwrap();
        let duplicate = enqueue_sample(&env, &mut queue, DisputeNotificationEvent::Opened);
        assert_eq!(duplicate, None);
        assert_eq!(queue.len(), 1);

        let record = queue.get(first).unwrap();
        assert_eq!(record.dispute_id, 1);
        assert_eq!(record.status, DeliveryStatus::Pending);
        assert_eq!(record.attempts, 0);
    }

    #[test]
    fn enqueue_rejects_disabled_events() {
        let env = Env::default();
        let mut queue = NotificationQueue::new(&env);
        let prefs = NotificationPreferences {
            event_mask: 1 << 0,
            ..NotificationPreferences::default()
        };
        assert!(queue
            .enqueue(
                &env,
                2,
                DisputeNotificationEvent::DecisionMade,
                NotificationChannel::Email,
                dest(&env, "a@b.c"),
                &prefs,
            )
            .is_none());
        assert!(queue.is_empty());
        assert!(queue
            .enqueue(
                &env,
                2,
                DisputeNotificationEvent::Opened,
                NotificationChannel::Email,
                dest(&env, "a@b.c"),
                &prefs,
            )
            .is_some());
    }

    #[test]
    fn detect_event_identifies_state_transitions() {
        assert_eq!(
            detect_event(DisputeStage::Opened, DisputeStage::Opened),
            None
        );
        assert_eq!(
            detect_event(DisputeStage::Opened, DisputeStage::EvidenceSubmitted),
            Some(DisputeNotificationEvent::EvidenceSubmitted)
        );
        assert_eq!(
            detect_event(DisputeStage::EvidenceSubmitted, DisputeStage::DecisionMade),
            Some(DisputeNotificationEvent::DecisionMade)
        );
        assert_eq!(
            detect_event(DisputeStage::DecisionMade, DisputeStage::Resolved),
            Some(DisputeNotificationEvent::Resolved)
        );
        assert_eq!(
            detect_event(DisputeStage::Resolved, DisputeStage::RecoveryRequired),
            Some(DisputeNotificationEvent::RecoveryRequired)
        );
    }

    #[test]
    fn detect_event_from_update_prioritizes_most_urgent_event() {
        assert_eq!(
            detect_event_from_update(0, 0, false, false, false),
            None
        );
        assert_eq!(
            detect_event_from_update(1, 2, false, false, false),
            Some(DisputeNotificationEvent::EvidenceSubmitted)
        );
        assert_eq!(
            detect_event_from_update(1, 2, true, false, false),
            Some(DisputeNotificationEvent::DecisionMade)
        );
        assert_eq!(
            detect_event_from_update(1, 2, true, true, false),
            Some(DisputeNotificationEvent::Resolved)
        );
        assert_eq!(
            detect_event_from_update(1, 2, true, true, true),
            Some(DisputeNotificationEvent::RecoveryRequired)
        );
    }

    #[test]
    fn dispatch_pending_delivers_and_updates_status() {
        let env = Env::default();
        let mut queue = NotificationQueue::new(&env);
        let first = enqueue_sample(&env, &mut queue, DisputeNotificationEvent::Opened).unwrap();
        let second =
            enqueue_sample(&env, &mut queue, DisputeNotificationEvent::EvidenceSubmitted).unwrap();
        assert_eq!(queue.pending(&env, Some(1)).len(), 2);

        let report = queue.dispatch_pending(&env, 500, 10, |_| true);
        assert_eq!(report.attempted, 2);
        assert_eq!(report.delivered, 2);
        assert_eq!(report.failed, 0);
        assert_eq!(report.escalated, 0);

        let first_record = queue.get(first).unwrap();
        assert_eq!(first_record.status, DeliveryStatus::Delivered);
        assert_eq!(first_record.attempts, 1);
        assert_eq!(first_record.last_attempt_at, 500);
        assert_eq!(queue.get(second).unwrap().status, DeliveryStatus::Delivered);
        assert!(queue.pending(&env, None).is_empty());
        assert_eq!(queue.list(&env, 1).len(), 2);
    }

    #[test]
    fn dispatch_retries_failed_deliveries_and_escalates_after_max_attempts() {
        let env = Env::default();
        let mut queue = NotificationQueue::with_escalation_policy(
            &env,
            EscalationPolicy { max_attempts: 2 },
        );
        let id = enqueue_sample(&env, &mut queue, DisputeNotificationEvent::Opened).unwrap();

        let first = queue.dispatch_pending(&env, 100, 10, |_| false);
        assert_eq!(first.attempted, 1);
        assert_eq!(first.failed, 1);
        assert_eq!(first.escalated, 0);
        let record = queue.get(id).unwrap();
        assert_eq!(record.status, DeliveryStatus::Pending);
        assert_eq!(record.attempts, 1);

        let second = queue.dispatch_pending(&env, 200, 10, |_| false);
        assert_eq!(second.failed, 1);
        assert_eq!(second.escalated, 1);
        let failed = queue.get(id).unwrap();
        assert_eq!(failed.status, DeliveryStatus::Failed);
        assert_eq!(failed.attempts, 2);

        let list = queue.list(&env, 1);
        assert_eq!(list.len(), 2);
        let escalation = list.get(1).unwrap();
        assert_eq!(escalation.event, DisputeNotificationEvent::Escalated);
        assert_eq!(escalation.status, DeliveryStatus::Pending);
        assert_eq!(escalation.created_at, 200);
    }

    #[test]
    fn update_status_and_escalate_guard_terminal_records() {
        let env = Env::default();
        let mut queue = NotificationQueue::new(&env);
        let id = enqueue_sample(&env, &mut queue, DisputeNotificationEvent::Resolved).unwrap();

        assert!(queue.update_status(id, DeliveryStatus::Delivered));
        assert!(!queue.update_status(id, DeliveryStatus::Failed));
        assert!(!queue.acknowledge(id, true));

        let escalation = queue
            .escalate(
                &env,
                1,
                NotificationChannel::Webhook,
                dest(&env, "https://hooks.example/escalate"),
                999,
            )
            .unwrap();
        let record = queue.get(escalation).unwrap();
        assert_eq!(record.event, DisputeNotificationEvent::Escalated);
        assert_eq!(record.channel, NotificationChannel::Webhook);
        assert_eq!(record.created_at, 999);
        assert_eq!(queue.pending(&env, Some(1)).len(), 1);
        assert_eq!(queue.pending(&env, Some(2)).len(), 0);
    }
}
