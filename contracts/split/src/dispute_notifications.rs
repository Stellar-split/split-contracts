//! Issue #1262: dispute event notifications with preferences and delivery tracking.

use soroban_sdk::{contracttype, Env, String, Vec};

pub const MAX_NOTIFICATIONS: u32 = 128;

#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DisputeNotificationEvent {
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
    /// Bit mask of enabled events; bit 0 enables all events by default.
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
}

fn event_bit(event: DisputeNotificationEvent) -> u32 {
    match event {
        DisputeNotificationEvent::Opened => 1 << 0,
        DisputeNotificationEvent::EvidenceSubmitted => 1 << 1,
        DisputeNotificationEvent::DecisionMade => 1 << 2,
        DisputeNotificationEvent::Resolved => 1 << 3,
        DisputeNotificationEvent::RecoveryRequired => 1 << 4,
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
}

impl NotificationQueue {
    pub fn new(env: &Env) -> Self {
        Self {
            next_id: 1,
            records: Vec::new(env),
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
}
