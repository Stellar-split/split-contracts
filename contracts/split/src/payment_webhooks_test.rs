//! Integration tests for payment webhooks on the split contract.
//!
//! Covers the eight acceptance scenarios:
//! 1. Webhook registration
//! 2. Event filtering
//! 3. Event delivery
//! 4. Retry / backoff
//! 5. Terminal failure
//! 6. Signature security
//! 7. Access control
//! 8. Stats

#![cfg(test)]

use soroban_sdk::{
    testutils::{Address as _, Ledger},
    Address, Bytes, BytesN, Env, String, Vec,
};

use crate::{
    payment_webhooks::{
        self, EventKind, WebhookConfig, WebhookDelivery, WebhookError, WebhookStats,
    },
    SplitContract, SplitContractClient,
};

fn setup() -> (Env, SplitContractClient<'static>, Address) {
    let env = Env::default();
    env.mock_all_auths();
    let contract_id = env.register_contract(None, SplitContract);
    let client = SplitContractClient::new(&env, &contract_id);
    let admin = Address::generate(&env);
    client.initialize(&admin);
    (env, client, admin)
}

fn sample_url(env: &Env) -> String {
    String::from_str(env, "https://example.com/webhooks/payments")
}

fn sample_secret(env: &Env) -> Bytes {
    Bytes::from_slice(env, b"test-webhook-signing-secret")
}

fn sample_events(env: &Env) -> Vec<EventKind> {
    let mut events = Vec::new(env);
    events.push_back(EventKind::PaymentCreated);
    events.push_back(EventKind::PaymentCompleted);
    events
}

// ---------------------------------------------------------------------------
// 1. Registration
// ---------------------------------------------------------------------------

#[test]
fn test_webhook_registration() {
    let (env, client, _admin) = setup();
    let owner = Address::generate(&env);

    let id = client.register_webhook(
        &owner,
        &sample_url(&env),
        &sample_secret(&env),
        &sample_events(&env),
    );

    let config = client.get_webhook(&id).expect("webhook should exist");
    assert_eq!(config.id, id);
    assert_eq!(config.owner, owner);
    assert_eq!(config.url, sample_url(&env));
    assert_eq!(config.events.len(), 2);
    assert!(config.active);

    // Registering a second webhook yields a distinct id.
    let id2 = client.register_webhook(
        &owner,
        &String::from_str(&env, "https://example.com/webhooks/other"),
        &sample_secret(&env),
        &sample_events(&env),
    );
    assert_ne!(id, id2);

    // Invalid (empty) URL is rejected.
    let bad = client.try_register_webhook(
        &owner,
        &String::from_str(&env, ""),
        &sample_secret(&env),
        &sample_events(&env),
    );
    assert_eq!(bad, Err(Ok(WebhookError::InvalidUrl)));

    // Empty event list is rejected.
    let bad_events = client.try_register_webhook(
        &owner,
        &sample_url(&env),
        &sample_secret(&env),
        &Vec::new(&env),
    );
    assert_eq!(bad_events, Err(Ok(WebhookError::NoEvents)));

    // Empty secret is rejected.
    let bad_secret = client.try_register_webhook(
        &owner,
        &sample_url(&env),
        &Bytes::new(&env),
        &sample_events(&env),
    );
    assert_eq!(bad_secret, Err(Ok(WebhookError::InvalidSecret)));
}

// ---------------------------------------------------------------------------
// 2. Event filtering
// ---------------------------------------------------------------------------

#[test]
fn test_webhook_event_filtering() {
    let (env, client, _admin) = setup();
    let owner = Address::generate(&env);

    let mut only_completed = Vec::new(&env);
    only_completed.push_back(EventKind::PaymentCompleted);

    let id = client.register_webhook(
        &owner,
        &sample_url(&env),
        &sample_secret(&env),
        &only_completed,
    );

    // A PaymentCreated event must not be queued for this webhook.
    client.emit_payment_event(&EventKind::PaymentCreated, &1u64);
    assert_eq!(client.pending_deliveries(&id).len(), 0);

    // A PaymentCompleted event must be queued.
    client.emit_payment_event(&EventKind::PaymentCompleted, &2u64);
    let pending = client.pending_deliveries(&id);
    assert_eq!(pending.len(), 1);
    assert_eq!(pending.get(0).unwrap().event_kind, EventKind::PaymentCompleted);
    assert_eq!(pending.get(0).unwrap().payment_id, 2u64);

    // Inactive webhooks receive nothing.
    client.set_webhook_active(&id, &false);
    client.emit_payment_event(&EventKind::PaymentCompleted, &3u64);
    assert_eq!(client.pending_deliveries(&id).len(), 1);
}

// ---------------------------------------------------------------------------
// 3. Delivery
// ---------------------------------------------------------------------------

