//! Contacts who have both moved to other devices.

use connect_net::{Beacon, BeaconKey, Bootstrap};
use connect_store::Store;
use n0_mainline::Testnet;

use super::{alice_and_bob, device_key, profile_key, relay, until};

#[tokio::test(flavor = "multi_thread")]
async fn contacts_who_have_both_moved_find_each_other() {
    let (relay, _server) = relay().await;
    let table = Testnet::new(5).await.unwrap();
    let nodes = Bootstrap::Nodes(table.bootstrap.clone());
    let (mut alice, mut bob) = alice_and_bob(&relay).await;
    for phone in [&mut alice, &mut bob] {
        phone.beacon = Some(nodes.clone());
        phone.restart().await;
    }
    let (alice_id, bob_id) = (alice.id(), bob.id());
    // While they are connected, each tells the other how to find them.
    until("what finds the other", async || {
        let of_bob = alice.write(move |store: &mut Store| store.contact_beacon(&bob_id));
        let of_alice = bob.write(move |store: &mut Store| store.contact_beacon(&alice_id));
        of_bob.await.is_some() && of_alice.await.is_some()
    })
    .await;

    tokio::join!(alice.stop(), bob.stop());
    (alice.device, alice.generation) = (11, 2);
    (bob.device, bob.generation) = (12, 2);
    bob.start().await;
    // Bob's note is there before Alice looks for it.
    let reader = Beacon::start(&nodes).unwrap();
    let pointer = BeaconKey::derive(&profile_key(2).secret_bytes(), &alice_id).pointer();
    let moved_to = device_key(12, &relay).node_id();
    until("the note of the new device", async || {
        let found = reader.find(&pointer).await;
        found.is_some_and(|address| address.node() == moved_to)
    })
    .await;

    alice.start().await;
    alice.say(bob_id, "где ты?").await;
    until("the message", async || {
        bob.texts(alice_id).await == ["где ты?"]
    })
    .await;
    assert!(alice.messenger.is_online(&bob_id));
}
