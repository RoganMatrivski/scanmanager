//! Server side of the release protocol (`scanmanager_core::ingest::RELEASE_ALPN`):
//! a worker sends the 32-byte hash of a file it has safely stored; the client
//! lets the file go and answers `RELEASE_OK`.

use std::sync::Arc;

use iroh::endpoint::Connection;
use iroh::protocol::{AcceptError, ProtocolHandler};
use iroh_blobs::Hash;
use scanmanager_core::ingest::RELEASE_OK;

use crate::app::App;

#[derive(Debug, Clone)]
pub struct ReleaseProtocol(pub Arc<App>);

impl ProtocolHandler for ReleaseProtocol {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let (mut send, mut recv) = connection.accept_bi().await?;
        let message = recv.read_to_end(64).await.map_err(AcceptError::from_err)?;
        let Ok(bytes) = <[u8; 32]>::try_from(message.as_slice()) else {
            connection.close(1u32.into(), b"expected a 32-byte hash");
            return Ok(());
        };
        let hash = Hash::from_bytes(bytes);
        tracing::debug!(%hash, from = %connection.remote_id(), "Release request");

        if let Err(e) = self.0.release(hash).await {
            tracing::error!(%hash, "Release failed: {e:#}");
            connection.close(2u32.into(), b"release failed");
            return Ok(());
        }
        send.write_all(&[RELEASE_OK]).await.map_err(AcceptError::from_err)?;
        send.finish().map_err(AcceptError::from_err)?;
        connection.closed().await;
        Ok(())
    }
}
