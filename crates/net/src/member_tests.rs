//! Members of a group who are no contacts, over a local relay.

use std::time::Duration;

use connect_core::identity::{InviteAddressProof, ProfileKey};
use iroh::{test_utils::run_relay_server, tls::CaTlsConfig};
use tokio::time::timeout;

use crate::{
    CloseReason, ConnectError, ContactError, InviteEndpoint, InviteKey, MAX_MESSAGE_LEN,
    MemberLink, ReceivedLink, RelayUrl, Relays, Stranger,
};

const SOON: Duration = Duration::from_secs(20);

struct Member {
    endpoint: InviteEndpoint,
    proof: InviteAddressProof,
}

async fn member(relay: &RelayUrl) -> Member {
    let profile = ProfileKey::generate().unwrap();
    let key = InviteKey::generate();
    let proof = InviteAddressProof::issue(&profile, key.address());
    let relays = Relays::Urls(vec![relay.clone()]);
    let trusted = Some(CaTlsConfig::insecure_skip_verify());
    let endpoint = InviteEndpoint::bind_with(key, &proof, relays, SOON, trusted);
    let endpoint = endpoint.await.unwrap();
    assert!(endpoint.wait_for_relay(SOON).await);
    Member { endpoint, proof }
}

impl Member {
    async fn receive(&self) -> ReceivedLink {
        let incoming = timeout(SOON, self.endpoint.receive()).await.unwrap();
        match incoming.unwrap().meet().await.unwrap() {
            Stranger::Member(link) => link,
            Stranger::Request(_) => panic!("this is no request"),
            Stranger::File(_) => panic!("nobody here asks for a file"),
        }
    }

    async fn connect(&self, to: &Self, relays: &[String]) -> Result<MemberLink, ContactError> {
        let connecting = self.endpoint.connect_member(&to.proof, relays, b"hello");
        timeout(SOON, connecting).await.unwrap()
    }
}

#[tokio::test]
async fn members_talk_through_a_relay_and_see_no_address() {
    let (_map, relay, _server) = run_relay_server().await.unwrap();
    let (one, two) = tokio::join!(member(&relay), member(&relay));
    let hint = [relay.to_string()];
    let accept = async {
        let received = two.receive().await;
        assert_eq!(received.profile(), one.proof.profile());
        assert_eq!(received.address(), one.proof.address());
        assert_eq!(received.greeting(), b"hello");
        received.accept().await.unwrap()
    };
    let (there, here) = tokio::join!(one.connect(&two, &hint), accept);
    let there = there.unwrap();
    assert_eq!(there.profile(), two.proof.profile());
    // More than a stranger could send.
    let large = vec![7; MAX_MESSAGE_LEN];
    let talk = async {
        for (from, to) in [(&there, &here), (&here, &there)] {
            let (sent, received) = tokio::join!(from.send_message(&large), to.recv_message());
            sent.unwrap();
            assert_eq!(received.unwrap(), large);
        }
    };
    timeout(SOON, talk).await.unwrap();
    for link in [&there, &here] {
        let paths = link.inner.iroh().unwrap().paths();
        assert!(paths.iter().all(|path| path.remote_addr().is_relay()));
    }
    there.close();
    let closed = timeout(SOON, here.closed()).await.unwrap();
    assert_eq!(closed, CloseReason::ByPeer);
}

#[tokio::test]
async fn nobody_is_let_in_by_themselves_or_led_to_a_foreign_relay() {
    let (_map, relay, _server) = run_relay_server().await.unwrap();
    let (one, two) = tokio::join!(member(&relay), member(&relay));
    let refuse = async { two.receive().await.refuse() };
    let (refused, ()) = tokio::join!(one.connect(&two, &[]), refuse);
    assert!(matches!(
        refused,
        Err(ContactError::Connection(ConnectError::Closed(
            CloseReason::Refused
        )))
    ));
    let foreign = ["https://relay.example.org/".to_owned(), "x".to_owned()];
    let unknown = one.connect(&two, &foreign).await;
    assert!(matches!(unknown, Err(ContactError::UnknownRelay)));
}
