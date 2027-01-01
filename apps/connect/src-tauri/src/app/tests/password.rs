use zeroize::Zeroizing;

use super::*;
use crate::dto::ProtectionDto;

fn secret(password: &str) -> Zeroizing<String> {
    Zeroizing::new(password.into())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_password_keeps_the_profile_closed() {
    let (relays, _server) = relay().await;
    let phone = Computer::new("Ира", &relays).await;
    let short = phone.app.set_password(None, Some(secret("12345"))).await;
    assert_eq!(short, Err(Code::WeakPassword));
    let chosen = secret("correct horse");
    phone.app.set_password(None, Some(chosen)).await.unwrap();

    phone.app.stop().await;
    phone.app.start().await;
    assert_eq!(phone.app.status(), Status::Password);
    assert!(phone.app.overview().await.is_err());
    let wrong = phone.app.unlock(secret("correct hors")).await;
    assert_eq!(wrong, Err(Code::WrongPassword));
    phone.app.unlock(secret("correct horse")).await.unwrap();
    assert!(matches!(phone.app.status(), Status::Ready { .. }));
    let settings = phone.app.settings().await.unwrap();
    assert_eq!(settings.name, "Ира");
    let protected = ProtectionDto {
        password: true,
        panic: false,
    };
    assert_eq!(settings.protection, protected);

    // Locked while it runs, it only hides.
    phone.app.lock();
    assert_eq!(phone.app.status(), Status::Password);
    phone.app.unlock(secret("correct horse")).await.unwrap();
    assert!(matches!(phone.app.status(), Status::Ready { .. }));

    let wrong = Some(secret("wrong one"));
    let refused = phone.app.set_password(wrong, None).await;
    assert_eq!(refused, Err(Code::WrongPassword));
    let right = Some(secret("correct horse"));
    phone.app.set_password(right, None).await.unwrap();
    phone.app.stop().await;
    phone.app.start().await;
    assert!(matches!(phone.app.status(), Status::Ready { .. }));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_panic_password_wipes_the_profile() {
    let (relays, _server) = relay().await;
    let phone = Computer::new("Ира", &relays).await;
    let password = || secret("correct horse");
    let panic = || Some(secret("burn it all"));
    phone
        .app
        .set_password(None, Some(password()))
        .await
        .unwrap();
    let same = phone
        .app
        .set_panic_password(password(), Some(password()))
        .await;
    assert_eq!(same, Err(Code::SamePassword));
    phone
        .app
        .set_panic_password(password(), panic())
        .await
        .unwrap();
    assert!(phone.app.settings().await.unwrap().protection.panic);
    // A new password must not be the one that wipes.
    let same = phone.app.set_password(Some(password()), panic()).await;
    assert_eq!(same, Err(Code::SamePassword));

    phone.app.stop().await;
    phone.app.start().await;
    phone.app.unlock(secret("burn it all")).await.unwrap();

    assert_eq!(phone.app.status(), Status::New);
    let database = phone.dir.path().join("profile").join("messages.db");
    assert!(!database.exists());
    assert!(phone.storage.entries.lock().unwrap().is_empty());
    phone.app.create_profile("Ира".into()).await.unwrap();
    let nothing = ProtectionDto {
        password: false,
        panic: false,
    };
    assert_eq!(phone.app.settings().await.unwrap().protection, nothing);
}
