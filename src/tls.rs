//! Outbound TLS configuration.
//!
//! `reqwest` is built with `rustls-tls-webpki-roots-no-provider`, so a process
//! crypto provider must be installed before any HTTPS client is created. We
//! install rustls' aws-lc-rs provider, which supports TLS 1.3 hybrid
//! post-quantum key exchange (`X25519MLKEM768`) and prefers it by default.

use std::sync::Once;

static CRYPTO_PROVIDER: Once = Once::new();

/// Installs the process-wide aws-lc-rs rustls crypto provider (idempotent).
///
/// If another provider was already installed by the embedding application,
/// that provider is left in place.
pub fn ensure_crypto_provider() {
    CRYPTO_PROVIDER.call_once(|| {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    });
}

/// Returns a blocking reqwest client with the hybrid-PQ rustls provider installed.
pub fn blocking_client() -> reqwest::blocking::Client {
    ensure_crypto_provider();
    reqwest::blocking::Client::new()
}

/// Returns an async reqwest client with the hybrid-PQ rustls provider installed.
pub fn async_client() -> reqwest::Client {
    ensure_crypto_provider();
    reqwest::Client::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installs_aws_lc_rs_provider_with_post_quantum_kex() {
        ensure_crypto_provider();
        let provider = rustls::crypto::CryptoProvider::get_default().expect("provider installed");

        let kx_groups: Vec<String> = provider
            .kx_groups
            .iter()
            .map(|group| format!("{:?}", group.name()))
            .collect();
        assert!(
            kx_groups.iter().any(|name| name.contains("X25519MLKEM768")),
            "expected hybrid post-quantum key exchange, got {:?}",
            kx_groups
        );

        let cipher_suites: Vec<String> = provider
            .cipher_suites
            .iter()
            .map(|suite| format!("{:?}", suite.suite()))
            .collect();
        assert!(
            cipher_suites
                .iter()
                .any(|name| name.contains("TLS13_AES_256_GCM_SHA384")),
            "expected TLS 1.3 cipher suites, got {:?}",
            cipher_suites
        );
    }
}
