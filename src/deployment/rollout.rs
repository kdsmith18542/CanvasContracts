//! Staged rollout backends for real BaaLS contract deployments.
//!
//! `RolloutManager` compiles a graph, deploys rollout slots (`blue`/`green` or
//! `stable`/`canary`) through a [`RolloutBackend`], and records only the
//! receipt returned by that backend (contract id, transaction hash, block
//! height and gas). [`BaalsRolloutBackend`] delegates to the configured
//! [`BaalsClient`] and refuses the in-memory mock client, so mock deployments
//! are never recorded as rollout receipts.
//!
//! Canary `traffic_split` state is orchestration metadata: BaaLS has no
//! weighted routing primitive, so the caller's router must honor `active_slot`
//! and `traffic_split`. No network or cloud resource is mutated by changing the
//! split or activating a slot.

use super::{validate_deployment_config, DeploymentConfig, TrafficSplit};
use crate::{
    artifact::hash::hash_bytes_prefixed,
    baals::{create_client, BaalsClient},
    compiler::Compiler,
    config::Config,
    error::{CanvasError, CanvasResult},
    types::VisualGraph,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Schema identifier of a rollout state snapshot.
pub const ROLLOUT_SCHEMA: &str = "canvas.rollout.v1";
/// Schema identifier of a single deployed rollout slot receipt.
pub const ROLLOUT_RECEIPT_SCHEMA: &str = "canvas.rollout-receipt.v1";
/// Schema identifier of a persisted collection of rollouts (CLI state file).
pub const ROLLOUT_STATE_SCHEMA: &str = "canvas.rollout-state.v1";

fn unix_timestamp_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// Result returned by a rollout backend after performing a real deployment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RolloutDeployResult {
    pub contract_id: String,
    pub transaction_hash: Option<String>,
    pub block_height: Option<u64>,
    pub gas_used: u64,
}

/// Backend that performs the actual contract deployment for a rollout slot.
pub trait RolloutBackend: Send + Sync {
    /// Backend name recorded in receipts (for example `"baals"`).
    fn backend_name(&self) -> &str;
    /// True when the backend does not talk to a real target; managers refuse
    /// to record rollout receipts from mock backends.
    fn is_mock(&self) -> bool {
        false
    }
    /// Deploy compiled WASM and return the real target's deployment result.
    fn deploy_version(
        &self,
        wasm_bytes: &[u8],
        constructor_args: &serde_json::Value,
        private_key: &str,
    ) -> CanvasResult<RolloutDeployResult>;
}

/// Real rollout backend that deploys contracts through the configured BaaLS
/// client (`POST /api/v1/contracts/deploy` over HTTP for a live node).
pub struct BaalsRolloutBackend {
    client: Arc<dyn BaalsClient>,
}

impl BaalsRolloutBackend {
    pub fn new(client: Arc<dyn BaalsClient>) -> Self {
        Self { client }
    }

    pub fn from_config(config: &Config) -> CanvasResult<Self> {
        let client: Arc<dyn BaalsClient> = Arc::from(create_client(config)?);
        Ok(Self::new(client))
    }

    pub fn client(&self) -> &Arc<dyn BaalsClient> {
        &self.client
    }
}

impl RolloutBackend for BaalsRolloutBackend {
    fn backend_name(&self) -> &str {
        "baals"
    }

    fn is_mock(&self) -> bool {
        self.client.is_mock()
    }

    fn deploy_version(
        &self,
        wasm_bytes: &[u8],
        constructor_args: &serde_json::Value,
        private_key: &str,
    ) -> CanvasResult<RolloutDeployResult> {
        if self.client.is_mock() {
            return Err(CanvasError::InvalidState(
                "Refusing to record a rollout receipt from the in-memory mock BaaLS client; \
                 configure a real BaaLS node URL"
                    .to_string(),
            ));
        }
        let result =
            self.client
                .deploy_contract(wasm_bytes, constructor_args.clone(), private_key)?;
        if result.contract_address.trim().is_empty() {
            return Err(CanvasError::Baals(
                "BaaLS rollout deploy returned an empty contract id".to_string(),
            ));
        }
        Ok(RolloutDeployResult {
            contract_id: result.contract_address,
            transaction_hash: Some(result.transaction_hash).filter(|hash| !hash.trim().is_empty()),
            block_height: Some(result.block_number).filter(|height| *height > 0),
            gas_used: result.gas_used,
        })
    }
}

/// Rollout mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RolloutMode {
    BlueGreen,
    Canary,
}

/// Slot within a rollout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RolloutSlot {
    Blue,
    Green,
    Stable,
    Canary,
}

impl RolloutSlot {
    pub fn as_str(self) -> &'static str {
        match self {
            RolloutSlot::Blue => "blue",
            RolloutSlot::Green => "green",
            RolloutSlot::Stable => "stable",
            RolloutSlot::Canary => "canary",
        }
    }

    pub fn parse(value: &str) -> CanvasResult<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "blue" => Ok(RolloutSlot::Blue),
            "green" => Ok(RolloutSlot::Green),
            "stable" => Ok(RolloutSlot::Stable),
            "canary" => Ok(RolloutSlot::Canary),
            _ => Err(CanvasError::Validation(format!(
                "Unknown rollout slot `{value}`; expected blue, green, stable or canary"
            ))),
        }
    }
}

impl std::fmt::Display for RolloutSlot {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl std::str::FromStr for RolloutSlot {
    type Err = CanvasError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value)
    }
}

impl RolloutMode {
    pub fn as_str(self) -> &'static str {
        match self {
            RolloutMode::BlueGreen => "blue-green",
            RolloutMode::Canary => "canary",
        }
    }

    pub fn parse(value: &str) -> CanvasResult<Self> {
        match value.trim().to_ascii_lowercase().replace('_', "-").as_str() {
            "blue-green" | "bluegreen" => Ok(RolloutMode::BlueGreen),
            "canary" => Ok(RolloutMode::Canary),
            _ => Err(CanvasError::Validation(format!(
                "Unknown rollout mode `{value}`; expected blue-green or canary"
            ))),
        }
    }
}

impl std::fmt::Display for RolloutMode {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl std::str::FromStr for RolloutMode {
    type Err = CanvasError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value)
    }
}

