//! iroh endpoint for a machine, using its machine key as the iroh key so the
//! ID registered with the manager is also its network address.

use iroh::endpoint::presets;
use iroh::{Endpoint, EndpointId, SecretKey};

use crate::identity::NodeKey;

/// Binds an iroh endpoint with this machine's key, reachable through the
/// public n0 relays and address lookup (no ports need opening).
///
/// `port` fixes the IPv4 UDP port (otherwise random). Open it to the internet
/// on a machine with a public IP and peers connect to it directly instead of
/// through a relay, whatever NAT they sit behind.
pub async fn endpoint(
    key: &NodeKey,
    alpns: Vec<Vec<u8>>,
    port: Option<u16>,
) -> eyre::Result<Endpoint> {
    let mut builder = Endpoint::builder(presets::N0)
        .secret_key(SecretKey::from_bytes(&key.to_bytes()))
        .alpns(alpns);
    if let Some(port) = port {
        builder = builder
            .bind_addr(std::net::SocketAddr::from(([0, 0, 0, 0], port)))
            .map_err(|e| eyre::eyre!("IROH_PORT {port}: {e}"))?;
    }
    let endpoint = builder.bind().await.map_err(|e| {
        eyre::eyre!(
            "binding the iroh endpoint{}: {e}",
            match port {
                Some(p) => format!(" on UDP port {p} (in use?)"),
                None => String::new(),
            }
        )
    })?;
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

    #[tokio::test]
    async fn binds_the_fixed_port() {
        let port = std::net::UdpSocket::bind("0.0.0.0:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let key = NodeKey::generate().unwrap();
        let ep = endpoint(&key, vec![], Some(port)).await.unwrap();
        assert!(
            ep.bound_sockets()
                .iter()
                .any(|a| a.is_ipv4() && a.port() == port),
            "{:?}",
            ep.bound_sockets()
        );
        // a second endpoint on the same port fails with a readable error
        let err = endpoint(&NodeKey::generate().unwrap(), vec![], Some(port))
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains(&format!("UDP port {port}")),
            "{err}"
        );
        ep.close().await;
    }
}
