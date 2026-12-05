//! Zero-CocoaPods iOS native-island narrow state machine `AffinePaywall`: StoreKit 2 product
//! catalog, purchase state machine, and JWS envelope check.
//! (ShareExtension ingest runs atomically against SQLite in `crate::share_ingest`. Sign-in runs
//! in the shell through `crate::cloud`.)

use serde::{Deserialize, Serialize};

pub use crate::share_ingest::IOS_APP_GROUP_ID;

/// StoreKit 2 paywall narrow bridge state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaywallPhase {
    Idle,
    LoadingProducts,
    Ready,
    Purchasing,
    Verified,
    Pending,
    Cancelled,
    Failed,
}

/// StoreKit 2 product descriptor bridged from Swift `Product`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaywallProduct {
    pub product_id: String,
    pub display_name: String,
    pub display_price: String,
}

/// StoreKit 2 paywall state machine + JWS transaction verifier.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaywallStateMachine {
    pub phase: PaywallPhase,
    pub products: Vec<PaywallProduct>,
    pub active_product_id: Option<String>,
    pub verified_transaction_id: Option<String>,
    pub last_error: Option<String>,
}

impl Default for PaywallStateMachine {
    fn default() -> Self {
        Self {
            phase: PaywallPhase::Idle,
            products: Vec::new(),
            active_product_id: None,
            verified_transaction_id: None,
            last_error: None,
        }
    }
}

impl PaywallStateMachine {
    /// Exact `0.27.5` App Store Connect product allowlist (`PricingConfiguration.swift`).
    pub fn is_known_product_id(product_id: &str) -> bool {
        matches!(
            product_id,
            "app.affine.pro.Monthly" | "app.affine.pro.Annual" | "app.affine.pro.ai.Annual"
        )
    }

    /// Validates a compact 3-part JWS string (`header.payload.signature`) with non-empty segments.
    pub fn is_valid_jws_envelope(jws: &str) -> bool {
        let mut parts = jws.split('.');
        let (Some(h), Some(p), Some(s), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return false;
        };
        let valid_seg = |seg: &str| {
            !seg.is_empty()
                && seg
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        };
        valid_seg(h) && valid_seg(p) && valid_seg(s)
    }

    pub fn begin_load_products(&mut self) {
        self.phase = PaywallPhase::LoadingProducts;
        self.last_error = None;
    }

    pub fn set_products(&mut self, products: Vec<PaywallProduct>) -> Result<(), &'static str> {
        let filtered: Vec<PaywallProduct> = products
            .into_iter()
            .filter(|p| Self::is_known_product_id(&p.product_id))
            .collect();
        if filtered.is_empty() {
            self.phase = PaywallPhase::Failed;
            self.active_product_id = None;
            self.verified_transaction_id = None;
            self.last_error = Some("no allowlisted StoreKit products".to_string());
            return Err("no allowlisted StoreKit products");
        }
        self.products = filtered;
        if self.phase != PaywallPhase::Verified {
            self.phase = PaywallPhase::Ready;
        }
        self.last_error = None;
        Ok(())
    }

    pub fn begin_purchase(&mut self, product_id: &str) -> Result<(), &'static str> {
        if !Self::is_known_product_id(product_id) {
            return Err("unknown StoreKit product id");
        }
        self.active_product_id = Some(product_id.to_string());
        self.phase = PaywallPhase::Purchasing;
        self.last_error = None;
        Ok(())
    }

    pub fn complete_verified_transaction(
        &mut self,
        product_id: &str,
        transaction_id: &str,
        jws_representation: &str,
    ) -> Result<(), &'static str> {
        if !Self::is_known_product_id(product_id) {
            self.mark_failed("unknown StoreKit product id");
            return Err("unknown StoreKit product id");
        }
        if transaction_id.trim().is_empty() {
            self.mark_failed("empty transaction id");
            return Err("empty transaction id");
        }
        if !Self::is_valid_jws_envelope(jws_representation) {
            self.mark_failed("invalid JWS receipt envelope");
            return Err("invalid JWS receipt envelope");
        }
        self.active_product_id = Some(product_id.to_string());
        self.verified_transaction_id = Some(transaction_id.to_string());
        self.phase = PaywallPhase::Verified;
        self.last_error = None;
        Ok(())
    }

    pub fn mark_pending(&mut self) {
        self.verified_transaction_id = None;
        self.phase = PaywallPhase::Pending;
    }

    pub fn mark_cancelled(&mut self) {
        self.verified_transaction_id = None;
        self.active_product_id = None;
        self.phase = PaywallPhase::Cancelled;
    }

    pub fn mark_failed(&mut self, reason: &str) {
        self.verified_transaction_id = None;
        self.active_product_id = None;
        self.phase = PaywallPhase::Failed;
        self.last_error = Some(reason.to_string());
    }

    /// Clear all active entitlements (used when StoreKit 2 `currentEntitlements` is empty,
    /// when cache decode fails, or when a verified transaction update reports revocation/expiration).
    pub fn clear_entitlement(&mut self) {
        self.verified_transaction_id = None;
        self.active_product_id = None;
        self.last_error = None;
        self.phase = if self.products.is_empty() {
            PaywallPhase::Idle
        } else {
            PaywallPhase::Ready
        };
    }
}

/// Combined narrow-bridge state for the iOS native islands.
#[derive(Debug, Default)]
pub struct IosNativeIslandsState {
    pub paywall: PaywallStateMachine,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ios_paywall_island_keeps_allowlist_and_jws_invariants() {
        let mut islands = IosNativeIslandsState::default();

        // AffinePaywall 3-product allowlist, JWS validation, and clean failure state clearing.
        assert!(!PaywallStateMachine::is_known_product_id(
            "app.affine.pro.ai.Monthly"
        ));
        islands.paywall.begin_load_products();
        islands
            .paywall
            .set_products(vec![PaywallProduct {
                product_id: "app.affine.pro.Monthly".into(),
                display_name: "AFFiNE Pro Monthly".into(),
                display_price: "$9.99".into(),
            }])
            .expect("products");
        islands
            .paywall
            .begin_purchase("app.affine.pro.Monthly")
            .expect("begin purchase");
        assert!(
            islands
                .paywall
                .complete_verified_transaction("app.affine.pro.Monthly", "tx-1", "not-a-jws")
                .is_err()
        );
        assert_eq!(islands.paywall.phase, PaywallPhase::Failed);
        assert!(islands.paywall.verified_transaction_id.is_none());
        assert!(islands.paywall.active_product_id.is_none());

        islands
            .paywall
            .complete_verified_transaction(
                "app.affine.pro.Monthly",
                "tx-1",
                "eyJhbGciOiJFUzI1NiJ9.eyJzdWIiOiIxIn0.c2ln",
            )
            .expect("verified jws");
        assert_eq!(islands.paywall.phase, PaywallPhase::Verified);

        // Rejecting a subsequent unknown product must clear stale `verified_transaction_id`.
        assert!(
            islands
                .paywall
                .complete_verified_transaction(
                    "com.unknown.Item",
                    "tx-2",
                    "eyJhbGciOiJFUzI1NiJ9.eyJzdWIiOiIxIn0.c2ln",
                )
                .is_err()
        );
        assert_eq!(islands.paywall.phase, PaywallPhase::Failed);
        assert!(islands.paywall.verified_transaction_id.is_none());
        assert!(islands.paywall.active_product_id.is_none());

        islands.paywall.clear_entitlement();
        assert_eq!(islands.paywall.phase, PaywallPhase::Ready);
    }
}
