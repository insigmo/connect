//! A file handed over by a code.

use super::{Computer, relay, until};
use crate::{
    dto::{OfferStateDto, PageStartDto},
    error::Code,
};
use std::fs;

#[tokio::test(flavor = "multi_thread")]
async fn a_file_taken_by_its_code_ends_up_in_the_saved_messages() {
    let (relays, _server) = relay().await;
    let ira = Computer::new("Ира", &relays).await;
    let oleg = Computer::new("Олег", &relays).await;
    let path = ira.dir.path().join("смета.pdf");
    fs::write(&path, b"what is to be paid").unwrap();
    let picked = ira.app.pick(vec![path]).await.unwrap().remove(0);

    let code = ira.app.offer_file(picked.token.clone()).await.unwrap();
    assert!(code.link.starts_with("connect://file/"), "{}", code.link);
    // It is no invite.
    assert_eq!(
        oleg.app.read_invite(&code.link).await.unwrap_err(),
        Code::BadInvite
    );
    assert_eq!(
        ira.app.ask_for_file(&code.link).await.unwrap_err(),
        Code::OwnInvite
    );

    let seen = oleg.app.ask_for_file(&code.link).await.unwrap();
    assert_eq!((seen.name.as_str(), seen.size), ("смета.pdf", 18));
    let saved = oleg
        .app
        .take_file(oleg.dir.path().join("copies"))
        .await
        .unwrap();
    until("the delivery", async || {
        ira.app.offer_state(&code.link).unwrap() == OfferStateDto::Delivered
    })
    .await;

    let messages = oleg
        .app
        .group_messages(&saved, None, PageStartDto::Newest, 10)
        .await
        .unwrap();
    let messages = serde_json::to_value(messages).unwrap();
    assert_eq!(messages[0]["files"][0]["name"], "смета.pdf");
    let left = fs::read_dir(oleg.dir.path().join("copies"))
        .unwrap()
        .count();
    assert_eq!(left, 0, "no copy is left outside of the store");
    for computer in [&ira, &oleg] {
        let overview = computer.app.overview().await.unwrap();
        assert!(overview.people.is_empty() && overview.requests.is_empty());
    }

    // The code was good for once, and a withdrawn one is good for nothing.
    assert_eq!(
        oleg.app.ask_for_file(&code.link).await.unwrap_err(),
        Code::FileCodeDead
    );
    ira.app.withdraw_file(&code.link, picked.token).unwrap();
    assert_eq!(
        ira.app.offer_state(&code.link).unwrap(),
        OfferStateDto::Gone
    );
}
