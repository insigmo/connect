//! Text search in Russian and English.

use connect_store::{MessageContent, Period, StoreError};

use crate::{NOW, Person, alice_and_bob, attachment, deliver, id, profile};

fn found(person: &Person, query: &str) -> Vec<String> {
    let messages = person.store.search(query, None, None, 50).unwrap();
    messages.into_iter().map(|m| m.content.text).collect()
}

#[test]
fn letter_case_does_not_matter_in_russian_and_english() {
    let (mut alice, _) = alice_and_bob();
    alice.say(profile(2), 1, "Встретимся у ЁЛКИ завтра");
    alice.say(profile(2), 2, "See you at the Christmas TREE");
    let russian = ["Встретимся у ЁЛКИ завтра"];
    let english = ["See you at the Christmas TREE"];

    for query in ["ВСТРЕТИМСЯ", "встретимся", "ёлки", "елки", "Ёлки завтра"]
    {
        assert_eq!(found(&alice, query), russian, "{query}");
    }
    for query in ["tree", "CHRISTMAS", "christmas tree", "tree see", "chris"] {
        assert_eq!(found(&alice, query), english, "{query}");
    }
    for query in ["лка", "mas", "tree завтра", "дерево"] {
        assert!(found(&alice, query).is_empty(), "{query}");
    }
}

#[test]
fn letters_with_separate_marks_are_found() {
    let (mut alice, _) = alice_and_bob();
    let name = "Мои\u{306} отчет_2026.pdf";
    let content = MessageContent {
        attachments: vec![attachment(name)],
        ..MessageContent::default()
    };
    alice
        .store
        .send_message(&profile(2), id(1), content, NOW)
        .unwrap();
    for query in ["мой", "мои\u{306}", "отчёт", "2026", "отчет_2026.pdf"] {
        assert_eq!(found(&alice, query).len(), 1, "{query}");
    }
    // `й` is a letter of its own.
    assert!(found(&alice, "мои").is_empty());
}

#[test]
fn special_characters_in_a_query_are_harmless() {
    let (mut alice, _) = alice_and_bob();
    alice.say(profile(2), 1, "rock and roll");
    for query in [
        "",
        " ",
        "\"",
        "*",
        "\0",
        "👍",
        "body:",
        "-",
        "(",
        "^",
        "NEAR(",
        "' OR 1",
        "rock NOT roll",
    ] {
        assert!(found(&alice, query).is_empty(), "{query:?}");
    }
    for query in ["rock\0roll", "\"rock", "rock*", "(roll) and rock", "ro-"] {
        assert_eq!(found(&alice, query).len(), 1, "{query:?}");
    }
    assert!(found(&alice, &"word ".repeat(100_000)).is_empty());
}

#[test]
fn edited_and_deleted_text_is_no_longer_found() {
    let (mut alice, mut bob) = alice_and_bob();
    let edited = alice.say(profile(2), 1, "old words");
    let deleted = alice.say(profile(2), 2, "unwanted words");
    deliver(&mut alice, &mut bob);
    alice
        .store
        .edit_message(&profile(2), edited, "new phrase".into(), NOW)
        .unwrap();
    alice
        .store
        .delete_message(&profile(2), deleted, NOW)
        .unwrap();
    deliver(&mut alice, &mut bob);
    for person in [&alice, &bob] {
        assert!(found(person, "words").is_empty());
        assert_eq!(found(person, "phrase"), ["new phrase"]);
    }
}

#[test]
fn an_edit_that_came_first_is_what_is_found() {
    let (mut alice, mut bob) = alice_and_bob();
    let target = alice.say(profile(2), 1, "old words");
    alice
        .store
        .edit_message(&profile(2), target, "new phrase".into(), NOW)
        .unwrap();
    for event in alice.queue(profile(2)).iter().rev() {
        let _ = bob.store.receive(&profile(1), event, NOW).unwrap();
        assert!(found(&bob, "words").is_empty());
    }
    assert_eq!(found(&bob, "phrase"), ["new phrase"]);
}

#[test]
fn results_come_in_pages_and_can_be_limited_to_a_contact() {
    let (mut alice, _) = alice_and_bob();
    alice.approve(3);
    for number in 0..5 {
        alice.say(profile(2), number, &format!("bob {number}"));
        alice.say(profile(3), number, &format!("carol, not bob {number}"));
    }
    let bob = profile(2);
    let first = alice.store.search("bob", Some(&bob), None, 3).unwrap();
    let texts: Vec<_> = first.iter().map(|m| m.content.text.as_str()).collect();
    assert_eq!(texts, ["bob 4", "bob 3", "bob 2"]);
    let rest = alice
        .store
        .search("bob", Some(&bob), Some(first[2].position), 3)
        .unwrap();
    assert_eq!(rest.len(), 2);
    assert_eq!(found(&alice, "bob").len(), 10);
    assert!(matches!(
        alice.store.search("bob", Some(&profile(9)), None, 3),
        Err(StoreError::UnknownContact)
    ));
}

#[test]
fn a_period_narrows_the_search_and_alone_lists_everything_of_it() {
    const DAY: u64 = 86_400;
    let (mut alice, _) = alice_and_bob();
    for (number, text, at) in [(1, "first day", NOW), (2, "second day", NOW + DAY)] {
        let content = MessageContent::text(text);
        alice
            .store
            .send_message(&profile(2), id(number), content, at)
            .unwrap();
    }
    let texts = |query: &str, since, until| {
        let period = Period { since, until };
        let found = alice.store.search_within(query, None, period, None, 10);
        let found = found.unwrap().into_iter();
        found
            .map(|message| message.content.text)
            .collect::<Vec<_>>()
    };

    assert_eq!(texts("day", None, Some(NOW + DAY)), ["first day"]);
    assert_eq!(texts("", Some(NOW + DAY), None), ["second day"]);
    assert_eq!(texts("", Some(NOW), None), ["second day", "first day"]);
    assert!(texts("first", Some(NOW + DAY), None).is_empty());
    assert!(texts("", None, None).is_empty());
    assert!(texts("?!", Some(NOW), None).is_empty());
}
