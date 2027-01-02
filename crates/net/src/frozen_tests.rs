//! What installed versions put on the wire and on disk, byte for byte.
//!
//! The values were recorded from version 0.1.29, before the transport of this
//! crate was replaced. Installed apps speak exactly this: a difference here cuts
//! them off from new ones, or a device from its own identity. So do not correct a
//! value that no longer fits, correct the code, or give the format a new number.

use std::{fmt::Write, net::Ipv4Addr, time::Duration};

use connect_core::{
    identity::{DeviceRecord, InviteAddressProof, ProfileKey},
    invite::{Invite, InviteSecret},
};
use iroh::{
    RelayMode,
    endpoint::{RecvStream, presets},
};
use tokio::time::timeout;

use crate::{
    ALPN, BeaconKey, Config, DeviceKey, Endpoint, FILE_ALPN, FileHeader, INVITE_ALPN, Introduction,
    InviteKey, MEMBER_ALPN, MOVE_ALPN, PROVEN_ALPN, PeerAddress, Relays,
    beacon::open,
    connection::{CLOSE_DONE, CLOSE_REFUSED, write_frame},
    endpoint::PROOF_LABEL,
    file_handover::{AskWire, RECEIVED, SEND},
    invite_endpoint::{ReplyWire, RequestWire, decode, encode},
    member_link::OpeningWire,
    transport::{DEVICE, LOCAL_SERVICE, NEW_DEVICE, STRANGERS},
};

const SOON: Duration = Duration::from_secs(10);

const RECORD: &str = "018a88e3dd7409f195fd52db2d3cba5d72ca6709bf1d94121bf3748801b40f6f5c8139770ea87d175f56a35466c34c7ecccb8d8a91b4ee37a25df60f5b8fc9b3940780e2cfaa06ceaa8c27c38f721e115a93eca16c5f9681d866486b5a57681e6c071e651f006a5a1e85bc9b17e94b19543fe0d04c56ebd9836eb3797253b513195150d23b8308";
const PROOF: &str = "018a88e3dd7409f195fd52db2d3cba5d72ca6709bf1d94121bf3748801b40f6f5ced4928c628d1c2c6eae90338905995612959273a5c63f93636c14614ac8737d1f0c12613d632d9c6aa58c6347e85478c703084dcd31164d4d124eabb2484443233f734170560f357dce437986b3512bb9349af68ad4e8d6637bf82251036b903";
const INTRODUCTION: &str = "8701018a88e3dd7409f195fd52db2d3cba5d72ca6709bf1d94121bf3748801b40f6f5c8139770ea87d175f56a35466c34c7ecccb8d8a91b4ee37a25df60f5b8fc9b3940780e2cfaa06ceaa8c27c38f721e115a93eca16c5f9681d866486b5a57681e6c071e651f006a5a1e85bc9b17e94b19543fe0d04c56ebd9836eb3797253b513195150d23b8308021668747470733a2f2f72656c61792e6578616d706c652f1b68747470733a2f2f6f746865722e6578616d706c653a383434332f";
const ADDRESS: &str = "AYE5dw6ofRdfVqNUZsNMfszLjYqRtO43ol32D1uPybOUAhZodHRwczovL3JlbGF5LmV4YW1wbGUvG2h0dHBzOi8vb3RoZXIuZXhhbXBsZTo4NDQzLwIAwAACB9EiASABDbgAAAAAAAAAAAAAAAHSIg";
const INVITE: &str = "connect://invite/AoqI4910CfGV_VLbLTy6XXLKZwm_HZQSG_N0iAG0D29c7UkoxijRwsbq6QM4kFmVYSlZJzpcY_k2NsFGFKyHN9EBFmh0dHBzOi8vcmVsYXkuZXhhbXBsZS9HFIRMkSDJzmD3h8QwrxswAQBXdkVhAzsWp-Me7TKybC3L-bq1eTfOOp0WmW9-3sNWh5A5daf-6sisA0HbF0kvqj3kEsR1GV4naADWieA_90IH";
const POINTER: &str = "1dadf19ed2e8e79f05644feb47a9892291b8b9781cf959ffc11de045c19ed54f61268487044c8da4f025f0a95d6f5d5dd0a7a22a5f93c735d4baa969042e0442";
const NOTE: &str = "25a966009e50c3f3a0bf18ccebaab7f2a84e7fff29813a4d949c374a4f1cd05269473bc5c463dbeca8936af41d9ed46e1e587af7cac35ff47f76821fe8dc1a8eb2ed36636fa90d30406c06667b189c71ba4e2c233c75c3fca1b3948a95dc1ecbe5380ef9317fc23654a8f480fa83e2b51e3e935a012c98afd30a15d3b45582a79e5fe13d73a0c0bcbb888823763271a5b283482413844d83fb6307";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut text, byte| {
        write!(text, "{byte:02x}").unwrap();
        text
    })
}

