//! A group of three apps, two of which do not know each other.

use serde_json::{Value, json};

use super::*;
use crate::app::groups::{RulesInput, StrokeDto};

impl Computer {
    /// The only group, as the interface gets it.
    async fn group(&self) -> Option<Value> {
        let overview = serde_json::to_value(self.app.overview().await.unwrap()).unwrap();
        overview["groups"].get(0).cloned()
    }

    async fn group_conversation(&self, group: &str) -> Vec<Value> {
        let start = PageStartDto::Newest;
        let messages = self
            .app
            .group_messages(group, None, start, 50)
            .await
            .unwrap();
        let shown = serde_json::to_value(messages).unwrap();
        shown.as_array().unwrap().clone()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn strangers_talk_in_a_group() {
    let (relays, _server) = relay().await;
    let (ira, oleg, vera) = tokio::join!(
        Computer::new("Ира", &relays),
        Computer::new("Олег", &relays),
        Computer::new("Вера", &relays)
    );
    let (_, oleg_id) = introduce(&ira, &oleg).await;
    let (_, vera_id) = introduce(&ira, &vera).await;
    let members = [oleg_id.clone(), vera_id.clone()];
    let group = ira.app.create_group("Поход".into(), &members).await;
    let group = group.unwrap();
    let empty = ira.app.create_group(" ".into(), &[]).await;
    assert_eq!(empty, Err(Code::InvalidName));
    for guest in [&oleg, &vera] {
        until("the invitation", async || guest.group().await.is_some()).await;
        let shown = guest.group().await.unwrap();
        assert_eq!(shown["standing"], "invited");
        assert_eq!(shown["invitedBy"][0]["name"], "Ира");
        let early = guest.app.send_to_group(&group, draft("рано")).await;
        assert_eq!(early, Err(Code::NotInGroup));
        guest.app.join_group(&group).await.unwrap();
    }
    oleg.app
        .send_to_group(&group, draft("Кто за?"))
        .await
        .unwrap();
    until("the message", async || {
        vera.group_conversation(&group).await.len() == 1
    })
    .await;
    let received = vera.group_conversation(&group).await.remove(0);
    assert_eq!(received["text"], "Кто за?");
    let author = json!({ "id": oleg_id, "name": "Олег" });
    assert_eq!(received["author"], author);
    assert!(!vera.is_contact(&oleg_id).await);

    let id = received["id"].as_str().unwrap();
    let thumb = Some("👍".to_owned());
    vera.app.react_in_group(&group, id, thumb).await.unwrap();
    let foreign = vera.app.edit_in_group(&group, id, "x".into()).await;
    assert_eq!(foreign, Err(Code::UnknownMessage));
    until("the reaction and both receipts", async || {
        let own = oleg.group_conversation(&group).await.remove(0);
        own["received"] == 2 && own["reactions"][0]["author"]["id"] == json!(vera_id)
    })
    .await;
    let recipients = oleg.app.group_recipients(&group, id).await.unwrap();
    assert_eq!(recipients.len(), 2);

    let denied = oleg.app.remove_from_group(&group, &vera_id).await;
    assert_eq!(denied, Err(Code::NotAllowed));
    let early = vera.app.delete_group(&group).await;
    assert_eq!(early, Err(Code::StillInGroup));
    vera.app.leave_group(&group).await.unwrap();
    vera.app.delete_group(&group).await.unwrap();
    assert_eq!(vera.group().await, None);
    until("two members", async || {
        let shown = oleg.group().await.unwrap();
        shown["members"].as_array().unwrap().len() == 2
    })
    .await;
    let unknown = vera.app.group_gaps("nonsense").await;
    assert_eq!(unknown.err(), Some(Code::UnknownGroup));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_rules_of_a_group_reach_everyone_and_bind_them() {
    let (relays, _server) = relay().await;
    let (ira, oleg) = tokio::join!(
        Computer::new("Ира", &relays),
        Computer::new("Олег", &relays)
    );
    let (_, oleg_id) = introduce(&ira, &oleg).await;
    let group = ira
        .app
        .create_group("Поход".into(), std::slice::from_ref(&oleg_id))
        .await;
    let group = group.unwrap();
    until("the invitation", async || oleg.group().await.is_some()).await;
    oleg.app.join_group(&group).await.unwrap();
    let rules = |words: &[&str]| RulesInput {
        words: words.iter().map(|&word| word.to_owned()).collect(),
        welcome: " Здравствуйте ".to_owned(),
        channels: vec![" Еда ".to_owned(), "Еда".to_owned()],
        ..RulesInput::default()
    };
    let denied = oleg.app.set_group_rules(&group, rules(&[])).await;
    assert_eq!(denied, Err(Code::NotAllowed));
    ira.app
        .set_group_rules(&group, rules(&["казино", " "]))
        .await
        .unwrap();
    until("the rules", async || {
        let shown = oleg.group().await.unwrap();
        shown["rules"]["words"] == json!(["казино"])
    })
    .await;
    assert_eq!(
        oleg.group().await.unwrap()["rules"]["welcome"],
        "Здравствуйте"
    );
    assert_eq!(
        oleg.group().await.unwrap()["rules"]["channels"],
        json!(["Еда"])
    );
    let mut soup = draft("суп");
    soup.channel = Some("Еда".to_owned());
    oleg.app.send_to_group(&group, soup).await.unwrap();
    until("the channel", async || {
        let start = PageStartDto::Newest;
        let food = Some("Еда".to_owned());
        let found = ira.app.group_messages(&group, food, start, 10).await;
        let found = serde_json::to_value(found.unwrap()).unwrap();
        found[0]["text"] == "суп" && found[0]["channel"] == "Еда"
    })
    .await;
    let refused = oleg.app.send_to_group(&group, draft("Казино тут")).await;
    assert_eq!(refused, Err(Code::WordAgainstRules));
    oleg.app
        .send_to_group(&group, draft("привет"))
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_saved_for_oneself_stays_alone() {
    let (relays, _server) = relay().await;
    let (ira, oleg) = tokio::join!(
        Computer::new("Ира", &relays),
        Computer::new("Олег", &relays)
    );
    let (_, oleg_id) = introduce(&ira, &oleg).await;
    assert!(ira.group().await.is_none(), "made before it was wanted");
    let (first, second) = tokio::join!(ira.app.saved_messages(), ira.app.saved_messages());
    let saved = first.unwrap();
    assert_eq!(second, Ok(saved.clone()));
    let shown = ira.group().await.unwrap();
    assert_eq!(shown["saved"], true);
    assert_eq!(shown["members"].as_array().unwrap().len(), 1);

    let refused = ira.app.add_to_group(&saved, &oleg_id).await;
    assert_eq!(refused, Err(Code::NotAllowed));
    ira.app
        .send_to_group(&saved, draft("на память"))
        .await
        .unwrap();
    let kept = ira.group_conversation(&saved).await.remove(0);
    assert_eq!(kept["text"], "на память");
    assert_eq!(kept["delivery"], "delivered");
    assert!(oleg.group().await.is_none(), "reached somebody else");
}

#[tokio::test(flavor = "multi_thread")]
async fn both_see_what_either_draws_on_the_board() {
    let (relays, _server) = relay().await;
    let (ira, oleg) = tokio::join!(
        Computer::new("Ира", &relays),
        Computer::new("Олег", &relays)
    );
    let (_, oleg_id) = introduce(&ira, &oleg).await;
    let group = ira
        .app
        .create_group("Поход".into(), &[oleg_id])
        .await
        .unwrap();
    until("the invitation", async || oleg.group().await.is_some()).await;
    oleg.app.join_group(&group).await.unwrap();
    let line = |color| StrokeDto {
        color,
        width: 10,
        points: vec![(10, 20), (300, 400)],
    };
    ira.app.draw_on_board(&group, line(1)).await.unwrap();
    oleg.app.draw_on_board(&group, line(2)).await.unwrap();
    let colors = async |computer: &Computer| {
        let board = computer.app.group_board(&group).await.unwrap();
        let mut colors: Vec<_> = board.iter().map(|s| (s.color, s.mine)).collect();
        colors.sort_unstable();
        colors
    };
    until("both lines on both sides", async || {
        colors(&ira).await == [(1, true), (2, false)]
            && colors(&oleg).await == [(1, false), (2, true)]
    })
    .await;

    // One takes the other's line off.
    let board = oleg.app.group_board(&group).await.unwrap();
    let theirs = board.iter().find(|s| !s.mine).unwrap().id.clone();
    oleg.app
        .erase_from_board(&group, vec![theirs])
        .await
        .unwrap();
    until("one line on both sides", async || {
        colors(&ira).await == [(2, false)] && colors(&oleg).await == [(2, true)]
    })
    .await;
    let refused = ira.app.draw_on_board(&group, line(200)).await;
    assert!(refused.is_err(), "{refused:?}");
    // No message came of it.
    assert!(oleg.group_conversation(&group).await.is_empty());
}