#[test]
fn test_webhook_delivery() {
    let (env, client, _admin) = setup();
    let owner = Address::generate(&env);

    let id = client.register_webhook(
        &owner,
        &sample_url(&env),
        &sample_secret(&env),
        &sample_events(&env),
    );

    client.emit_payment_event(&EventKind::PaymentCreated, &42u64);
    assert_eq!(client.pending_deliveries(&id).len(), 1);

    // Successful delivery clears the queue and records the attempt.
    let delivered = client.deliver_webhook(&id, &0u32, &true);
    assert!(delivered);
    assert_eq!(client.pending_deliveries(&id).len(), 0);

    let stats = client.webhook_stats(&id);
    assert_eq!(stats.delivered, 1);
    assert_eq!(stats.failed, 0);
    assert_eq!(stats.attempts, 1);

    // Delivery payload carries a valid signature over the body.
    let last = client.last_delivery(&id).expect("delivery recorded");
    assert_eq!(last.payment_id, 42u64);
    assert_eq!(last.event_kind, EventKind::PaymentCreated);
    assert!(payment_webhooks::verify_signature(
        &env,
        &last.body,
        &last.signature,
        &sample_secret(&env),
    ));
}

// ---------------------------------------------------------------------------
// 4. Retry / backoff
// ---------------------------------------------------------------------------

#[test]
fn test_webhook_retry_backoff() {
    let (env, client, _admin) = setup();
    let owner = Address::generate(&env);

    let id = client.register_webhook(
        &owner,
        &sample_url(&env),
        &sample_secret(&env),
        &sample_events(&env),
    );

    client.emit_payment_event(&EventKind::PaymentCreated, &7u64);

    env.ledger().set_timestamp(1_000);
    let first = client.try_deliver_webhook(&id, &0u32, &false);
    assert!(first.is_ok());

    // After a failure the delivery stays queued and is scheduled for retry.
    let pending = client.pending_deliveries(&id);
    assert_eq!(pending.len(), 1);
    let delivery = pending.get(0).unwrap();
    assert_eq!(delivery.attempts, 1);
    assert!(delivery.next_attempt_at > 1_000);

    // Attempting before the backoff window elapses is rejected.
    env.ledger().set_timestamp(1_001);
    let early = client.try_deliver_webhook(&id, &0u32, &true);
    assert_eq!(early, Err(Ok(WebhookError::BackoffNotElapsed)));

    // Once the window elapses, the retry succeeds.
    env.ledger().set_timestamp(delivery.next_attempt_at);
    let retry = client.deliver_webhook(&id, &0u32, &true);
    assert!(retry);
    assert_eq!(client.pending_deliveries(&id).len(), 0);

    let stats = client.webhook_stats(&id);
    assert_eq!(stats.delivered, 1);
    assert_eq!(stats.failed, 1);
    assert_eq!(stats.attempts, 2);
}

// ---------------------------------------------------------------------------
// 5. Terminal failure
// ---------------------------------------------------------------------------

#[test]
fn test_webhook_terminal_failure() {
    let (env, client, _admin) = setup();
    let owner = Address::generate(&env);

    let id = client.register_webhook(
        &owner,
        &sample_url(&env),
        &sample_secret(&env),
        &sample_events(&env),
    );

    client.emit_payment_event(&EventKind::PaymentCompleted, &99u64);

    let max_attempts = client.webhook_max_attempts();
    let mut now = 1_000u64;

    for attempt in 0..max_attempts {
        env.ledger().set_timestamp(now);
        let res = client.try_deliver_webhook(&id, &0u32, &false);
        assert!(res.is_ok(), "attempt {attempt} should be processed");

        let pending = client.pending_deliveries(&id);
        if attempt + 1 < max_attempts {
            assert_eq!(pending.len(), 1);
            now = pending.get(0).unwrap().next_attempt_at;
        } else {
            // Final failure drops the delivery from the queue.
            assert_eq!(pending.len(), 0);
        }
    }

    let stats = client.webhook_stats(&id);
    assert_eq!(stats.delivered, 0);
    assert_eq!(stats.failed, max_attempts);
    assert_eq!(stats.dead_lettered, 1);

    // No further delivery attempts are possible for a dead-lettered event.
    env.ledger().set_timestamp(now + 100_000);
    let after = client.try_deliver_webhook(&id, &0u32, &true);
    assert_eq!(after, Err(Ok(WebhookError::NoPendingDelivery)));
}

// ---------------------------------------------------------------------------
// 6. Signature security
// ---------------------------------------------------------------------------