fn unhex(text: &str) -> Vec<u8> {
    let digits = text.as_bytes().chunks_exact(2);
    let byte = |pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap();
    digits.map(byte).collect()
}

fn profile() -> ProfileKey {
    ProfileKey::from_secret_bytes(&[1; 32])
}

fn device() -> DeviceKey {
    DeviceKey::from_secret_bytes(&[2; 32])
}

fn record() -> DeviceRecord {
    DeviceRecord::issue(&profile(), device().node_id(), 7, 1_700_000_000)
}

fn proof() -> InviteAddressProof {
    let address = InviteKey::from_secret_bytes(&[3; 32]).address();
    InviteAddressProof::issue(&profile(), address)
}

fn introduction() -> Introduction {
    let relays = ["https://relay.example/", "https://other.example:8443/"];
    let relays = relays.map(|url| url.parse().unwrap());
    Introduction::new(record(), relays.into())
}

fn address() -> PeerAddress {
    let direct = ["192.0.2.7:4433", "[2001:db8::1]:4434"];
    PeerAddress::new(
        device().node_id(),
        introduction().address().relays().to_vec(),
        direct.map(|addr| addr.parse().unwrap()).into(),
    )
}

#[test]
fn the_names_of_the_protocols() {
    // The preferred one first.
    assert_eq!(DEVICE.alpns, [&b"connect/2"[..], b"connect/1"]);
    assert_eq!(
        STRANGERS.alpns,
        [
            &b"connect-invite/1"[..],
            b"connect-member/1",
            b"connect-file/1"
        ]
    );
    assert_eq!(NEW_DEVICE.alpns, [b"connect-move/1"]);
    assert_eq!(ALPN, b"connect/1");
    assert_eq!(PROVEN_ALPN, b"connect/2");
    assert_eq!(INVITE_ALPN, b"connect-invite/1");
    assert_eq!(MEMBER_ALPN, b"connect-member/1");
    assert_eq!(FILE_ALPN, b"connect-file/1");
    assert_eq!(MOVE_ALPN, b"connect-move/1");
    assert_eq!(PROOF_LABEL, b"connect/quantum-proof");
    assert_eq!(
        (CLOSE_DONE.into_inner(), CLOSE_REFUSED.into_inner()),
        (0, 1)
    );
    assert_eq!(LOCAL_SERVICE, "connect-p2p");
}

#[test]
fn a_stored_key_is_still_the_same_device() {
    assert_eq!(*device().secret_bytes(), [2; 32]);
    assert_eq!(
        hex(device().node_id().as_bytes()),
        "8139770ea87d175f56a35466c34c7ecccb8d8a91b4ee37a25df60f5b8fc9b394"
    );
    let invite = InviteKey::from_secret_bytes(&[3; 32]);
    assert_eq!(*invite.secret_bytes(), [3; 32]);
    assert_eq!(
        hex(invite.address().as_bytes()),
        "ed4928c628d1c2c6eae90338905995612959273a5c63f93636c14614ac8737d1"
    );
}

