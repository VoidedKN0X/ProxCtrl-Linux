// SPDX-License-Identifier: GPL-3.0-only
pub mod cache;
pub mod guard;
pub mod keys;
pub mod lock;
pub mod prefs;
pub mod servers;
pub mod session;

/// The keyring, unlocked; an error when it can't be opened within 15 s (no Secret Service, an unlock
/// prompt nobody answers), so nothing waits on it for ever.
pub async fn keyring() -> Result<oo7::Keyring, ()> {
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        let kr = oo7::Keyring::new().await.map_err(|_| ())?;
        let _ = kr.unlock().await;
        Ok(kr)
    })
    .await
    .map_err(|_| ())?
}
