//! Issue #1289: contract ecosystem integration helpers (first slice).
//!
//! Heap-free bookkeeping for describing which standards a contract supports
//! and checking compatibility with other protocols:
//!
//! - **Standard compliance**: [`Capabilities`] is a bit set of standard
//!   interfaces (token, SEP-41-style transfers, pausable, upgradeable, ...)
//!   and [`check_compliance`] reports which required interfaces are missing.
//! - **Interoperability**: [`is_compatible`] compares a protocol's declared
//!   version against the range an integration supports.
//! - **Protocol integration / registry support**: [`EcosystemRegistry`] lists
//!   the protocols a deployment integrates with, keyed by a 32-byte id the
//!   caller derives (for example a hash of the protocol name).
//!
//! It is not yet wired into any contract entry point.
#![allow(dead_code)]

/// Maximum protocols in a registry.
pub const REGISTRY_CAPACITY: usize = 16;

/// Bit flags for standard interfaces.
pub mod standard {
    /// Fungible token interface (transfer, balance, allowance).
    pub const TOKEN: u32 = 1 << 0;
    /// Contract can be paused and resumed.
    pub const PAUSABLE: u32 = 1 << 1;
    /// Contract supports admin-controlled upgrades.
    pub const UPGRADEABLE: u32 = 1 << 2;
    /// Contract emits the standard event set.
    pub const EVENTS: u32 = 1 << 3;
    /// Contract exposes role-based access control.
    pub const ACCESS_CONTROL: u32 = 1 << 4;
    /// Contract can receive payments from other contracts.
    pub const PAYMENT_RECEIVER: u32 = 1 << 5;
}

/// A set of supported standard interfaces.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Capabilities(pub u32);

impl Capabilities {
    /// `true` if every bit of `required` is set.
    pub fn supports(&self, required: u32) -> bool {
        self.0 & required == required
    }

    /// Bits of `required` that are not set.
    pub fn missing(&self, required: u32) -> u32 {
        required & !self.0
    }
}

/// Result of a compliance check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ComplianceReport {
    /// Required interfaces that are not supported.
    pub missing: u32,
    /// `true` when nothing required is missing.
    pub compliant: bool,
}

/// Checks `declared` capabilities against `required` ones.
pub fn check_compliance(declared: Capabilities, required: u32) -> ComplianceReport {
    let missing = declared.missing(required);
    ComplianceReport { missing, compliant: missing == 0 }
}

/// A `major.minor` protocol version.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    /// Incompatible changes bump the major version.
    pub major: u16,
    /// Backwards-compatible additions bump the minor version.
    pub minor: u16,
}

/// `true` when `actual` is usable by an integration written for `min..=max`:
/// the major versions must match and the minor must lie in the range.
pub fn is_compatible(actual: Version, min: Version, max: Version) -> bool {
    actual.major == min.major && actual.major == max.major && actual >= min && actual <= max
}

/// Errors returned by registry operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegistryError {
    /// The registry has no free slot.
    Full,
    /// The protocol id is already registered.
    AlreadyRegistered,
    /// The protocol id is not registered.
    Unknown,
}

/// A registered protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProtocolEntry {
    /// Protocol identifier.
    pub id: [u8; 32],
    /// Declared version.
    pub version: Version,
    /// Declared capabilities.
    pub capabilities: Capabilities,
    /// `false` once disabled.
    pub enabled: bool,
}

/// Registry of integrated protocols.
#[derive(Clone, Copy, Debug)]
pub struct EcosystemRegistry {
    entries: [Option<ProtocolEntry>; REGISTRY_CAPACITY],
}

impl Default for EcosystemRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl EcosystemRegistry {
    /// Creates an empty registry.
    pub const fn new() -> Self {
        Self { entries: [None; REGISTRY_CAPACITY] }
    }

    /// Registers a protocol (enabled).
    pub fn register(&mut self, id: [u8; 32], version: Version, capabilities: Capabilities) -> Result<(), RegistryError> {
        if self.entries.iter().flatten().any(|e| e.id == id) {
            return Err(RegistryError::AlreadyRegistered);
        }
        let slot = self.entries.iter().position(|e| e.is_none()).ok_or(RegistryError::Full)?;
        self.entries[slot] = Some(ProtocolEntry { id, version, capabilities, enabled: true });
        Ok(())
    }

    /// Looks up a protocol.
    pub fn get(&self, id: &[u8; 32]) -> Option<ProtocolEntry> {
        self.entries.iter().flatten().find(|e| e.id == *id).copied()
    }

    /// Enables or disables a protocol.
    pub fn set_enabled(&mut self, id: &[u8; 32], enabled: bool) -> Result<(), RegistryError> {
        let entry = self.entries.iter_mut().flatten().find(|e| e.id == *id).ok_or(RegistryError::Unknown)?;
        entry.enabled = enabled;
        Ok(())
    }

    /// `true` when `id` is enabled and meets `required` and the version range.
    pub fn is_usable(&self, id: &[u8; 32], required: u32, min: Version, max: Version) -> bool {
        match self.get(id) {
            Some(e) => e.enabled && e.capabilities.supports(required) && is_compatible(e.version, min, max),
            None => false,
        }
    }

    /// Number of enabled protocols.
    pub fn enabled_count(&self) -> u32 {
        self.entries.iter().flatten().filter(|e| e.enabled).count() as u32
    }
}
