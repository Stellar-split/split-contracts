//! Issue #1264: role-based access control helpers.
//!
//! This module centralises the role hierarchy and permission checks so callers
//! do not each invent their own authorization rules.  It intentionally leaves
//! role assignment and persistence to the contract entry points.

use crate::types::{Permission, Role};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AccessError {
    MissingRole,
    PermissionDenied,
}

/// Returns true when a granted role satisfies a required role. Admin is the
/// root role; operators inherit creator capabilities.
pub fn role_inherits(granted: &Role, required: &Role) -> bool {
    if granted == required || matches!(granted, Role::Admin) {
        return true;
    }
    matches!((granted, required), (Role::Operator, Role::Creator))
}

/// Check whether a role grants a permission, including inherited roles.
pub fn has_permission(role: &Role, permission: &Permission) -> bool {
    if matches!(role, Role::Admin) {
        return true;
    }
    match role {
        Role::Creator => matches!(permission, Permission::CreateInvoice | Permission::Cancel),
        Role::Operator => matches!(
            permission,
            Permission::CreateInvoice
                | Permission::Pay
                | Permission::Release
                | Permission::Refund
                | Permission::Cancel
        ),
        Role::Auditor => matches!(permission, Permission::ViewAudit),
        Role::Admin => true,
    }
}

pub fn validate_access(role: Option<&Role>, permission: &Permission) -> Result<(), AccessError> {
    let role = role.ok_or(AccessError::MissingRole)?;
    if has_permission(role, permission) {
        Ok(())
    } else {
        Err(AccessError::PermissionDenied)
    }
}

pub fn check_permission(role: &Role, permission: &Permission) -> bool {
    has_permission(role, permission)
}
