//! Calls in the history.

use connect_store::{
    CallOutcome, CallRecord, Change, Event, EventId, MessageRef, MessageStatus, OpenCall,
    PageStart, ReceiveOutcome, StoreError,
};

use super::{NOW, alice_and_bob, deliver, profile};

fn record(outcome: CallOutcome) -> CallRecord {
    CallRecord {
        video: true,
        outcome,
        duration: (outcome == CallOutcome::Answered).then_some(252),
    }
}

#[test]
fn calls_stand_between_the_messages() {
    let (mut alice, bob) = alice_and_bob();
    let to = bob.profile();
    alice.say(to, 1, "before");
    let call = record(CallOutcome::Answered);
    alice
        .store
        .add_call(&to, true, call, NOW, NOW + 300)
        .unwrap();
    alice.say(to, 2, "after");
    let mut alice = alice.reopen();

    let all = alice.conversation(to);
    let calls: Vec<_> = all.iter().map(|message| message.call).collect();
    assert_eq!(calls, [None, Some(call), None]);
    assert_eq!(all[1].reference.author, alice.profile());
    assert_eq!((all[1].sent_at, all[1].stored_at), (NOW, NOW + 300));
    assert!(all[1].content.text.is_empty());
    assert_eq!(alice.queue(to).len(), 2, "nothing about a call is sent");

    // Newest first, over all contacts, page by page.
    alice.approve(3);
    let missed = record(CallOutcome::Unanswered);
    let other = profile(3);
    alice
        .store
        .add_call(&other, false, missed, NOW, NOW)
        .unwrap();
    let list = alice.store.calls(None, 10).unwrap();
    let who: Vec<_> = list.iter().map(|call| call.contact).collect();
    assert_eq!(who, [other, to]);
    assert_eq!(alice.store.calls(None, 1).unwrap().len(), 1);
    let rest = alice.store.calls(Some(list[0].position), 10).unwrap();
    assert_eq!(rest, list[1..]);
}

#[test]
fn only_a_missed_call_is_unread() {
    let (mut alice, bob) = alice_and_bob();
    let from = bob.profile();
    let mut unread = |outgoing, outcome| {
        let before = alice.store.unread_count(&from).unwrap();
        let call = record(outcome);
        alice
            .store
            .add_call(&from, outgoing, call, NOW, NOW)
            .unwrap();
        alice.store.unread_count(&from).unwrap() - before
    };
    for outcome in [
        CallOutcome::Unanswered,
        CallOutcome::Busy,
        CallOutcome::Failed,
    ] {
        assert_eq!(unread(false, outcome), 1, "{outcome:?}");
        assert_eq!(unread(true, outcome), 0, "{outcome:?}");
    }
    for outcome in [CallOutcome::Answered, CallOutcome::Declined] {
        assert_eq!(unread(false, outcome), 0, "{outcome:?}");
    }

    let last = alice.conversation(from).pop().unwrap().position;
    assert_eq!(alice.store.mark_read(&from, last, NOW).unwrap(), 3);
    assert_eq!(alice.store.unread_count(&from).unwrap(), 0);
    assert!(alice.queue(from).is_empty(), "the caller is not told");
}

/// Even if the contact knew the id of a call, they could do nothing with it.
#[test]
fn nobody_can_change_a_call() {
    let (mut alice, mut bob) = alice_and_bob();
    let (a, b) = (alice.profile(), bob.profile());
    let call = record(CallOutcome::Unanswered);
    alice.store.add_call(&b, false, call, NOW, NOW).unwrap();
    alice.store.add_call(&b, true, call, NOW, NOW).unwrap();
    let before = alice.conversation(b);

    for message in &before {
        let target = message.reference;
        let edited = alice.store.edit_message(&b, target, "x".into(), NOW);
        let deleted = alice.store.delete_message(&b, target, NOW);
        let reacted = alice.store.react(&b, target, Some("+".into()), NOW);
        for refused in [edited, deleted, reacted] {
            assert!(matches!(refused, Err(StoreError::UnknownMessage)));
        }
    }
    let theirs = before[0].reference;
    let changes = [
        Change::Edit {
            target: theirs,
            revision: 1,
            text: "x".into(),
        },
        Change::Delete { target: theirs },
        Change::Reaction {
            target: theirs,
            revision: 1,
            reaction: Some("+".into()),
        },
        Change::Reaction {
            target: MessageRef {
                author: a,
                id: before[1].reference.id,
            },
            revision: 1,
            reaction: Some("+".into()),
        },
    ];
    for change in changes {
        let event = Event {
            id: EventId::generate().unwrap(),
            sent_at: NOW,
            change,
        };
        let outcome = alice.store.receive(&b, &event, NOW).unwrap();
        assert!(
            matches!(outcome, ReceiveOutcome::Rejected(_)),
            "{outcome:?}"
        );
        assert!(outcome.should_acknowledge());
    }
    assert_eq!(alice.conversation(b), before);

    bob.say(a, 1, "still works");
    assert_eq!(deliver(&mut bob, &mut alice), [ReceiveOutcome::Applied]);
}

#[test]
fn a_call_that_was_cut_off_by_a_restart_is_kept() {
    let (mut alice, bob) = alice_and_bob();
    let contact = bob.profile();
    assert!(!alice.store.close_open_call(NOW).unwrap());
    let cases = [
        (true, true, CallOutcome::Answered),
        (false, true, CallOutcome::Answered),
        (true, false, CallOutcome::Cancelled),
        (false, false, CallOutcome::Unanswered),
    ];
    for (outgoing, answered, outcome) in cases {
        let mut call = OpenCall {
            contact,
            outgoing,
            video: false,
            answered: false,
            started_at: NOW,
        };
        alice.store.save_open_call(&call).unwrap();
        call.answered = answered;
        alice.store.save_open_call(&call).unwrap();
        alice = alice.reopen();
        assert!(alice.store.close_open_call(NOW + 9).unwrap());
        assert!(!alice.store.close_open_call(NOW + 9).unwrap(), "once");
        let last = alice.conversation(contact).pop().unwrap();
        let expected = CallRecord {
            video: false,
            outcome,
            duration: None,
        };
        assert_eq!(last.call, Some(expected));
        let is_missed = last.status == MessageStatus::Delivered;
        assert_eq!(is_missed, outcome == CallOutcome::Unanswered);
    }

    // A call that ended properly leaves nothing behind.
    let open = OpenCall {
        contact,
        outgoing: true,
        video: true,
        answered: true,
        started_at: NOW,
    };
    alice.store.save_open_call(&open).unwrap();
    let call = record(CallOutcome::Answered);
    alice
        .store
        .add_call(&contact, true, call, NOW, NOW)
        .unwrap();
    assert!(!alice.store.close_open_call(NOW).unwrap());

    // Neither does a removed contact.
    alice.store.save_open_call(&open).unwrap();
    alice.store.remove_contact(&contact).unwrap();
    assert!(!alice.store.close_open_call(NOW).unwrap());
    let newest = alice.store.messages(&contact, PageStart::Newest, 1);
    assert!(matches!(newest, Err(StoreError::UnknownContact)));
}