fn validate_slot_for_mode(mode: RolloutMode, slot: RolloutSlot) -> CanvasResult<()> {
    let valid = match mode {
        RolloutMode::BlueGreen => matches!(slot, RolloutSlot::Blue | RolloutSlot::Green),
        RolloutMode::Canary => matches!(slot, RolloutSlot::Stable | RolloutSlot::Canary),
    };
    if valid {
        Ok(())
    } else {
        Err(CanvasError::Validation(format!(
            "Slot `{}` is not valid for a {:?} rollout",
            slot.as_str(),
            mode
        )))
    }
}

/// Receipt for one deployed rollout slot, populated from the backend result
/// and the compiled WASM that was actually deployed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RolloutReceipt {
    pub schema_version: String,
    pub rollout_id: String,
    pub slot: RolloutSlot,
    pub backend: String,
    pub graph_name: String,
    pub wasm_hash: String,
    pub wasm_size_bytes: usize,
    pub contract_id: String,
    pub transaction_hash: Option<String>,
    pub block_height: Option<u64>,
    pub gas_used: u64,
    /// Compiler pipeline used for the deployed WASM (`"coreir"` or `"legacy"`).
    /// Absent in receipts persisted before this metadata was recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compiler_backend: Option<String>,
    /// Canonical CoreIR hash when the unified compiler selected the CoreIR
    /// back end. Absent for legacy fallback and older receipts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core_ir_hash: Option<String>,
    pub deployed_at: u64,
}

/// Orchestration state for a staged rollout.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StagedRollout {
    pub schema_version: String,
    pub id: String,
    pub name: String,
    pub mode: RolloutMode,
    pub active_slot: RolloutSlot,
    pub config: DeploymentConfig,
    /// Deployed slot receipts keyed by `RolloutSlot::as_str()`.
    pub slots: HashMap<String, RolloutReceipt>,
    /// Present only for canary rollouts; routing metadata for the caller.
    pub traffic_split: Option<TrafficSplit>,
    pub created_at: u64,
    pub updated_at: u64,
}

impl StagedRollout {
    pub fn receipt(&self, slot: RolloutSlot) -> Option<&RolloutReceipt> {
        self.slots.get(slot.as_str())
    }
}

/// Persisted collection of rollouts and receipts. This is orchestration state,
/// not an additional deployment receipt: every receipt inside was produced by
/// a real [`RolloutBackend`] deployment when it was recorded.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RolloutState {
    pub schema_version: String,
    pub rollouts: Vec<StagedRollout>,
}

impl Default for RolloutState {
    fn default() -> Self {
        Self {
            schema_version: ROLLOUT_STATE_SCHEMA.to_string(),
            rollouts: Vec::new(),
        }
    }
}

fn validate_split(rollout: &StagedRollout) -> CanvasResult<()> {
    match rollout.mode {
        RolloutMode::BlueGreen => {
            if rollout.traffic_split.is_some() {
                return Err(CanvasError::Validation(format!(
                    "Blue/green rollout '{}' must not carry a traffic split",
                    rollout.id
                )));
            }
        }
        RolloutMode::Canary => {
            let Some(split) = &rollout.traffic_split else {
                return Err(CanvasError::Validation(format!(
                    "Canary rollout '{}' is missing its traffic split",
                    rollout.id
                )));
            };
            if !split.stable_percentage.is_finite() || !split.canary_percentage.is_finite() {
                return Err(CanvasError::Validation(format!(
                    "Canary rollout '{}' traffic percentages must be finite",
                    rollout.id
                )));
            }
            if split.stable_percentage < 0.0 || split.canary_percentage < 0.0 {
                return Err(CanvasError::Validation(format!(
                    "Canary rollout '{}' traffic percentages must be non-negative",
                    rollout.id
                )));
            }
            let total = split.stable_percentage + split.canary_percentage;
            if (total - 100.0).abs() > 0.001 {
                return Err(CanvasError::Validation(format!(
                    "Canary rollout '{}' traffic split must total 100.0, got {:.3}",
                    rollout.id, total
                )));
            }
            // The initial split is 100/0 before either slot is deployed, and
            // activating a deployed slot can record 0/100 without requiring
            // the other slot to exist. Updates that would route to an
            // undeployed slot are refused by `RolloutManager::update_canary_split`.
        }
    }
    Ok(())
}

fn validate_staged_rollout(rollout: &StagedRollout) -> CanvasResult<()> {
    if rollout.schema_version != ROLLOUT_SCHEMA {
        return Err(CanvasError::Validation(format!(
            "Rollout '{}' uses unsupported schema `{}`; expected `{ROLLOUT_SCHEMA}`",
            rollout.id, rollout.schema_version
        )));
    }
    if rollout.id.trim().is_empty() {
        return Err(CanvasError::Validation(
            "Rollout id cannot be empty".to_string(),
        ));
    }
    if rollout.name.trim().is_empty() {
        return Err(CanvasError::Validation(format!(
            "Rollout '{}' name cannot be empty",
            rollout.id
        )));
    }
    validate_deployment_config(&rollout.config)?;
    validate_slot_for_mode(rollout.mode, rollout.active_slot)?;
    for (key, receipt) in &rollout.slots {
        let slot = RolloutSlot::parse(key)?;
        validate_slot_for_mode(rollout.mode, slot)?;
        if receipt.schema_version != ROLLOUT_RECEIPT_SCHEMA {
            return Err(CanvasError::Validation(format!(
                "Rollout '{}' slot `{key}` uses unsupported receipt schema `{}`",
                rollout.id, receipt.schema_version
            )));
        }
        if receipt.rollout_id != rollout.id || receipt.slot != slot {
            return Err(CanvasError::Validation(format!(
                "Rollout '{}' slot `{key}` carries a receipt for a different rollout or slot",
                rollout.id
            )));
        }
        if receipt.backend.trim().is_empty()
            || receipt.graph_name.trim().is_empty()
            || receipt.wasm_hash.trim().is_empty()
            || receipt.wasm_size_bytes == 0
            || receipt.contract_id.trim().is_empty()
            || receipt.deployed_at == 0
        {
            return Err(CanvasError::Validation(format!(
                "Rollout '{}' slot `{key}` has an incomplete deployment receipt",
                rollout.id
            )));
        }
        if receipt
            .transaction_hash
            .as_deref()
            .is_some_and(|hash| hash.trim().is_empty())
            || receipt.block_height == Some(0)
        {
            return Err(CanvasError::Validation(format!(
                "Rollout '{}' slot `{key}` has invalid optional receipt fields",
                rollout.id
            )));
        }
        match receipt.compiler_backend.as_deref() {
            None => {
                if receipt.core_ir_hash.is_some() {
                    return Err(CanvasError::Validation(format!(
                        "Rollout '{}' slot `{key}` records a CoreIR hash without a compiler backend",
                        rollout.id
                    )));
                }
            }
            Some("coreir") => {
                let Some(hash) = receipt.core_ir_hash.as_deref() else {
                    return Err(CanvasError::Validation(format!(
                        "Rollout '{}' slot `{key}` uses the CoreIR backend but has no CoreIR hash",
                        rollout.id
                    )));
                };
                let Some(hex_digest) = hash.strip_prefix("sha256:") else {
                    return Err(CanvasError::Validation(format!(
                        "Rollout '{}' slot `{key}` has an invalid CoreIR hash",
                        rollout.id
                    )));
                };
                if hex_digest.len() != 64 || !hex_digest.chars().all(|ch| ch.is_ascii_hexdigit()) {
                    return Err(CanvasError::Validation(format!(
                        "Rollout '{}' slot `{key}` has an invalid CoreIR hash",
                        rollout.id
                    )));
                }
            }
            Some("legacy") => {
                if receipt.core_ir_hash.is_some() {
                    return Err(CanvasError::Validation(format!(
                        "Rollout '{}' slot `{key}` uses the legacy backend but records a CoreIR hash",
                        rollout.id
                    )));
                }
            }
            Some(other) => {
                return Err(CanvasError::Validation(format!(
                    "Rollout '{}' slot `{key}` has unknown compiler backend `{other}`",
                    rollout.id
                )));
            }
        }
    }
    validate_split(rollout)
}

