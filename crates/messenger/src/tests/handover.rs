//! A file for somebody who is not a contact.

use std::fs;

use connect_core::invite::Invite;
use connect_store::Store;

use super::{Phone, relay, until};
use crate::{Error, OfferState};

#[tokio::test(flavor = "multi_thread")]
async fn a_file_is_handed_over_by_a_code_without_a_contact() {
    let (relay, _server) = relay().await;
    let (giver, taker) = tokio::join!(Phone::new(1, "Alice", &relay), Phone::new(2, "Bob", &relay));
    let dir = tempfile::tempdir().unwrap();
    let (source, folder) = (dir.path().join("plan.pdf"), dir.path().join("taken"));
    // Larger than one piece.
    let content: Vec<u8> = (0..200_000_u32)
        .map(|i| u8::try_from(i % 253).unwrap())
        .collect();
    fs::write(&source, &content).unwrap();

    let code = giver
        .messenger
        .offer_file(source.clone(), "plan.pdf".into())
        .await
        .unwrap();
    let code = Invite::parse(&code.to_text()).unwrap();
    assert_eq!(giver.messenger.offer_state(&code), OfferState::Waiting);
    // Looking at it and leaving takes nothing.
    let seen = taker.messenger.ask_for_file(&code).await.unwrap();
    assert_eq!((seen.name(), seen.size()), ("plan.pdf", 200_000));
    drop(seen);
    until("the code to be free again", async || {
        giver.messenger.offer_state(&code) == OfferState::Waiting
    })
    .await;
    let coming = taker.messenger.ask_for_file(&code).await.unwrap();
    let path = coming.take(&folder).await.unwrap();
    assert_eq!(fs::read(&path).unwrap(), content);
    until("the delivery", async || {
        giver.messenger.offer_state(&code) == OfferState::Delivered
    })
    .await;

    // A code works once, and nobody has become a contact.
    let again = taker.messenger.ask_for_file(&code).await;
    assert!(matches!(again, Err(Error::FileCode(_))), "{again:?}");
    for phone in [&giver, &taker] {
        let contacts = phone.messenger.read(Store::contacts).await.unwrap();
        assert!(contacts.is_empty());
        let requests = phone.messenger.read(Store::contact_requests).await;
        assert!(requests.unwrap().requests().is_empty());
    }

    // A withdrawn code leads nowhere, and a file that has changed does not arrive.
    let code = giver
        .messenger
        .offer_file(source.clone(), "plan.pdf".into())
        .await
        .unwrap();
    giver.messenger.withdraw_file(&code);
    assert_eq!(giver.messenger.offer_state(&code), OfferState::Gone);
    assert!(taker.messenger.ask_for_file(&code).await.is_err());
    let code = giver
        .messenger
        .offer_file(source.clone(), "plan.pdf".into())
        .await
        .unwrap();
    fs::write(&source, vec![0; content.len()]).unwrap();
    let coming = taker.messenger.ask_for_file(&code).await.unwrap();
    assert!(coming.take(&folder).await.is_err());
    let left: Vec<_> = fs::read_dir(&folder).unwrap().collect();
    assert_eq!(left.len(), 1, "nothing of the broken one stays");
}
