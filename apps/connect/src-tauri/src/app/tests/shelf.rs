//! What makes the conversations convenient, between two whole apps.

use std::fs;

use super::*;
use crate::app::shelf::ShelfDto;

#[tokio::test(flavor = "multi_thread")]
async fn drafts_and_pins_survive_the_end_of_the_app() {
    let mut computer = Computer::new("Ира", &Relays::None).await;
    assert_eq!(computer.app.shelf().await, Ok(ShelfDto::default()));
    let shelf = ShelfDto {
        pinned: vec!["b".into(), "a".into()],
        drafts: [("a".to_owned(), "почти".to_owned())].into(),
        ..ShelfDto::default()
    };
    computer.app.save_shelf(&shelf).await.unwrap();
    computer.app.stop().await;
    computer.start_again().await;
    assert_eq!(computer.app.shelf().await, Ok(shelf));
}

#[tokio::test(flavor = "multi_thread")]
async fn it_is_known_when_somebody_was_online_and_that_they_write() {
    let (relays, _server) = relay().await;
    let (mut host, guest) = tokio::join!(
        Computer::new("Ира", &relays),
        Computer::new("Олег", &relays)
    );
    let (host_id, guest_id) = introduce(&host, &guest).await;
    until("the connection", async || {
        guest.app.overview().await.unwrap().people[0].online
            && host.app.overview().await.unwrap().people[0].online
    })
    .await;

    guest.app.tell_typing(&host_id).unwrap();
    let typing = AppEvent::Typing {
        contact: guest_id.clone(),
    };
    let heard = async { while host.events.recv().await.expect("the app runs") != typing {} };
    timeout(LIMIT, heard).await.expect("nobody writes");

    let before = now();
    guest.app.stop().await;
    let person = async || host.app.overview().await.unwrap().people.remove(0);
    until("the absence", async || !person().await.online).await;
    until("the time", async || person().await.seen_at >= Some(before)).await;
    // It is still known after a new start.
    let seen = person().await.seen_at;
    host.app.stop().await;
    host.start_again().await;
    let known = host.app.overview().await.unwrap().people.remove(0);
    assert_eq!(known.seen_at, seen);
    host.app.remove_contact(&guest_id).await.unwrap();
    assert!(host.app.state().last_seen.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_muted_conversation_gives_no_notice() {
    let (relays, _server) = relay().await;
    let (mut host, guest) = tokio::join!(
        Computer::new("Ира", &relays),
        Computer::new("Олег", &relays)
    );
    let (host_id, guest_id) = introduce(&host, &guest).await;
    host.app.set_visible(false);
    let mute = |muted: Vec<String>| ShelfDto {
        muted,
        ..ShelfDto::default()
    };
    host.app
        .save_shelf(&mute(vec![guest_id.clone()]))
        .await
        .unwrap();
    guest.say(&host_id, "тихо").await;
    until("the first message", async || {
        host.texts(&guest_id).await.len() == 1
    })
    .await;
    // The look for news has a pause of its own. What comes after it is heard again.
    sleep(Duration::from_secs(1)).await;
    host.app.save_shelf(&mute(Vec::new())).await.unwrap();
    guest.say(&host_id, "громко").await;
    let first_notice = async {
        loop {
            if let Some(AppEvent::Notice { notice }) = host.events.recv().await {
                return notice;
            }
        }
    };
    let notice = timeout(LIMIT, first_notice).await.expect("no notice");
    assert_eq!(notice.text.as_deref(), Some("громко"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pasted_picture_is_shown_sent_and_passed_on() {
    let (relays, _server) = relay().await;
    let (host, guest) = tokio::join!(
        Computer::new("Ира", &relays),
        Computer::new("Олег", &relays)
    );
    let (host_id, guest_id) = introduce(&host, &guest).await;
    let content = b"\x89PNG\r\n\x1a\n a screenshot".to_vec();
    let folder = host.dir.path().join("outgoing");
    let pasted = host
        .app
        .paste(folder.clone(), "снимок.png".into(), content.clone())
        .await
        .unwrap();
    assert_eq!(
        (pasted.name.as_str(), pasted.size),
        ("снимок.png", content.len() as u64)
    );
    // The user sees it before it is sent.
    let shown = host.app.picture(&pasted.token, None).await.unwrap();
    let (kind, shown) = (shown.kind, shown.content);
    assert!(kind == "image/png" && shown == content);

    let mut message = draft("");
    message.files = vec![pasted.token.clone()];
    host.app.send(&guest_id, message).await.unwrap();
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
    assert!(host.app.picture(&pasted.token, None).await.is_none());

    let arrived = async || {
        let message = guest.conversation(&host_id).await.pop();
        message.filter(|message| message.files[0].state == FileStateDto::Present)
    };
    until("the picture", async || arrived().await.is_some()).await;
    let file = arrived().await.unwrap().files.remove(0);

    // The guest passes it on, here to where it came from.
    let again = guest.app.pick_stored(&file.hash, &file.name).await.unwrap();
    assert_eq!((again.name.as_str(), again.size), ("снимок.png", file.size));
    let mut message = draft("");
    message.files = vec![again.token];
    guest.app.send(&host_id, message).await.unwrap();
    until("the same picture", async || {
        let last = host.conversation(&guest_id).await.pop().unwrap();
        !last.reference.mine && last.files[0].hash == file.hash
    })
    .await;
    // The stored one is still there.
    assert!(guest.app.picture(&file.hash, None).await.is_some());
    let unknown = guest.app.pick_stored(&"0".repeat(64), "x").await;
    assert!(unknown.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sticker_is_kept_sent_and_taken_away() {
    let (relays, _server) = relay().await;
    let (host, guest) = tokio::join!(
        Computer::new("Ира", &relays),
        Computer::new("Олег", &relays)
    );
    let (_, guest_id) = introduce(&host, &guest).await;
    let source = host.dir.path().join("кот.bin");
    std::fs::write(&source, b"GIF89a and more").unwrap();
    let picked = host.app.pick(vec![source.clone()]).await.unwrap().remove(0);
    host.app.add_sticker(&picked.token).await.unwrap();
    std::fs::write(&source, b"no picture").unwrap();
    assert_eq!(
        host.app.add_sticker(&picked.token).await,
        Err(Code::NotSticker)
    );

    let names = host.app.stickers().await.unwrap();
    assert_eq!(names.len(), 1);
    let address = format!("sticker-{}", names[0]);
    let shown = host.app.picture(&address, None).await.unwrap();
    assert_eq!(shown.kind, "image/gif");

    let sticker = host.app.pick_sticker(&names[0]).unwrap();
    assert_eq!(sticker.name, address);
    let mut message = draft("");
    message.files = vec![sticker.token];
    host.app.send(&guest_id, message).await.unwrap();

    host.app.remove_sticker(&names[0]).unwrap();
    assert!(host.app.stickers().await.unwrap().is_empty());
    assert_eq!(
        host.app.remove_sticker("../messages.db"),
        Err(Code::FileUnavailable)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pin_is_shared_and_a_quiet_message_says_so() {
    let (relays, _server) = relay().await;
    let (mut host, guest) = tokio::join!(
        Computer::new("Ира", &relays),
        Computer::new("Олег", &relays)
    );
    let (host_id, guest_id) = introduce(&host, &guest).await;
    host.app.set_visible(false);
    let mut quiet = draft("без звука");
    quiet.quiet = true;
    guest.app.send(&host_id, quiet).await.unwrap();
    let heard = async {
        loop {
            if let Some(AppEvent::Notice { notice }) = host.events.recv().await {
                return notice;
            }
        }
    };
    let notice = timeout(LIMIT, heard).await.expect("no notice");
    assert!(notice.quiet);

    let pinned = async |computer: &Computer| {
        let overview = serde_json::to_value(computer.app.overview().await.unwrap()).unwrap();
        overview["people"][0]["pinned"]["text"].clone()
    };
    let start = PageStartDto::Newest;
    let shown = host.app.messages(&guest_id, start, 1).await.unwrap();
    let id = serde_json::to_value(shown).unwrap()[0]["id"].clone();
    let message: ReferenceDto =
        serde_json::from_value(serde_json::json!({ "mine": false, "id": id })).unwrap();
    host.app
        .pin_message(&guest_id, Some(&message))
        .await
        .unwrap();
    assert_eq!(pinned(&host).await, "без звука");
    until("the pin", async || pinned(&guest).await == "без звука").await;
    guest.app.pin_message(&host_id, None).await.unwrap();
    until("no pin", async || pinned(&host).await.is_null()).await;
}
