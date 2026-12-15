//! Storage-schema upgrade compatibility checks for CoreIR contracts.
//!
//! The language design (`docs/plan/LANGUAGE_CORE_DESIGN.md`) requires that a
//! new contract version may only append storage fields and states (enum
//! variants) at the end; reordering, renaming, retyping or removing existing
//! storage/state meaning needs an explicit migration. This module implements
//! that structural check over two lowered [`CoreContract`]s and returns a
//! deterministic report (also used by CLI `ccl check-upgrade`).

use super::{CoreContract, CoreType};
use serde::{Deserialize, Serialize};

/// Deterministic result of comparing an old contract's storage/typestate
/// schema with a new contract's schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemaCompatibility {
    pub compatible: bool,
    pub storage_fields_before: usize,
    pub storage_fields_after: usize,
    pub added_fields: Vec<String>,
    pub added_states: Vec<String>,
    pub violations: Vec<String>,
}

/// Renders a `CoreType` in a compact CCL-like form for violation messages.
pub fn describe_core_type(ty: &CoreType) -> String {
    match ty {
        CoreType::Unit => "unit".to_string(),
        CoreType::Bool => "bool".to_string(),
        CoreType::UInt { bits } => format!("u{bits}"),
        CoreType::Int { bits } => format!("i{bits}"),
        CoreType::Decimal { digits } => format!("Decimal<{digits}>"),
        CoreType::Bytes => "bytes".to_string(),
        CoreType::Text => "text".to_string(),
        CoreType::Address { chain } => match chain {
            Some(chain) => format!("Address@{chain}"),
            None => "Address".to_string(),
        },
        CoreType::Asset(name) => name.clone(),
        CoreType::Vault(inner) => format!("Vault<{}>", describe_core_type(inner)),
        CoreType::Cap(role) => format!("Cap<{role}>"),
        CoreType::Map {
            key,
            value,
            max_entries,
        } => match max_entries {
            Some(max) => format!(
                "Map<{}, {}, {max}>",
                describe_core_type(key),
                describe_core_type(value)
            ),
            None => format!(
                "Map<{}, {}>",
                describe_core_type(key),
                describe_core_type(value)
            ),
        },
        CoreType::BoundedVec { element, max_len } => {
            format!("BoundedVec<{}, {max_len}>", describe_core_type(element))
        }
        CoreType::Option(inner) => format!("Option<{}>", describe_core_type(inner)),
        CoreType::Result(ok, err) => {
            format!(
                "Result<{}, {}>",
                describe_core_type(ok),
                describe_core_type(err)
            )
        }
    }
}

fn effective_initial_state(contract: &CoreContract) -> Option<String> {
    contract
        .initial_state
        .clone()
        .or_else(|| contract.states.first().cloned())
}

fn describe_state(state: &Option<String>) -> String {
    match state {
        Some(state) => format!("`{state}`"),
        None => "none".to_string(),
    }
}