#[test]
fn what_a_device_says_about_itself() {
    assert_eq!(hex(&record().encode()), RECORD);
    assert_eq!(hex(&proof().encode()), PROOF);
    assert_eq!(DeviceRecord::decode(&unhex(RECORD)), Ok(record()));
}

#[test]
fn the_text_of_an_address() {
    assert_eq!(address().to_string(), ADDRESS);
    assert_eq!(ADDRESS.parse(), Ok(address()));
}

#[test]
fn an_invite_that_was_sent_long_ago() {
    let invite = Invite::parse(INVITE).unwrap();
    assert_eq!(invite.issuer(), profile().public());
    assert_eq!(invite.address(), proof().address());
    assert_eq!(invite.relay_hint(), Some("https://relay.example/"));
    assert_eq!(invite.to_link(), INVITE);
}

#[test]
fn contact_requests_and_their_answers() {
    let secret = || InviteSecret::from_bytes([4; 16]);
    let request = RequestWire {
        secret: secret(),
        proof: &proof().encode(),
        name: "Ада",
    };
    let secret_hex = "04".repeat(16);
    let request = hex(&encode(&request).unwrap());
    assert_eq!(request, format!("{secret_hex}8101{PROOF}06d090d0b4d0b0"));
    assert_eq!(hex(&encode(&ReplyWire::Waiting).unwrap()), "00");
    let approved = ReplyWire::Approved(introduction().to_wire());
    assert_eq!(
        hex(&encode(&approved).unwrap()),
        format!("01{INTRODUCTION}")
    );
    let bytes = unhex(INTRODUCTION);
    let read = Introduction::from_wire(&decode(&bytes).unwrap(), profile().public());
    assert_eq!(read.unwrap(), introduction());

    let opening = OpeningWire {
        proof: &[5, 6],
        greeting: b"hello",
    };
    assert_eq!(hex(&encode(&opening).unwrap()), "0205060568656c6c6f");

    let ask = AskWire { secret: secret() };
    assert_eq!(hex(&encode(&ask).unwrap()), secret_hex);
    let header = FileHeader {
        name: "a.txt".into(),
        size: 300,
        hash: [7; 32],
    };
    let hash = "07".repeat(32);
    let header = hex(&encode(&header).unwrap());
    assert_eq!(header, format!("05612e747874ac02{hash}"));
    assert_eq!((SEND, RECEIVED), (&b"send"[..], &b"received"[..]));
}

#[test]
fn the_note_in_the_public_table() {
    let friend = ProfileKey::from_secret_bytes(&[8; 32]).public();
    let pointer = BeaconKey::derive(&[9; 32], &friend).pointer().to_bytes();
    assert_eq!(hex(&pointer), POINTER);
    let key = pointer.first_chunk::<32>().unwrap();
    let secret = pointer.last_chunk::<32>().unwrap();
    let text = open(secret, key, &unhex(NOTE)).unwrap();
    let text = String::from_utf8(text).unwrap();
    assert_eq!(text.parse(), Ok(address().without_direct()));
}

/// Reads a stream to its end as an app would that knows nothing of this crate.
async fn raw(mut stream: RecvStream) -> Vec<u8> {
    timeout(SOON, stream.read_to_end(1024))
        .await
        .unwrap()
        .unwrap()
}

