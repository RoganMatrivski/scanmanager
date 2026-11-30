//! iroh endpoint for a machine, using its machine key as the iroh key so the
//! ID registered with the manager is also its network address.

use iroh::endpoint::presets;
use iroh::{Endpoint, EndpointId, SecretKey};

use crate::identity::NodeKey;

/// Binds an iroh endpoint with this machine's key, reachable through the
/// public n0 relays and address lookup (no ports need opening).
pub async fn endpoint(key: &NodeKey, alpns: Vec<Vec<u8>>) -> eyre::Result<Endpoint> {
    let endpoint = Endpoint::builder(presets::N0)
        .secret_key(SecretKey::from_bytes(&key.to_bytes()))
        .alpns(alpns)
        .bind()
        .await?;
    Ok(endpoint)
}

/// Parses a machine ID (hex public key) into an iroh endpoint ID.
pub fn endpoint_id(machine_id: &str) -> eyre::Result<EndpointId> {
    let bytes = hex::decode(machine_id)?;
    let bytes: [u8; 32] = bytes
        .try_into()
        .map_err(|_| eyre::eyre!("machine ID must be 32 bytes of hex"))?;
    Ok(EndpointId::from_bytes(&bytes)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn machine_id_is_the_iroh_id() {
        let key = NodeKey::generate().unwrap();
        let secret = SecretKey::from_bytes(&key.to_bytes());
        assert_eq!(secret.public().to_string(), key.id().to_string());
        assert_eq!(endpoint_id(&key.id().to_string()).unwrap(), secret.public());
    }
}
