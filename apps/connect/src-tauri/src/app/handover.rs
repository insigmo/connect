//! A file handed over by a code, without making anybody a contact.

use std::{path::PathBuf, sync::PoisonError};

use connect_core::invite::Invite;
use connect_messenger::{GroupDraft, IncomingFile, OutgoingFile};

use super::{App, groups::parse_group};
use crate::{
    dto::{FileCodeDto, IncomingFileDto, OfferStateDto},
    error::Code,
    files,
};

/// What the code of a file starts with, so that it is not taken for an invite.
const FILE_LINK: &str = "connect://file/";

fn parse_code(link: &str) -> Result<Invite, Code> {
    let text = link.trim().strip_prefix(FILE_LINK).ok_or(Code::BadInvite)?;
    Ok(Invite::parse(text)?)
}

impl App {
    /// Offers a picked file and returns its code. The pick stays until the offer is
    /// withdrawn, because on a phone it is a copy that the offer reads.
    pub(crate) async fn offer_file(&self, token: String) -> Result<FileCodeDto, Code> {
        let mut picked = self.paths.outgoing(&[token])?;
        let OutgoingFile { path, name } = picked.pop().ok_or(Code::FileUnavailable)?;
        let code = self.messenger()?.offer_file(path, name).await?;
        Ok(FileCodeDto {
            link: format!("{FILE_LINK}{}", code.to_text()),
            expires_at: code.expires_at(),
        })
    }

    pub(crate) fn offer_state(&self, link: &str) -> Result<OfferStateDto, Code> {
        let code = parse_code(link)?;
        Ok(self.messenger()?.offer_state(&code).into())
    }

    pub(crate) fn withdraw_file(&self, link: &str, token: String) -> Result<(), Code> {
        let code = parse_code(link)?;
        self.messenger()?.withdraw_file(&code);
        self.paths.forget(&[token]);
        Ok(())
    }

    /// Asks whoever shows a code what their file is. It waits until it is taken or
    /// left.
    pub(crate) async fn ask_for_file(&self, link: &str) -> Result<IncomingFileDto, Code> {
        let code = parse_code(link)?;
        // Only one is looked at; the one before it is left.
        self.leave_file();
        let incoming = self.messenger()?.ask_for_file(&code).await?;
        let dto = IncomingFileDto {
            name: files::safe_name(incoming.name()),
            size: incoming.size(),
        };
        *self.incoming() = Some(incoming);
        Ok(dto)
    }

    pub(crate) fn leave_file(&self) {
        self.incoming().take();
    }

    /// Takes the file that was looked at into the saved messages, and returns their
    /// group. `folder` holds it on the way.
    pub(crate) async fn take_file(&self, folder: PathBuf) -> Result<String, Code> {
        let incoming = self.incoming().take().ok_or(Code::FileCodeDead)?;
        let name = files::safe_name(incoming.name());
        let path = incoming.take(&folder).await?;
        self.move_to_saved(path, name).await
    }

    fn incoming(&self) -> std::sync::MutexGuard<'_, Option<IncomingFile>> {
        self.incoming.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sends a file of the app's own to the saved messages, where the user finds it,
    /// and removes it here, because the messenger keeps a copy. Returns the group.
    pub(super) async fn move_to_saved(&self, path: PathBuf, name: String) -> Result<String, Code> {
        let sent = async {
            let saved = self.saved_messages().await?;
            let draft = GroupDraft {
                text: String::new(),
                files: vec![OutgoingFile {
                    path: path.clone(),
                    name,
                }],
                reply_to: None,
                quiet: true,
                channel: None,
            };
            let messenger = self.messenger()?;
            messenger.send_to_group(parse_group(&saved)?, draft).await?;
            Ok::<_, Code>(saved)
        }
        .await;
        // A copy that cannot be removed now goes at the next start.
        let _ = std::fs::remove_file(&path);
        sent
    }
}