/// Manages staged blue/green and canary rollouts backed by a real
/// [`RolloutBackend`].
pub struct RolloutManager {
    config: Config,
    backend: Arc<dyn RolloutBackend>,
    rollouts: Arc<Mutex<HashMap<String, StagedRollout>>>,
}

impl RolloutManager {
    pub fn new(config: &Config, backend: Arc<dyn RolloutBackend>) -> Self {
        Self {
            config: config.clone(),
            backend,
            rollouts: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Build a manager backed by the configured BaaLS client. A mock client
    /// stays visibly flagged by [`backend_is_mock`](Self::backend_is_mock) and
    /// is refused for deployments by [`deploy_slot`](Self::deploy_slot).
    pub fn from_config(config: &Config) -> CanvasResult<Self> {
        let backend = Arc::new(BaalsRolloutBackend::from_config(config)?);
        Ok(Self::new(config, backend))
    }

    pub fn backend_name(&self) -> &str {
        self.backend.backend_name()
    }

    pub fn backend_is_mock(&self) -> bool {
        self.backend.is_mock()
    }

    /// Register rollout state and validate its deployment configuration. No
    /// contract is deployed until [`deploy_slot`](Self::deploy_slot) is called.
    pub fn create_rollout(
        &self,
        id: &str,
        name: &str,
        mode: RolloutMode,
        config: DeploymentConfig,
    ) -> CanvasResult<StagedRollout> {
        if id.trim().is_empty() {
            return Err(CanvasError::Validation(
                "Rollout id cannot be empty".to_string(),
            ));
        }
        if name.trim().is_empty() {
            return Err(CanvasError::Validation(
                "Rollout name cannot be empty".to_string(),
            ));
        }
        validate_deployment_config(&config)?;

        let active_slot = match mode {
            RolloutMode::BlueGreen => RolloutSlot::Blue,
            RolloutMode::Canary => RolloutSlot::Stable,
        };
        let traffic_split = match mode {
            RolloutMode::BlueGreen => None,
            RolloutMode::Canary => Some(TrafficSplit {
                stable_percentage: 100.0,
                canary_percentage: 0.0,
                routing_rules: Vec::new(),
            }),
        };
        let now = unix_timestamp_secs();
        let rollout = StagedRollout {
            schema_version: ROLLOUT_SCHEMA.to_string(),
            id: id.to_string(),
            name: name.to_string(),
            mode,
            active_slot,
            config,
            slots: HashMap::new(),
            traffic_split,
            created_at: now,
            updated_at: now,
        };

        let mut rollouts = self.rollouts.lock().unwrap();
        if rollouts.contains_key(id) {
            return Err(CanvasError::InvalidState(format!(
                "Rollout '{}' already exists",
                id
            )));
        }
        rollouts.insert(id.to_string(), rollout.clone());
        Ok(rollout)
    }

    /// Compile `graph` and deploy it to a rollout slot through the backend.
    /// Returns the receipt containing the backend's actual deployment result.
    pub fn deploy_slot(
        &self,
        id: &str,
        slot: RolloutSlot,
        graph: &VisualGraph,
        private_key: &str,
        constructor_args: &serde_json::Value,
    ) -> CanvasResult<RolloutReceipt> {
        if private_key.is_empty() {
            return Err(CanvasError::Config(
                "Rollout deploy private key must not be empty".to_string(),
            ));
        }
        if self.backend.is_mock() {
            return Err(CanvasError::InvalidState(format!(
                "Refusing to record a rollout deployment through mock backend `{}`",
                self.backend.backend_name()
            )));
        }
        {
            let rollouts = self.rollouts.lock().unwrap();
            let rollout = rollouts
                .get(id)
                .ok_or_else(|| CanvasError::NotFound(format!("Rollout '{}' not found", id)))?;
            validate_slot_for_mode(rollout.mode, slot)?;
        }

        let compiler = Compiler::new(&self.config)?;
        let compilation = compiler.compile_with_coreir(graph)?;
        let compiler_backend = compilation.metadata.get("backend").cloned();
        let core_ir_hash = compilation.metadata.get("core_ir_hash").cloned();
        let wasm_hash = hash_bytes_prefixed(&compilation.wasm_bytes);
        let result =
            self.backend
                .deploy_version(&compilation.wasm_bytes, constructor_args, private_key)?;
        if result.contract_id.trim().is_empty() {
            return Err(CanvasError::Baals(format!(
                "Rollout backend `{}` returned an empty contract id",
                self.backend.backend_name()
            )));
        }

        let now = unix_timestamp_secs();
        let receipt = RolloutReceipt {
            schema_version: ROLLOUT_RECEIPT_SCHEMA.to_string(),
            rollout_id: id.to_string(),
            slot,
            backend: self.backend.backend_name().to_string(),
            graph_name: graph.name.clone(),
            wasm_hash,
            wasm_size_bytes: compilation.wasm_bytes.len(),
            contract_id: result.contract_id,
            transaction_hash: result
                .transaction_hash
                .filter(|hash| !hash.trim().is_empty()),
            block_height: result.block_height.filter(|height| *height > 0),
            gas_used: result.gas_used,
            compiler_backend,
            core_ir_hash,
            deployed_at: now,
        };

        let mut rollouts = self.rollouts.lock().unwrap();
        let rollout = rollouts
            .get_mut(id)
            .ok_or_else(|| CanvasError::NotFound(format!("Rollout '{}' not found", id)))?;
        validate_slot_for_mode(rollout.mode, slot)?;
        rollout
            .slots
            .insert(slot.as_str().to_string(), receipt.clone());
        rollout.updated_at = now;
        Ok(receipt)
    }

    /// Point active traffic at a deployed slot. For canary rollouts this also
    /// sets the recorded split to 100% for the selected slot.
    pub fn activate_slot(&self, id: &str, slot: RolloutSlot) -> CanvasResult<()> {
        let mut rollouts = self.rollouts.lock().unwrap();
        let rollout = rollouts
            .get_mut(id)
            .ok_or_else(|| CanvasError::NotFound(format!("Rollout '{}' not found", id)))?;
        validate_slot_for_mode(rollout.mode, slot)?;
        if !rollout.slots.contains_key(slot.as_str()) {
            return Err(CanvasError::InvalidState(format!(
                "Cannot activate `{}` slot for rollout '{}' before it is deployed",
                slot.as_str(),
                id
            )));
        }
        rollout.active_slot = slot;
        if let Some(split) = &mut rollout.traffic_split {
            match slot {
                RolloutSlot::Stable => {
                    split.stable_percentage = 100.0;
                    split.canary_percentage = 0.0;
                }
                RolloutSlot::Canary => {
                    split.stable_percentage = 0.0;
                    split.canary_percentage = 100.0;
                }
                _ => {}
            }
        }
        rollout.updated_at = unix_timestamp_secs();
        Ok(())
    }

    /// Roll back to the other deployed blue/green slot, or return canary
    /// traffic to the deployed stable slot (keeping the canary receipt for
    /// audit). Returns the slot that became active.
    pub fn rollback(&self, id: &str) -> CanvasResult<RolloutSlot> {
        let mut rollouts = self.rollouts.lock().unwrap();
        let rollout = rollouts
            .get_mut(id)
            .ok_or_else(|| CanvasError::NotFound(format!("Rollout '{}' not found", id)))?;
        let target = match rollout.mode {
            RolloutMode::BlueGreen => {
                if rollout.active_slot == RolloutSlot::Blue {
                    RolloutSlot::Green
                } else {
                    RolloutSlot::Blue
                }
            }
            RolloutMode::Canary => RolloutSlot::Stable,
        };
        if !rollout.slots.contains_key(target.as_str()) {
            return Err(CanvasError::InvalidState(format!(
                "Cannot roll back rollout '{}': `{}` slot is not deployed",
                id,
                target.as_str()
            )));
        }
        rollout.active_slot = target;
        if let Some(split) = &mut rollout.traffic_split {
            split.stable_percentage = 100.0;
            split.canary_percentage = 0.0;
        }
        rollout.updated_at = unix_timestamp_secs();
        Ok(target)
    }

    /// Update the recorded canary split after both slots exist. The caller's
    /// router is responsible for enforcing the split.
    pub fn update_canary_split(
        &self,
        id: &str,
        stable_percentage: f64,
        canary_percentage: f64,
    ) -> CanvasResult<()> {
        if !stable_percentage.is_finite() || !canary_percentage.is_finite() {
            return Err(CanvasError::Validation(
                "Canary traffic percentages must be finite".to_string(),
            ));
        }
        if stable_percentage < 0.0 || canary_percentage < 0.0 {
            return Err(CanvasError::Validation(
                "Traffic percentages must be non-negative".to_string(),
            ));
        }
        let total = stable_percentage + canary_percentage;
        if (total - 100.0).abs() > 0.001 {
            return Err(CanvasError::Validation(format!(
                "Traffic split must total 100.0, got {:.3}",
                total
            )));
        }

        let mut rollouts = self.rollouts.lock().unwrap();
        let rollout = rollouts
            .get_mut(id)
            .ok_or_else(|| CanvasError::NotFound(format!("Rollout '{}' not found", id)))?;
        if rollout.mode != RolloutMode::Canary {
            return Err(CanvasError::InvalidState(format!(
                "Rollout '{}' is not a canary rollout",
                id
            )));
        }
        if canary_percentage > 0.0 && !rollout.slots.contains_key(RolloutSlot::Canary.as_str()) {
            return Err(CanvasError::InvalidState(format!(
                "Cannot route traffic to `canary` for rollout '{}' before it is deployed",
                id
            )));
        }
        if stable_percentage > 0.0 && !rollout.slots.contains_key(RolloutSlot::Stable.as_str()) {
            return Err(CanvasError::InvalidState(format!(
                "Cannot route traffic to `stable` for rollout '{}' before it is deployed",
                id
            )));
        }
        let split = rollout.traffic_split.get_or_insert_with(|| TrafficSplit {
            stable_percentage: 100.0,
            canary_percentage: 0.0,
            routing_rules: Vec::new(),
        });
        split.stable_percentage = stable_percentage;
        split.canary_percentage = canary_percentage;
        rollout.updated_at = unix_timestamp_secs();
        Ok(())
    }

    pub fn get_rollout(&self, id: &str) -> Option<StagedRollout> {
        self.rollouts.lock().unwrap().get(id).cloned()
    }

    pub fn list_rollouts(&self) -> Vec<StagedRollout> {
        let mut rollouts: Vec<StagedRollout> =
            self.rollouts.lock().unwrap().values().cloned().collect();
        rollouts.sort_by(|a, b| a.id.cmp(&b.id));
        rollouts
    }

    /// Export all rollout state (including real backend receipts) for durable
    /// CLI state files or API responses.
    pub fn export_state(&self) -> RolloutState {
        RolloutState {
            schema_version: ROLLOUT_STATE_SCHEMA.to_string(),
            rollouts: self.list_rollouts(),
        }
    }

    /// Replace in-memory rollout state with a validated persisted snapshot.
    /// Invalid schemas, malformed receipts, slot/mode mismatches, bad splits
    /// and duplicate ids are rejected before any existing state is changed.
    pub fn load_state(&self, state: &RolloutState) -> CanvasResult<()> {
        if state.schema_version != ROLLOUT_STATE_SCHEMA {
            return Err(CanvasError::Validation(format!(
                "Unsupported rollout state schema `{}`; expected `{ROLLOUT_STATE_SCHEMA}`",
                state.schema_version
            )));
        }
        let mut validated = HashMap::new();
        for rollout in &state.rollouts {
            validate_staged_rollout(rollout)?;
            if validated
                .insert(rollout.id.clone(), rollout.clone())
                .is_some()
            {
                return Err(CanvasError::Validation(format!(
                    "Duplicate rollout id `{}` in rollout state",
                    rollout.id
                )));
            }
        }
        *self.rollouts.lock().unwrap() = validated;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::baals::{
        BlockInfo, ContractState, DeploymentResult, MockBaalsClient, TransactionResult,
        TransactionStatus,
    };
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    struct RecordingBackend {
        mock: bool,
        fail: AtomicBool,
        calls: Mutex<Vec<(Vec<u8>, serde_json::Value, String)>>,
        next_id: AtomicU64,
    }

    impl RecordingBackend {
        fn new(mock: bool) -> Self {
            Self {
                mock,
                fail: AtomicBool::new(false),
                calls: Mutex::new(Vec::new()),
                next_id: AtomicU64::new(0),
            }
        }
    }

    impl RolloutBackend for RecordingBackend {
        fn backend_name(&self) -> &str {
            "recording"
        }

        fn is_mock(&self) -> bool {
            self.mock
        }

        fn deploy_version(
            &self,
            wasm_bytes: &[u8],
            constructor_args: &serde_json::Value,
            private_key: &str,
        ) -> CanvasResult<RolloutDeployResult> {
            if self.fail.load(Ordering::SeqCst) {
                return Err(CanvasError::Baals("backend deploy failed".to_string()));
            }
            self.calls.lock().unwrap().push((
                wasm_bytes.to_vec(),
                constructor_args.clone(),
                private_key.to_string(),
            ));
            let id = self.next_id.fetch_add(1, Ordering::SeqCst);
            Ok(RolloutDeployResult {
                contract_id: format!("{:064x}", 0xabc0u64 + id),
                transaction_hash: Some(format!("tx-{id}")),
                block_height: Some(7 + id),
                gas_used: 1234 + id,
            })
        }
    }

    struct FakeBaalsClient;

    impl BaalsClient for FakeBaalsClient {
        fn deploy_contract(
            &self,
            wasm_bytes: &[u8],
            constructor_args: serde_json::Value,
            private_key: &str,
        ) -> CanvasResult<DeploymentResult> {
            assert_eq!(wasm_bytes, b"wasm");
            assert_eq!(constructor_args, serde_json::json!({"arg": 1}));
            assert_eq!(private_key, "key");
            Ok(DeploymentResult {
                contract_address: "a".repeat(64),
                transaction_hash: String::new(),
                gas_used: 4321,
                block_number: 0,
            })
        }

        fn call_contract(
            &self,
            _contract_address: &str,
            _function_name: &str,
            _arguments: Vec<serde_json::Value>,
            _private_key: &str,
        ) -> CanvasResult<TransactionResult> {
            Err(CanvasError::Baals("unused in test".to_string()))
        }

        fn get_contract_state(&self, _contract_address: &str) -> CanvasResult<ContractState> {
            Err(CanvasError::Baals("unused in test".to_string()))
        }

        fn read_storage(
            &self,
            _contract_address: &str,
            _key: &str,
        ) -> CanvasResult<serde_json::Value> {
            Err(CanvasError::Baals("unused in test".to_string()))
        }

        fn get_transaction_status(
            &self,
            _transaction_hash: &str,
        ) -> CanvasResult<TransactionStatus> {
            Err(CanvasError::Baals("unused in test".to_string()))
        }

        fn get_block_info(&self, _block_number: u64) -> CanvasResult<BlockInfo> {
            Err(CanvasError::Baals("unused in test".to_string()))
        }
    }

    #[test]
    fn baals_rollout_backend_uses_client_result_and_refuses_mock_client() {
        let config = Config::default();
        let backend = BaalsRolloutBackend::new(Arc::new(FakeBaalsClient));
        assert_eq!(backend.backend_name(), "baals");
        assert!(!backend.is_mock());
        let result = backend
            .deploy_version(b"wasm", &serde_json::json!({"arg": 1}), "key")
            .unwrap();
        assert_eq!(
            result,
            RolloutDeployResult {
                contract_id: "a".repeat(64),
                transaction_hash: None,
                block_height: None,
                gas_used: 4321,
            }
        );

        let mock_client: Arc<dyn BaalsClient> = Arc::new(MockBaalsClient::new(&config).unwrap());
        let mock_backend = BaalsRolloutBackend::new(mock_client);
        assert!(mock_backend.is_mock());
        let error = mock_backend
            .deploy_version(b"wasm", &serde_json::json!({}), "key")
            .unwrap_err();
        assert!(
            error.to_string().contains("mock BaaLS client")
                && error.to_string().contains("rollout receipt"),
            "{error}"
        );
    }

    #[test]
    fn blue_green_rollout_deploys_real_backend_receipts_and_switches_slots() {
        let config = Config::default();
        let backend = Arc::new(RecordingBackend::new(false));
        let manager = RolloutManager::new(&config, backend.clone());
        assert_eq!(manager.backend_name(), "recording");
        assert!(!manager.backend_is_mock());

        let rollout = manager
            .create_rollout(
                "bg",
                "Blue Green",
                RolloutMode::BlueGreen,
                DeploymentConfig::for_replicas(1, 1, 3),
            )
            .unwrap();
        assert_eq!(rollout.schema_version, ROLLOUT_SCHEMA);
        assert_eq!(rollout.active_slot, RolloutSlot::Blue);
        assert!(rollout.traffic_split.is_none());

        let blue_graph = VisualGraph::new("BlueGraph");
        let blue_receipt = manager
            .deploy_slot(
                "bg",
                RolloutSlot::Blue,
                &blue_graph,
                "secret-key",
                &serde_json::json!({"arg": 1}),
            )
            .unwrap();
        let expected = Compiler::new(&config)
            .unwrap()
            .compile_with_coreir(&blue_graph)
            .unwrap();
        assert_eq!(blue_receipt.schema_version, ROLLOUT_RECEIPT_SCHEMA);
        assert_eq!(blue_receipt.rollout_id, "bg");
        assert_eq!(blue_receipt.slot, RolloutSlot::Blue);
        assert_eq!(blue_receipt.backend, "recording");
        assert_eq!(
            blue_receipt.compiler_backend,
            expected.metadata.get("backend").cloned()
        );
        assert_eq!(
            blue_receipt.core_ir_hash,
            expected.metadata.get("core_ir_hash").cloned()
        );
        assert_eq!(blue_receipt.graph_name, "BlueGraph");
        assert_eq!(blue_receipt.wasm_size_bytes, expected.wasm_bytes.len());
        assert_eq!(
            blue_receipt.wasm_hash,
            hash_bytes_prefixed(&expected.wasm_bytes)
        );
        assert_eq!(blue_receipt.contract_id, format!("{:064x}", 0xabc0u64));
        assert_eq!(blue_receipt.transaction_hash.as_deref(), Some("tx-0"));
        assert_eq!(blue_receipt.block_height, Some(7));
        assert_eq!(blue_receipt.gas_used, 1234);
        assert!(blue_receipt.deployed_at > 0);
        {
            let calls = backend.calls.lock().unwrap();
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0].0, expected.wasm_bytes);
            assert_eq!(calls[0].1, serde_json::json!({"arg": 1}));
            assert_eq!(calls[0].2, "secret-key");
        }

        let green_graph = VisualGraph::new("GreenGraph");
        let green_receipt = manager
            .deploy_slot(
                "bg",
                RolloutSlot::Green,
                &green_graph,
                "secret-key",
                &serde_json::json!(null),
            )
            .unwrap();
        assert_eq!(green_receipt.slot, RolloutSlot::Green);
        assert_eq!(green_receipt.contract_id, format!("{:064x}", 0xabc1u64));
        let current = manager.get_rollout("bg").unwrap();
        assert_eq!(current.active_slot, RolloutSlot::Blue);
        assert_eq!(current.slots.len(), 2);
        assert_eq!(
            current.receipt(RolloutSlot::Blue).unwrap().contract_id,
            blue_receipt.contract_id
        );

        manager.activate_slot("bg", RolloutSlot::Green).unwrap();
        assert_eq!(
            manager.get_rollout("bg").unwrap().active_slot,
            RolloutSlot::Green
        );
        assert_eq!(
            manager.rollback("bg").unwrap(),
            RolloutSlot::Blue,
            "rollback flips back to the other deployed slot"
        );
        assert_eq!(
            manager.get_rollout("bg").unwrap().active_slot,
            RolloutSlot::Blue
        );
        assert!(manager
            .activate_slot("bg", RolloutSlot::Canary)
            .unwrap_err()
            .to_string()
            .contains("not valid for a BlueGreen rollout"));
        assert!(manager
            .deploy_slot(
                "bg",
                RolloutSlot::Blue,
                &blue_graph,
                "secret-key",
                &serde_json::json!(null)
            )
            .is_ok());

        // A deploy failure leaves the rollout untouched and does not invent a receipt.
        let single = manager
            .create_rollout(
                "single",
                "Single",
                RolloutMode::BlueGreen,
                DeploymentConfig::for_replicas(1, 1, 2),
            )
            .unwrap();
        assert_eq!(single.slots.len(), 0);
        backend.fail.store(true, Ordering::SeqCst);
        let error = manager
            .deploy_slot(
                "single",
                RolloutSlot::Blue,
                &blue_graph,
                "secret-key",
                &serde_json::json!(null),
            )
            .unwrap_err();
        assert!(
            error.to_string().contains("backend deploy failed"),
            "{error}"
        );
        assert!(manager.get_rollout("single").unwrap().slots.is_empty());
        backend.fail.store(false, Ordering::SeqCst);

        assert!(manager
            .rollback("single")
            .unwrap_err()
            .to_string()
            .contains("not deployed"));
        assert!(manager
            .create_rollout(
                "bg",
                "Duplicate",
                RolloutMode::BlueGreen,
                DeploymentConfig::for_replicas(1, 1, 2),
            )
            .unwrap_err()
            .to_string()
            .contains("already exists"));
        assert!(manager
            .create_rollout(
                "",
                "Empty",
                RolloutMode::BlueGreen,
                DeploymentConfig::for_replicas(1, 1, 2)
            )
            .is_err());
        assert!(manager
            .create_rollout(
                "bad-config",
                "Bad",
                RolloutMode::BlueGreen,
                DeploymentConfig::for_replicas(3, 1, 2)
            )
            .is_err());
        let rollouts = manager.list_rollouts();
        assert_eq!(
            rollouts
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            vec!["bg", "single"]
        );
    }

    #[test]
    fn canary_rollout_validates_split_requires_deployed_slots_and_rolls_back() {
        let config = Config::default();
        let backend = Arc::new(RecordingBackend::new(false));
        let manager = RolloutManager::new(&config, backend);
        let rollout = manager
            .create_rollout(
                "canary",
                "Canary Release",
                RolloutMode::Canary,
                DeploymentConfig::for_replicas(1, 1, 4),
            )
            .unwrap();
        assert_eq!(rollout.active_slot, RolloutSlot::Stable);
        let split = rollout.traffic_split.as_ref().unwrap();
        assert_eq!(split.stable_percentage, 100.0);
        assert_eq!(split.canary_percentage, 0.0);

        let graph = VisualGraph::new("CanaryGraph");
        assert!(manager
            .deploy_slot(
                "canary",
                RolloutSlot::Blue,
                &graph,
                "key",
                &serde_json::json!(null)
            )
            .unwrap_err()
            .to_string()
            .contains("not valid for a Canary rollout"));
        assert!(manager
            .update_canary_split("canary", 90.0, 10.0)
            .unwrap_err()
            .to_string()
            .contains("before it is deployed"));

        manager
            .deploy_slot(
                "canary",
                RolloutSlot::Stable,
                &graph,
                "key",
                &serde_json::json!(null),
            )
            .unwrap();
        manager.update_canary_split("canary", 100.0, 0.0).unwrap();
        assert!(manager
            .update_canary_split("canary", 90.0, 10.0)
            .unwrap_err()
            .to_string()
            .contains("before it is deployed"));
        manager
            .deploy_slot(
                "canary",
                RolloutSlot::Canary,
                &graph,
                "key",
                &serde_json::json!(null),
            )
            .unwrap();
        manager.update_canary_split("canary", 80.0, 20.0).unwrap();
        let current = manager.get_rollout("canary").unwrap();
        let split = current.traffic_split.as_ref().unwrap();
        assert_eq!(split.stable_percentage, 80.0);
        assert_eq!(split.canary_percentage, 20.0);
        assert_eq!(current.slots.len(), 2);
        assert!(manager
            .update_canary_split("canary", 50.0, 60.0)
            .unwrap_err()
            .to_string()
            .contains("must total 100.0"));
        assert!(manager
            .update_canary_split("canary", -1.0, 101.0)
            .unwrap_err()
            .to_string()
            .contains("non-negative"));
        assert!(manager
            .update_canary_split("canary", f64::NAN, 0.0)
            .unwrap_err()
            .to_string()
            .contains("finite"));

        manager
            .activate_slot("canary", RolloutSlot::Canary)
            .unwrap();
        let active = manager.get_rollout("canary").unwrap();
        assert_eq!(active.active_slot, RolloutSlot::Canary);
        let split = active.traffic_split.as_ref().unwrap();
        assert_eq!(split.stable_percentage, 0.0);
        assert_eq!(split.canary_percentage, 100.0);

        assert_eq!(manager.rollback("canary").unwrap(), RolloutSlot::Stable);
        let rolled_back = manager.get_rollout("canary").unwrap();
        assert_eq!(rolled_back.active_slot, RolloutSlot::Stable);
        let split = rolled_back.traffic_split.as_ref().unwrap();
        assert_eq!(split.stable_percentage, 100.0);
        assert_eq!(split.canary_percentage, 0.0);
        assert!(rolled_back.receipt(RolloutSlot::Canary).is_some());
    }

    #[test]
    fn rollout_manager_refuses_mock_backend_without_recording_receipt() {
        let config = Config::default();
        let client: Arc<dyn BaalsClient> = Arc::new(MockBaalsClient::new(&config).unwrap());
        let backend = Arc::new(BaalsRolloutBackend::new(client));
        let manager = RolloutManager::new(&config, backend);
        assert!(manager.backend_is_mock());
        manager
            .create_rollout(
                "mock",
                "Mock",
                RolloutMode::BlueGreen,
                DeploymentConfig::for_replicas(1, 1, 2),
            )
            .unwrap();
        let error = manager
            .deploy_slot(
                "mock",
                RolloutSlot::Blue,
                &VisualGraph::new("MockGraph"),
                "key",
                &serde_json::json!(null),
            )
            .unwrap_err();
        assert!(
            error.to_string().contains("mock backend") && error.to_string().contains("Refusing"),
            "{error}"
        );
        assert!(manager.get_rollout("mock").unwrap().slots.is_empty());
    }

    #[test]
    fn rollout_state_roundtrips_and_rejects_corrupt_snapshots_without_clobbering_state() {
        let config = Config::default();
        let backend = Arc::new(RecordingBackend::new(false));
        let manager = RolloutManager::new(&config, backend.clone());
        manager
            .create_rollout(
                "canary",
                "Canary Release",
                RolloutMode::Canary,
                DeploymentConfig::for_replicas(2, 1, 4),
            )
            .unwrap();
        let graph = VisualGraph::new("CanaryGraph");
        let stable = manager
            .deploy_slot(
                "canary",
                RolloutSlot::Stable,
                &graph,
                "secret-key",
                &serde_json::json!(null),
            )
            .unwrap();
        let canary = manager
            .deploy_slot(
                "canary",
                RolloutSlot::Canary,
                &graph,
                "secret-key",
                &serde_json::json!(null),
            )
            .unwrap();
        manager.update_canary_split("canary", 80.0, 20.0).unwrap();

        let state = manager.export_state();
        assert_eq!(state.schema_version, ROLLOUT_STATE_SCHEMA);
        assert_eq!(state.rollouts.len(), 1);
        let encoded = serde_json::to_string_pretty(&state).unwrap();
        let decoded: RolloutState = serde_json::from_str(&encoded).unwrap();

        let restored_backend = Arc::new(RecordingBackend::new(false));
        let restored = RolloutManager::new(&config, restored_backend.clone());
        restored.load_state(&decoded).unwrap();
        let loaded = restored.get_rollout("canary").unwrap();
        assert_eq!(loaded.mode, RolloutMode::Canary);
        assert_eq!(loaded.active_slot, RolloutSlot::Stable);
        assert_eq!(loaded.slots.len(), 2);
        assert_eq!(loaded.receipt(RolloutSlot::Stable).unwrap(), &stable);
        assert_eq!(loaded.receipt(RolloutSlot::Canary).unwrap(), &canary);
        let split = loaded.traffic_split.as_ref().unwrap();
        assert_eq!(split.stable_percentage, 80.0);
        assert_eq!(split.canary_percentage, 20.0);
        assert_eq!(loaded.config.replicas, 2);
        assert_eq!(loaded.config.scaling.min_replicas, 1);
        assert_eq!(loaded.config.scaling.max_replicas, 4);

        restored
            .activate_slot("canary", RolloutSlot::Canary)
            .unwrap();
        let active = restored.get_rollout("canary").unwrap();
        assert_eq!(active.active_slot, RolloutSlot::Canary);
        assert_eq!(
            active.traffic_split.as_ref().unwrap().canary_percentage,
            100.0
        );

        let mut bad_schema = decoded.clone();
        bad_schema.schema_version = "canvas.rollout-state.v0".to_string();
        assert!(restored
            .load_state(&bad_schema)
            .unwrap_err()
            .to_string()
            .contains("Unsupported rollout state schema"));

        let mut duplicate = decoded.clone();
        duplicate.rollouts.push(decoded.rollouts[0].clone());
        assert!(restored
            .load_state(&duplicate)
            .unwrap_err()
            .to_string()
            .contains("Duplicate rollout id"));

        let mut bad_slot = decoded.clone();
        {
            let rollout = &mut bad_slot.rollouts[0];
            let receipt = rollout.slots.values().next().unwrap().clone();
            rollout.slots.insert("purple".to_string(), receipt);
        }
        assert!(restored
            .load_state(&bad_slot)
            .unwrap_err()
            .to_string()
            .contains("Unknown rollout slot"));

        let mut bad_split = decoded.clone();
        bad_split.rollouts[0]
            .traffic_split
            .as_mut()
            .unwrap()
            .stable_percentage = 70.0;
        assert!(restored
            .load_state(&bad_split)
            .unwrap_err()
            .to_string()
            .contains("must total 100.0"));

        let mut bad_receipt = decoded.clone();
        bad_receipt.rollouts[0]
            .slots
            .get_mut("stable")
            .unwrap()
            .rollout_id = "other".to_string();
        assert!(restored
            .load_state(&bad_receipt)
            .unwrap_err()
            .to_string()
            .contains("different rollout or slot"));

        let mut bad_backend = decoded.clone();
        bad_backend.rollouts[0]
            .slots
            .get_mut("stable")
            .unwrap()
            .compiler_backend = Some("mystery".to_string());
        assert!(restored
            .load_state(&bad_backend)
            .unwrap_err()
            .to_string()
            .contains("unknown compiler backend"));

        let mut missing_hash = decoded.clone();
        missing_hash.rollouts[0]
            .slots
            .get_mut("stable")
            .unwrap()
            .core_ir_hash = None;
        assert!(restored
            .load_state(&missing_hash)
            .unwrap_err()
            .to_string()
            .contains("has no CoreIR hash"));

        let mut wrong_hash = decoded.clone();
        wrong_hash.rollouts[0]
            .slots
            .get_mut("stable")
            .unwrap()
            .core_ir_hash = Some("not-a-sha256".to_string());
        assert!(restored
            .load_state(&wrong_hash)
            .unwrap_err()
            .to_string()
            .contains("invalid CoreIR hash"));

        let mut legacy_with_hash = decoded.clone();
        {
            let receipt = legacy_with_hash.rollouts[0]
                .slots
                .get_mut("stable")
                .unwrap();
            receipt.compiler_backend = Some("legacy".to_string());
        }
        assert!(restored
            .load_state(&legacy_with_hash)
            .unwrap_err()
            .to_string()
            .contains("legacy backend but records a CoreIR hash"));

        // Rejecting the corrupt variants above did not replace live state.
        let still_active = restored.get_rollout("canary").unwrap();
        assert_eq!(still_active.active_slot, RolloutSlot::Canary);
        assert_eq!(still_active.slots.len(), 2);

        let mut old_receipt_without_metadata = decoded.clone();
        {
            let receipt = old_receipt_without_metadata.rollouts[0]
                .slots
                .get_mut("stable")
                .unwrap();
            receipt.compiler_backend = None;
            receipt.core_ir_hash = None;
        }
        restored.load_state(&old_receipt_without_metadata).unwrap();

        // A receipt persisted before compiler metadata was added is accepted;
        // loading the snapshot restores its persisted active slot.
        let loaded_old = restored.get_rollout("canary").unwrap();
        assert_eq!(loaded_old.active_slot, RolloutSlot::Stable);
        assert_eq!(loaded_old.slots.len(), 2);
    }

    #[test]
    fn rollout_deploy_uses_unified_compiler_and_records_backend_metadata() {
        let config = Config::default();
        let backend = Arc::new(RecordingBackend::new(false));
        let manager = RolloutManager::new(&config, backend.clone());
        let fixture = |name: &str| {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests")
                .join("fixtures")
                .join(name);
            let content = std::fs::read_to_string(&path).unwrap();
            serde_json::from_str::<VisualGraph>(&content).unwrap()
        };
        let compiler = Compiler::new(&config).unwrap();

        manager
            .create_rollout(
                "coreir",
                "CoreIR Rollout",
                RolloutMode::BlueGreen,
                DeploymentConfig::for_replicas(1, 1, 2),
            )
            .unwrap();
        let coreir_graph = fixture("simple_arithmetic.json");
        let expected_coreir = compiler.compile_with_coreir(&coreir_graph).unwrap();
        assert_eq!(
            expected_coreir.metadata.get("backend").map(String::as_str),
            Some("coreir")
        );
        let receipt = manager
            .deploy_slot(
                "coreir",
                RolloutSlot::Blue,
                &coreir_graph,
                "secret-key",
                &serde_json::json!(null),
            )
            .unwrap();
        assert_eq!(receipt.compiler_backend.as_deref(), Some("coreir"));
        assert_eq!(
            receipt.core_ir_hash,
            expected_coreir.metadata.get("core_ir_hash").cloned()
        );
        assert_eq!(
            receipt.wasm_hash,
            hash_bytes_prefixed(&expected_coreir.wasm_bytes)
        );
        assert_eq!(receipt.wasm_size_bytes, expected_coreir.wasm_bytes.len());
        assert_eq!(
            backend.calls.lock().unwrap().last().unwrap().0,
            expected_coreir.wasm_bytes,
            "the deployed bytes are the unified CoreIR back-end output"
        );
        assert!(receipt.core_ir_hash.as_deref().is_some_and(|hash| hash
            .strip_prefix("sha256:")
            .is_some_and(|hex| hex.len() == 64 && hex.chars().all(|ch| ch.is_ascii_hexdigit()))));

        manager
            .create_rollout(
                "legacy",
                "Legacy Fallback Rollout",
                RolloutMode::BlueGreen,
                DeploymentConfig::for_replicas(1, 1, 2),
            )
            .unwrap();
        let legacy_graph = fixture("mixed_storage.json");
        let expected_legacy = compiler.compile_with_coreir(&legacy_graph).unwrap();
        assert_eq!(
            expected_legacy.metadata.get("backend").map(String::as_str),
            Some("legacy")
        );
        let receipt = manager
            .deploy_slot(
                "legacy",
                RolloutSlot::Blue,
                &legacy_graph,
                "secret-key",
                &serde_json::json!(null),
            )
            .unwrap();
        assert_eq!(receipt.compiler_backend.as_deref(), Some("legacy"));
        assert_eq!(receipt.core_ir_hash, None);
        assert_eq!(
            receipt.wasm_hash,
            hash_bytes_prefixed(&expected_legacy.wasm_bytes)
        );
        assert_eq!(
            backend.calls.lock().unwrap().last().unwrap().0,
            expected_legacy.wasm_bytes
        );
    }
}
