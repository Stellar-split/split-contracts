//! Issue #1287: contract interconnection protocol (first slice).
//!
//! Types and bookkeeping for contracts that talk to each other. The actual
//! cross-contract invocation stays with the caller; this module defines the
//! shared shapes. `shard_messaging.rs` already provides per-channel
//! sequencing for shards; this layer is contract-to-contract:
//!
//! - **Contract discovery**: [`Directory`] maps a service name (hashed to 32
//!   bytes by the caller) to a contract id, with a protocol version.
//! - **Communication protocol**: [`Envelope`] is the message header (sender,
//!   recipient, nonce, [`MessageKind`], protocol version) and
//!   [`Envelope::check`] validates it against the directory.
//! - **Message passing**: [`Inbox`] accepts each (sender, nonce) once, which
//!   gives idempotent delivery and rejects replays.
//! - **Error handling**: [`ProtocolError`] enumerates every rejection.
//!
//! It is not yet wired into any contract entry point.
#![allow(dead_code)]

/// Current protocol version.
pub const PROTOCOL_VERSION: u16 = 1;
/// Maximum registered services.
pub const DIRECTORY_CAPACITY: usize = 16;
/// Maximum (sender, nonce) pairs remembered by an inbox.
pub const INBOX_CAPACITY: usize = 32;

/// Kind of message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageKind {
    /// Ask the recipient to do something and reply.
    Request,
    /// Answer to an earlier request.
    Response,
    /// One-way notification.
    Notify,
}

/// Why a message or registration was rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProtocolError {
    /// Directory has no free slot.
    DirectoryFull,
    /// Service name already registered.
    AlreadyRegistered,
    /// Service name not found.
    UnknownService,
    /// Sender is not a registered contract.
    UnknownSender,
    /// Protocol version is not supported.
    UnsupportedVersion,
    /// A message with this sender and nonce was already accepted.
    Replay,
    /// Sender and recipient are the same contract.
    SelfMessage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Service {
    name_hash: [u8; 32],
    contract: [u8; 32],
    version: u16,
}

/// Registry of known contracts.
#[derive(Clone, Copy, Debug)]
pub struct Directory {
    services: [Option<Service>; DIRECTORY_CAPACITY],
}

impl Default for Directory {
    fn default() -> Self {
        Self::new()
    }
}

impl Directory {
    /// Creates an empty directory.
    pub const fn new() -> Self {
        Self { services: [None; DIRECTORY_CAPACITY] }
    }

    /// Registers `contract` under `name_hash`.
    pub fn register(&mut self, name_hash: [u8; 32], contract: [u8; 32], version: u16) -> Result<(), ProtocolError> {
        if self.services.iter().flatten().any(|s| s.name_hash == name_hash) {
            return Err(ProtocolError::AlreadyRegistered);
        }
        let slot = self.services.iter().position(|s| s.is_none()).ok_or(ProtocolError::DirectoryFull)?;
        self.services[slot] = Some(Service { name_hash, contract, version });
        Ok(())
    }

    /// Contract id registered for `name_hash`.
    pub fn lookup(&self, name_hash: &[u8; 32]) -> Result<[u8; 32], ProtocolError> {
        self.services
            .iter()
            .flatten()
            .find(|s| s.name_hash == *name_hash)
            .map(|s| s.contract)
            .ok_or(ProtocolError::UnknownService)
    }

    /// Protocol version a registered contract speaks.
    pub fn version_of(&self, contract: &[u8; 32]) -> Option<u16> {
        self.services.iter().flatten().find(|s| s.contract == *contract).map(|s| s.version)
    }
}

/// Header of a contract-to-contract message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Envelope {
    /// Sending contract.
    pub sender: [u8; 32],
    /// Receiving contract.
    pub recipient: [u8; 32],
    /// Sender-chosen value, unique per sender.
    pub nonce: u64,
    /// Message kind.
    pub kind: MessageKind,
    /// Protocol version the sender used.
    pub version: u16,
}

impl Envelope {
    /// Validates the header against `directory`.
    pub fn check(&self, directory: &Directory) -> Result<(), ProtocolError> {
        if self.sender == self.recipient {
            return Err(ProtocolError::SelfMessage);
        }
        if self.version != PROTOCOL_VERSION {
            return Err(ProtocolError::UnsupportedVersion);
        }
        if directory.version_of(&self.sender).is_none() {
            return Err(ProtocolError::UnknownSender);
        }
        Ok(())
    }
}

/// Remembers recently accepted messages so each is processed once.
#[derive(Clone, Copy, Debug)]
pub struct Inbox {
    seen: [Option<([u8; 32], u64)>; INBOX_CAPACITY],
    next: usize,
}

impl Default for Inbox {
    fn default() -> Self {
        Self::new()
    }
}

impl Inbox {
    /// Creates an empty inbox.
    pub const fn new() -> Self {
        Self { seen: [None; INBOX_CAPACITY], next: 0 }
    }

    /// Accepts `envelope` once. When the inbox is full, the oldest remembered
    /// message is forgotten, so replay protection covers the most recent
    /// [`INBOX_CAPACITY`] messages.
    pub fn accept(&mut self, envelope: &Envelope, directory: &Directory) -> Result<(), ProtocolError> {
        envelope.check(directory)?;
        let key = (envelope.sender, envelope.nonce);
        if self.seen.iter().flatten().any(|k| *k == key) {
            return Err(ProtocolError::Replay);
        }
        self.seen[self.next] = Some(key);
        self.next = (self.next + 1) % INBOX_CAPACITY;
        Ok(())
    }
}