/// Checks that `new` is a storage- and typestate-compatible upgrade of `old`.
///
/// Allowed:
/// - appending new storage fields after all old fields, with identical old
///   field order, names and types;
/// - appending new states after all old states, with identical old order;
/// - keeping the effective initial state (`initial_state`, or the first
///   declared state when no explicit `initial` is written) unchanged.
///
/// Duplicate names are reported as violations too so the check is safe even
/// before the Lean checker runs.
pub fn check_schema_compatibility(old: &CoreContract, new: &CoreContract) -> SchemaCompatibility {
    let mut violations = Vec::new();

    for (index, old_field) in old.storage.iter().enumerate() {
        match new.storage.get(index) {
            None => violations.push(format!(
                "storage field at position {index} (`{}`) was removed",
                old_field.name
            )),
            Some(new_field) => {
                if new_field.name != old_field.name {
                    violations.push(format!(
                        "storage field at position {index} changed from `{}` to `{}` (fields may only be appended, not reordered or renamed)",
                        old_field.name, new_field.name
                    ));
                } else if new_field.ty != old_field.ty {
                    violations.push(format!(
                        "storage field `{}` changed type from {} to {}",
                        old_field.name,
                        describe_core_type(&old_field.ty),
                        describe_core_type(&new_field.ty)
                    ));
                }
            }
        }
    }

    let mut added_fields = Vec::new();
    if new.storage.len() > old.storage.len() {
        for field in &new.storage[old.storage.len()..] {
            added_fields.push(field.name.clone());
        }
    }
    for (index, field) in new.storage.iter().enumerate() {
        if new.storage[..index]
            .iter()
            .any(|earlier| earlier.name == field.name)
        {
            violations.push(format!(
                "storage field `{}` is declared more than once (duplicate at position {index})",
                field.name
            ));
        }
    }

    for (index, old_state) in old.states.iter().enumerate() {
        match new.states.get(index) {
            None => violations.push(format!(
                "state at position {index} (`{old_state}`) was removed"
            )),
            Some(new_state) if new_state != old_state => violations.push(format!(
                "state at position {index} changed from `{old_state}` to `{new_state}` (states may only be appended at the end)"
            )),
            _ => {}
        }
    }
    let mut added_states = Vec::new();
    if new.states.len() > old.states.len() {
        added_states.extend(new.states[old.states.len()..].iter().cloned());
    }
    for (index, state) in new.states.iter().enumerate() {
        if new.states[..index].iter().any(|earlier| earlier == state) {
            violations.push(format!(
                "state `{state}` is declared more than once (duplicate at position {index})"
            ));
        }
    }

    let old_initial = effective_initial_state(old);
    let new_initial = effective_initial_state(new);
    if old_initial != new_initial {
        violations.push(format!(
            "effective initial state changed from {} to {}",
            describe_state(&old_initial),
            describe_state(&new_initial)
        ));
    }

    SchemaCompatibility {
        compatible: violations.is_empty(),
        storage_fields_before: old.storage.len(),
        storage_fields_after: new.storage.len(),
        added_fields,
        added_states,
        violations,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{CallerSpec, CoreContract, CoreType, Handler, StorageField};

    fn field(name: &str, value: CoreType) -> StorageField {
        StorageField {
            name: name.to_string(),
            ty: CoreType::Map {
                key: Box::new(CoreType::Text),
                value: Box::new(value),
                max_entries: None,
            },
        }
    }

    fn base() -> CoreContract {
        CoreContract::new("Vault")
            .with_states(&["Open", "Closed"])
            .with_storage(vec![field("balances", CoreType::UInt { bits: 128 })])
    }

    fn ping() -> Handler {
        Handler {
            name: "ping".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![],
            in_state: None,
            next_state: None,
            params: vec![],
            body: vec![],
            sends: vec![],
        }
    }

    #[test]
    fn identical_schemas_are_compatible() {
        let report = check_schema_compatibility(&base(), &base());
        assert!(report.compatible, "{:?}", report.violations);
        assert_eq!(report.storage_fields_before, 1);
        assert_eq!(report.storage_fields_after, 1);
        assert!(report.added_fields.is_empty());
        assert!(report.added_states.is_empty());
    }

    #[test]
    fn appending_fields_and_states_is_compatible() {
        let old = base();
        let new = base()
            .with_storage(vec![
                field("balances", CoreType::UInt { bits: 128 }),
                field("fees", CoreType::UInt { bits: 128 }),
            ])
            .with_states(&["Open", "Closed", "Frozen"])
            .with_handler(ping());
        let report = check_schema_compatibility(&old, &new);
        assert!(report.compatible, "{:?}", report.violations);
        assert_eq!(report.added_fields, vec!["fees".to_string()]);
        assert_eq!(report.added_states, vec!["Frozen".to_string()]);
    }

    #[test]
    fn reordering_renaming_or_retyping_storage_fields_is_refused() {
        let old = base().with_storage(vec![
            field("balances", CoreType::UInt { bits: 128 }),
            field("flags", CoreType::Bool),
        ]);

        let reordered = base().with_storage(vec![
            field("flags", CoreType::Bool),
            field("balances", CoreType::UInt { bits: 128 }),
        ]);
        let report = check_schema_compatibility(&old, &reordered);
        assert!(!report.compatible);
        assert!(report
            .violations
            .iter()
            .any(|message| message.contains("reordered or renamed")));

        let renamed = base().with_storage(vec![field("accounts", CoreType::UInt { bits: 128 })]);
        let report = check_schema_compatibility(&base(), &renamed);
        assert!(!report.compatible);
        assert!(report
            .violations
            .iter()
            .any(|message| message.contains("changed from `balances` to `accounts`")));

        let retyped = base().with_storage(vec![field("balances", CoreType::Text)]);
        let report = check_schema_compatibility(&base(), &retyped);
        assert!(!report.compatible);
        assert!(report.violations.iter().any(|message| {
            message.contains(
                "storage field `balances` changed type from Map<text, u128> to Map<text, text>",
            )
        }));

        let removed = CoreContract::new("Vault").with_states(&["Open", "Closed"]);
        let report = check_schema_compatibility(&base(), &removed);
        assert!(!report.compatible);
        assert!(report
            .violations
            .iter()
            .any(|message| message.contains("was removed")));
    }

    #[test]
    fn reordering_removing_states_or_changing_initial_state_is_refused() {
        let old = base();
        let reordered = CoreContract::new("Vault")
            .with_states(&["Closed", "Open"])
            .with_storage(vec![field("balances", CoreType::UInt { bits: 128 })]);
        let report = check_schema_compatibility(&old, &reordered);
        assert!(!report.compatible);
        assert!(report
            .violations
            .iter()
            .any(|message| message.contains("states may only be appended")));

        let removed = CoreContract::new("Vault")
            .with_states(&["Open"])
            .with_storage(vec![field("balances", CoreType::UInt { bits: 128 })]);
        let report = check_schema_compatibility(&old, &removed);
        assert!(!report.compatible);
        assert!(report
            .violations
            .iter()
            .any(|message| message.contains("state at position 1 (`Closed`) was removed")));

        let mut changed_initial = base();
        changed_initial.initial_state = Some("Closed".to_string());
        let report = check_schema_compatibility(&old, &changed_initial);
        assert!(!report.compatible);
        assert!(report.violations.iter().any(|message| {
            message.contains("effective initial state changed from `Open` to `Closed`")
        }));

        // Explicitly writing the implicit first state is semantically identical.
        let mut explicit_initial = base();
        explicit_initial.initial_state = Some("Open".to_string());
        let report = check_schema_compatibility(&old, &explicit_initial);
        assert!(report.compatible, "{:?}", report.violations);
    }

    #[test]
    fn duplicate_new_names_are_refused_and_types_are_described() {
        let old = base();
        let duplicate = base().with_storage(vec![
            field("balances", CoreType::UInt { bits: 128 }),
            field("balances", CoreType::Bool),
        ]);
        let report = check_schema_compatibility(&old, &duplicate);
        assert!(!report.compatible);
        assert!(
            report
                .violations
                .iter()
                .any(|message| message
                    .contains("storage field `balances` is declared more than once"))
        );

        let old_states = CoreContract::new("Vault")
            .with_states(&["Open"])
            .with_storage(vec![field("balances", CoreType::UInt { bits: 128 })]);
        let duplicate_state = CoreContract::new("Vault")
            .with_states(&["Open", "Open"])
            .with_storage(vec![field("balances", CoreType::UInt { bits: 128 })]);
        let report = check_schema_compatibility(&old_states, &duplicate_state);
        assert!(!report.compatible);
        assert!(report
            .violations
            .iter()
            .any(|message| message.contains("state `Open` is declared more than once")));
    }

    #[test]
    fn core_type_descriptions_match_ccl_spelling() {
        assert_eq!(describe_core_type(&CoreType::Unit), "unit");
        assert_eq!(describe_core_type(&CoreType::UInt { bits: 128 }), "u128");
        assert_eq!(describe_core_type(&CoreType::Int { bits: 64 }), "i64");
        assert_eq!(
            describe_core_type(&CoreType::Decimal { digits: 18 }),
            "Decimal<18>"
        );
        assert_eq!(
            describe_core_type(&CoreType::Address {
                chain: Some("base".to_string())
            }),
            "Address@base"
        );
        assert_eq!(
            describe_core_type(&CoreType::Map {
                key: Box::new(CoreType::Text),
                value: Box::new(CoreType::UInt { bits: 128 }),
                max_entries: Some(4),
            }),
            "Map<text, u128, 4>"
        );
        assert_eq!(
            describe_core_type(&CoreType::Option(Box::new(CoreType::Vault(Box::new(
                CoreType::Asset("Native".to_string())
            ))))),
            "Option<Vault<Native>>"
        );
    }
}
