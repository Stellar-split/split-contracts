//! Issue #1264: role-based access control helpers.
//!
//! This module centralises the role hierarchy and permission checks so callers
//! do not each invent their own authorization rules.  It intentionally leaves
//! role assignment and persistence to the contract entry points.

use crate::audit_logging::{self, AuditAction};
use crate::types::{Permission, Role};
use soroban_sdk::{Address, Env};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AccessError {
    MissingRole,
    PermissionDenied,
    Unauthorized,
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

/// Returns the role currently assigned to `account`, if any.
pub fn get_role(env: &Env, account: &Address) -> Option<Role> {
    env.storage().persistent().get(&account.clone())
}

/// Assigns `role` to `account`. Only an existing Admin may grant roles.
/// Emits an audit log entry for the grant.
pub fn assign_role(
    env: &Env,
    actor: &Address,
    account: &Address,
    role: Role,
) -> Result<(), AccessError> {
    let actor_role = get_role(env, actor).ok_or(AccessError::MissingRole)?;
    if !has_permission(&actor_role, &Permission::ManageRoles) {
        audit_logging::log_event(
            env,
            actor,
            AuditAction::AccessDenied,
            Some(Permission::ManageRoles as u32),
        );
        return Err(AccessError::PermissionDenied);
    }
    env.storage().persistent().set(&account.clone(), &role);
    audit_logging::log_event(
        env,
        actor,
        AuditAction::RoleGranted,
        Some(role as u32),
    );
    Ok(())
}

/// Revokes any role held by `account`. Only an existing Admin may revoke roles.
/// Emits an audit log entry for the revocation.
pub fn revoke_role(env: &Env, actor: &Address, account: &Address) -> Result<(), AccessError> {
    let actor_role = get_role(env, actor).ok_or(AccessError::MissingRole)?;
    if !has_permission(&actor_role, &Permission::ManageRoles) {
        audit_logging::log_event(
            env,
            actor,
            AuditAction::AccessDenied,
            Some(Permission::ManageRoles as u32),
        );
        return Err(AccessError::PermissionDenied);
    }
    env.storage().persistent().remove(&account.clone());
    audit_logging::log_event(env, actor, AuditAction::RoleRevoked, None);
    Ok(())
}

/// Ensures `account` holds a role granting `permission`, logging denied
/// attempts for audit purposes.
pub fn require_permission(
    env: &Env,
    account: &Address,
    permission: Permission,
) -> Result<(), AccessError> {
    let role = get_role(env, account).ok_or_else(|| {
        audit_logging::log_event(
            env,
            account,
            AuditAction::AccessDenied,
            Some(permission as u32),
        );
        AccessError::MissingRole
    })?;
    if has_permission(&role, &permission) {
        Ok(())
    } else {
        audit_logging::log_event(
            env,
            account,
            AuditAction::AccessDenied,
            Some(permission as u32),
        );
        Err(AccessError::PermissionDenied)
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