#[test]
fn test_webhook_signature_security() {
    let (env, client, _admin) = setup();
    let owner = Address::generate(&env);
    let secret = sample_secret(&env);

    let id = client.register_webhook(
        &owner,
        &sample_url(&env),
        &sample_secret(&env),
        &sample_events(&env),
    );

    client.emit_payment_event(&EventKind::PaymentCreated, &5u64);
    client.deliver_webhook(&id, &0u32, &true);

    let delivery = client.last_delivery(&id).expect("delivery recorded");

    // Correct secret verifies.
    assert!(payment_webhooks::verify_signature(
        &env,
        &delivery.body,
        &delivery.signature,
        &secret,
    ));

    // Wrong secret fails.
    let wrong_secret = Bytes::from_slice(&env, b"not-the-right-secret");
    assert!(!payment_webhooks::verify_signature(
        &env,
        &delivery.body,
        &delivery.signature,
        &wrong_secret,
    ));

    // Tampered body fails.
    let mut tampered = delivery.body.clone();
    tampered.push_back(0x21);
    assert!(!payment_webhooks::verify_signature(
        &env,
        &tampered,
        &delivery.signature,
        &secret,
    ));

    // Tampered signature fails.
    let mut bad_sig: BytesN<32> = delivery.signature.clone();
    let mut bytes = bad_sig.to_array();
    bytes[0] ^= 0xff;
    bad_sig = BytesN::from_array(&env, &bytes);
    assert!(!payment_webhooks::verify_signature(
        &env,
        &delivery.body,
        &bad_sig,
        &secret,
    ));

    // Replay protection: a delivery id cannot be delivered twice.
    let replay = client.try_deliver_webhook(&id, &0u32, &true);
    assert_eq!(replay, Err(Ok(WebhookError::NoPendingDelivery)));
}

// ---------------------------------------------------------------------------
// 7. Access control
// ---------------------------------------------------------------------------

#[test]
fn test_webhook_access_control() {
    let (env, client, _admin) = setup();
    let owner = Address::generate(&env);
    let stranger = Address::generate(&env);

    let id = client.register_webhook(
        &owner,
        &sample_url(&env),
        &sample_secret(&env),
        &sample_events(&env),
    );

    // Non-owners cannot read or mutate a webhook.
    let read = client.try_get_webhook_as(&stranger, &id);
    assert_eq!(read, Err(Ok(WebhookError::Unauthorized)));

    let update = client.try_update_webhook(
        &stranger,
        &id,
        &String::from_str(&env, "https://evil.example.com/hook"),
    );
    assert_eq!(update, Err(Ok(WebhookError::Unauthorized)));

    let deactivate = client.try_set_webhook_active(&stranger, &id, &false);
    assert_eq!(deactivate, Err(Ok(WebhookError::Unauthorized)));

    let remove = client.try_remove_webhook(&stranger, &id);
    assert_eq!(remove, Err(Ok(WebhookError::Unauthorized)));

    // The owner can perform the same operations.
    let updated = client.update_webhook(
        &owner,
        &id,
        &String::from_str(&env, "https://example.com/webhooks/v2"),
    );
    assert!(updated);
    assert_eq!(
        client.get_webhook(&id).unwrap().url,
        String::from_str(&env, "https://example.com/webhooks/v2")
    );

    assert!(client.set_webhook_active(&owner, &id, &false));
    assert!(!client.get_webhook(&id).unwrap().active);

    assert!(client.remove_webhook(&owner, &id));
    assert!(client.get_webhook(&id).is_none());

    // Unknown webhook ids are reported as not found.
    let missing = client.try_get_webhook_as(&owner, &9_999u64);
    assert_eq!(missing, Err(Ok(WebhookError::NotFound)));
}

// ---------------------------------------------------------------------------
// 8. Stats
// ---------------------------------------------------------------------------

#[test]
fn test_webhook_stats() {
    let (env, client, _admin) = setup();
    let owner = Address::generate(&env);

    let id = client.register_webhook(
        &owner,
        &sample_url(&env),
        &sample_secret(&env),
        &sample_events(&env),
    );

    let initial = client.webhook_stats(&id);
    assert_eq!(initial, WebhookStats::default());

    // Two events queued.
    client.emit_payment_event(&EventKind::PaymentCreated, &1u64);
    client.emit_payment_event(&EventKind::PaymentCompleted, &2u64);
    assert_eq!(client.webhook_stats(&id).queued, 2);

    // One succeeds, one fails once then succeeds.
    env.ledger().set_timestamp(1_000);
    client.deliver_webhook(&id, &0u32, &true);

    client.try_deliver_webhook(&id, &1u32, &false);
    let pending = client.pending_deliveries(&id);
    assert_eq!(pending.len(), 1);
    env.ledger().set_timestamp(pending.get(0).unwrap().next_attempt_at);
    client.deliver_webhook(&id, &1u32, &true);

    let stats = client.webhook_stats(&id);
    assert_eq!(stats.queued, 0);
    assert_eq!(stats.delivered, 2);
    assert_eq!(stats.failed, 1);
    assert_eq!(stats.attempts, 3);
    assert_eq!(stats.dead_lettered, 0);

    // Stats are isolated per webhook.
    let other = client.register_webhook(
        &owner,
        &String::from_str(&env, "https://example.com/webhooks/other"),
        &sample_secret(&env),
        &sample_events(&env),
    );
    assert_eq!(client.webhook_stats(&other), WebhookStats::default());
}