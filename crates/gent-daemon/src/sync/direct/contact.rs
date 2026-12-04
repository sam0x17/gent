use super::*;
use iroh::endpoint::{AfterHandshakeOutcome, EndpointHooks};

// A hint to reconcile the ordered configuration, never a policy decision at
// the recipient. No node identity, revision or configuration is disclosed.
const SUSPENDED: u32 = 0x474e01;
const NOTICE: &[u8] = b"peer recorded suspension; refresh signed configuration";

#[derive(Debug)]
pub(super) struct Contact(std::sync::Weak<Mutex<Store>>);

impl Contact {
    pub(super) fn new(store: &SharedStore) -> Self {
        Self(Arc::downgrade(store))
    }
}

impl EndpointHooks for Contact {
    async fn after_handshake(&self, conn: &Connection) -> AfterHandshakeOutcome {
        let endpoint = conn.remote_id();
        let generic = AfterHandshakeOutcome::Reject {
            error_code: 1u32.into(),
            reason: b"unrecognized node".to_vec(),
        };
        let Some(store) = self.0.upgrade() else {
            return generic;
        };
        match local(store, move |s| s.note_configuration_contact(endpoint)).await {
            Ok(true) => AfterHandshakeOutcome::Reject {
                error_code: SUSPENDED.into(),
                reason: NOTICE.to_vec(),
            },
            // Data admission still checks current membership, advertised route
            // and service authority when dispatching each application operation.
            Ok(false) => AfterHandshakeOutcome::Accept,
            Err(_) => generic,
        }
    }
}