/// The roles of the streams and the bytes on them. The other side is bare QUIC.
#[tokio::test]
async fn the_bytes_on_the_streams() {
    let key = device();
    let settings = Config {
        bind: vec![(Ipv4Addr::LOCALHOST, 0).into()],
        ..Config::new(Relays::None)
    };
    let endpoint = Endpoint::bind(key, &profile(), &record(), settings)
        .await
        .unwrap();
    let other_key = DeviceKey::from_secret_bytes(&[10; 32]);
    let other_record = DeviceRecord::issue(&profile(), other_key.node_id(), 8, 1_700_000_001);
    let other = iroh::Endpoint::builder(presets::Minimal)
        .secret_key(other_key.into_inner())
        .relay_mode(RelayMode::Disabled)
        .clear_ip_transports()
        .bind_addr((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
        .bind()
        .await
        .unwrap();

    let address = endpoint.address().to_iroh();
    let dial = async {
        let conn = other.connect(address, ALPN).await.unwrap();
        let (mut stream, answer) = conn.open_bi().await.unwrap();
        let sent = other_record.encode();
        stream
            .write_all(&u32::try_from(sent.len()).unwrap().to_be_bytes())
            .await
            .unwrap();
        stream.write_all(&sent).await.unwrap();
        stream.finish().unwrap();
        (conn, raw(answer).await)
    };
    let accept = async { endpoint.accept().await.unwrap().accept().await };
    let (conn, (bare, answer)) = tokio::join!(accept, dial);
    let conn = conn.unwrap();
    let length = format!("{:08x}", RECORD.len() / 2);
    assert_eq!(hex(&answer), format!("{length}{RECORD}"));

    conn.send_message(b"text").await.unwrap();
    let message = raw(bare.accept_uni().await.unwrap()).await;
    assert_eq!(hex(&message), "0000000474657874");
    conn.send_signal(b"ring").await.unwrap();
    let (_back, signal) = bare.accept_bi().await.unwrap();
    assert_eq!(hex(&raw(signal).await), "0000000472696e67");

    let mut stream = bare.open_uni().await.unwrap();
    write_frame(&mut stream, b"back").await.unwrap();
    assert_eq!(conn.recv_message().await.unwrap(), b"back");
    let (mut stream, _back) = bare.open_bi().await.unwrap();
    stream.write_all(b"\0\0\0\x03now").await.unwrap();
    stream.finish().unwrap();
    assert_eq!(conn.recv_signal().await.unwrap(), b"now");

    // A datagram has nothing around it.
    let datagram = async {
        loop {
            conn.send_datagram(&b"media"[..]).unwrap();
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::select! {
        received = timeout(SOON, bare.read_datagram()) => {
            assert_eq!(received.unwrap().unwrap(), &b"media"[..]);
        }
        () = datagram => unreachable!(),
    }
    // What an app says that closes the connection.
    conn.close();
    let closed = timeout(SOON, bare.closed()).await.unwrap();
    let iroh::endpoint::ConnectionError::ApplicationClosed(closed) = closed else {
        panic!("{closed:?}");
    };
    assert_eq!((closed.error_code, closed.reason.len()), (CLOSE_DONE, 0));
    endpoint.close().await;
    other.close().await;
}

/// Prints the values of this file anew, for a format with a new number:
/// `cargo test -p connect-net -- --ignored --nocapture record_the_values`.
#[test]
#[ignore = "checks nothing"]
fn record_the_values() {
    let friend = ProfileKey::from_secret_bytes(&[8; 32]).public();
    let key = BeaconKey::derive(&[9; 32], &friend);
    let pointer = key.pointer().to_bytes();
    let text = address().without_direct().to_string();
    let note = crate::beacon::seal(
        pointer.last_chunk().unwrap(),
        pointer.first_chunk().unwrap(),
        text.as_bytes(),
    );
    let relay = Some("https://relay.example/".to_owned());
    let invite = Invite::permanent(&profile(), proof().address(), relay, None).unwrap();
    let request = RequestWire {
        secret: InviteSecret::from_bytes([4; 16]),
        proof: &proof().encode(),
        name: "Ада",
    };
    println!("NODE {}", hex(device().node_id().as_bytes()));
    println!("INVITE_ADDRESS {}", hex(proof().address().as_bytes()));
    println!("RECORD {}", hex(&record().encode()));
    println!("PROOF {}", hex(&proof().encode()));
    println!("REQUEST {}", &hex(&encode(&request).unwrap())[32..]);
    let introduction = encode(&introduction().to_wire()).unwrap();
    println!("INTRODUCTION {}", hex(&introduction));
    println!("ADDRESS {}", address());
    println!("INVITE {}", invite.to_link());
    println!("POINTER {}", hex(&pointer));
    println!("NOTE {}", hex(&note.unwrap()));
}
