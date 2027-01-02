//! What the user can do with groups.

use std::{fs::File, sync::mpsc::sync_channel};

use connect_core::{
    content_store::{ContentHash, ContentStore, OwnerId},
    group_log::{EntryHash, GroupId},
    identity::ProfileId,
};
use connect_store::{
    Attachment, GroupContent, GroupRules, GroupSigner, Position, Store, StoreError, Stroke,
    UnusedGroupFiles,
};

use crate::{
    Error, Event, Messenger, OutgoingFile,
    context::now,
    files::{group_owner_id, new_message_owner_id},
};

/// A message to send to a group.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct GroupDraft {
    /// The text, or the caption of the files.
    pub text: String,
    /// Files in the order in which to show them.
    pub files: Vec<OutgoingFile>,
    /// The message that this one answers.
    pub reply_to: Option<EntryHash>,
    /// It is to make no sound where it arrives.
    pub quiet: bool,
    /// The channel it is written in.
    pub channel: Option<String>,
}

impl GroupDraft {
    /// A message that is only text.
    #[must_use]
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }
}

/// Shows no text, which is private.
impl std::fmt::Debug for GroupDraft {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GroupDraft")
            .field("files", &self.files.len())
            .finish_non_exhaustive()
    }
}

/// Entries of one member that somebody says to have and this device has not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GroupGap {
    /// Who wrote them.
    pub author: ProfileId,
    /// How many there are. Only a claim: whoever says so may be wrong.
    pub count: u64,
}

impl Messenger {
    /// Makes a group and adds these contacts to it. They take part once they agree.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Store::create_group`] and [`Store::add_group_member`], or
    /// another [`Error`]. If only somebody could not be added, the group is there without
    /// them.
    pub async fn create_group(
        &self,
        name: String,
        members: Vec<ProfileId>,
    ) -> Result<GroupId, Error> {
        let context = self.context.clone();
        let group = self
            .write(move |store| store.create_group(&context.signer(), name, context.card(), now()))
            .await?;
        self.context.reporter.report(Event::GroupsChanged);
        for member in members {
            self.add_to_group(group, member).await?;
        }
        Ok(group)
    }

    /// Changes something in a group and gets it on its way. The user is active, so an
    /// earlier failure to reach the members does not count.
    async fn change_group<T: Send + 'static>(
        &self,
        group: GroupId,
        change: impl FnOnce(&mut Store, &GroupSigner<'_>) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, Error> {
        let context = self.context.clone();
        let changed = self
            .write(move |store| {
                let changed = change(store, &context.signer())?;
                // The change is stored already, so this must not turn it into a failure.
                let _ = store.retry_group_now(&group);
                Ok(changed)
            })
            .await?;
        self.context.group_changed(group);
        Ok(changed)
    }

    /// Adds a contact to a group. They take part once they agree, and see the messages
    /// that this device does not have yet and all later ones.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Store::add_group_member`] or another [`Error`].
    pub async fn add_to_group(&self, group: GroupId, contact: ProfileId) -> Result<(), Error> {
        self.change_group(group, move |store, signer| {
            store.add_group_member(signer, &group, contact, now())
        })
        .await
    }

    /// Removes a member from a group.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Store::remove_group_member`] or another [`Error`].
    pub async fn remove_from_group(&self, group: GroupId, member: ProfileId) -> Result<(), Error> {
        self.change_group(group, move |store, signer| {
            store.remove_group_member(signer, &group, member, now())
        })
        .await
    }

    /// Makes a member an administrator, or takes that back.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Store::set_group_admin`] or another [`Error`].
    pub async fn set_group_admin(
        &self,
        group: GroupId,
        member: ProfileId,
        is_admin: bool,
    ) -> Result<(), Error> {
        self.change_group(group, move |store, signer| {
            store.set_group_admin(signer, &group, member, is_admin, now())
        })
        .await
    }

    /// Gives a group another name.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Store::rename_group`] or another [`Error`].
    pub async fn rename_group(&self, group: GroupId, name: String) -> Result<(), Error> {
        self.change_group(group, move |store, signer| {
            store.rename_group(signer, &group, name, now())
        })
        .await
    }

    /// Agrees to an invitation. From now on all members learn the owner's name and an
    /// address that leads through a relay. Only contacts learn the IP address, as before.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Store::join_group`] or another [`Error`].
    pub async fn join_group(&self, group: GroupId) -> Result<(), Error> {
        let card = self.context.card();
        self.change_group(group, move |store, signer| {
            store.join_group(signer, &group, card, now())
        })
        .await?;
        self.context.reporter.report(Event::GroupsChanged);
        self.context.greet_members().await
    }

    /// Leaves a group or declines an invitation.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Store::leave_group`] or another [`Error`].
    pub async fn leave_group(&self, group: GroupId) -> Result<(), Error> {
        self.change_group(group, move |store, signer| {
            store.leave_group(signer, &group, now())
        })
        .await?;
        self.context.reporter.report(Event::GroupsChanged);
        Ok(())
    }

    /// Deletes a group that the owner has left from this device, with its messages and
    /// files.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Store::delete_group`] or another [`Error`].
    pub async fn delete_group(&self, group: GroupId) -> Result<(), Error> {
        let unused = self.write(move |store| store.delete_group(&group)).await?;
        self.context.release_group_files(group, unused);
        self.context.reporter.report(Event::GroupsChanged);
        Ok(())
    }

    /// Stores a message and gives it to every member who is online. The others get it
    /// from whoever has it when they come.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Files`] or [`Error::Io`] if a file cannot be read or copied, the
    /// errors of [`Store::send_group_message`] or another [`Error`]. Nothing is sent then.
    pub async fn send_to_group(
        &self,
        group: GroupId,
        draft: GroupDraft,
    ) -> Result<EntryHash, Error> {
        self.context.check_active()?;
        let GroupDraft {
            text,
            files: outgoing,
            reply_to,
            quiet,
            channel,
        } = draft;
        // The name of the message is known only when it is signed, and what is signed names
        // the files. Until then something else has to keep them.
        let keeper = new_message_owner_id()?;
        let attachments = if outgoing.is_empty() {
            Vec::new()
        } else {
            let keeper = keeper.clone();
            let import = move |files: &mut ContentStore| import(files, &keeper, outgoing);
            self.context.files.run(import).await??
        };
        let hashes: Vec<ContentHash> = attachments.iter().map(|a| a.hash).collect();
        let content = GroupContent {
            text,
            attachments,
            reply_to,
            channel,
        };
        let sent = self
            .store_group_message(group, content, quiet, hashes.clone())
            .await;
        if !hashes.is_empty() {
            self.context.files.post(move |files| {
                for hash in hashes {
                    // The next start tries again.
                    let _ = files.release(&hash, &keeper);
                }
            });
        }
        let id = sent?;
        self.context.group_changed(group);
        Ok(id)
    }

    async fn store_group_message(
        &self,
        group: GroupId,
        message: GroupContent,
        quiet: bool,
        hashes: Vec<ContentHash>,
    ) -> Result<EntryHash, Error> {
        let context = self.context.clone();
        let send = move |store: &mut Store| {
            context.check_active()?;
            let keep = |id: EntryHash| {
                if hashes.is_empty() {
                    return Ok::<_, Error>(());
                }
                // The files have a thread of their own, which never waits for this one.
                let (done, result) = sync_channel(1);
                context.files.post(move |files| {
                    let owner = group_owner_id(&group, &id);
                    let kept = hashes
                        .iter()
                        .try_for_each(|hash| files.add_reference(hash, &owner).map(|_| ()));
                    let _ = done.send(kept);
                });
                Ok(result.recv().map_err(|_| Error::Stopped)??)
            };
            let signer = context.signer();
            let id = if quiet {
                store.send_quiet_group_message(&signer, &group, message, now(), keep)?
            } else {
                store.send_group_message(&signer, &group, message, now(), keep)?
            };
            let _ = store.retry_group_now(&group);
            Ok::<_, Error>(id)
        };
        self.context.db.run(send).await?
    }

    /// Pins a message for the whole group, or takes the pin away.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Store::pin_in_group`] or another [`Error`].
    pub async fn pin_in_group(
        &self,
        group: GroupId,
        message: Option<EntryHash>,
    ) -> Result<(), Error> {
        self.change_group(group, move |store, signer| {
            store.pin_in_group(signer, &group, message, now())
        })
        .await
    }

    /// Draws a stroke on the board of a group.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Store::draw_in_group`] or another [`Error`].
    pub async fn draw_on_board(&self, group: GroupId, stroke: Stroke) -> Result<EntryHash, Error> {
        self.change_group(group, move |store, signer| {
            store.draw_in_group(signer, &group, stroke, now())
        })
        .await
    }

    /// Takes strokes off the board of a group.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Store::erase_in_group`] or another [`Error`].
    pub async fn erase_from_board(
        &self,
        group: GroupId,
        strokes: Vec<EntryHash>,
    ) -> Result<(), Error> {
        self.change_group(group, move |store, signer| {
            store.erase_in_group(signer, &group, &strokes, now())
        })
        .await
    }

    /// Gives the group other rules, which only an administrator can do.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Store::set_group_rules`] or another [`Error`].
    pub async fn set_group_rules(&self, group: GroupId, rules: GroupRules) -> Result<(), Error> {
        self.change_group(group, move |store, signer| {
            store.set_group_rules(signer, &group, &rules, now())
        })
        .await
    }

    /// Changes the text of one of the owner's messages.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Store::edit_group_message`] or another [`Error`].
    pub async fn edit_in_group(
        &self,
        group: GroupId,
        message: EntryHash,
        text: String,
    ) -> Result<(), Error> {
        self.change_group(group, move |store, signer| {
            store.edit_group_message(signer, &group, message, text, now())
        })
        .await
    }

    /// Deletes one of the owner's messages on all devices, with its files.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Store::delete_group_message`] or another [`Error`].
    pub async fn delete_in_group(&self, group: GroupId, message: EntryHash) -> Result<(), Error> {
        let unused: UnusedGroupFiles = self
            .change_group(group, move |store, signer| {
                store.delete_group_message(signer, &group, message, now())
            })
            .await?;
        self.context.release_group_files(group, unused);
        Ok(())
    }

    /// Sets the owner's reaction to any message, or takes it back.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Store::react_in_group`] or another [`Error`].
    pub async fn react_in_group(
        &self,
        group: GroupId,
        message: EntryHash,
        reaction: Option<String>,
    ) -> Result<(), Error> {
        self.change_group(group, move |store, signer| {
            store.react_in_group(signer, &group, message, reaction, now())
        })
        .await
    }

    /// Marks everything up to and including `through` as read. The others are not told.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Store::mark_group_read`] or another [`Error`].
    pub async fn mark_group_read(&self, group: GroupId, through: Position) -> Result<(), Error> {
        let mark = move |store: &mut Store| store.mark_group_read(&group, through);
        if self.write(mark).await? {
            self.context.reporter.report(Event::GroupChanged { group });
        }
        Ok(())
    }

    /// Fetches a file of a message that was larger than the limit.
    ///
    /// # Errors
    ///
    /// Returns [`Error::UnknownFile`] if there is no such file, or another [`Error`].
    pub async fn request_group_file(
        &self,
        group: GroupId,
        message: EntryHash,
        hash: ContentHash,
    ) -> Result<(), Error> {
        let request = move |store: &mut Store| store.request_group_file(&group, &message, &hash);
        if !self.write(request).await? {
            return Err(Error::UnknownFile);
        }
        self.context.group_changed(group);
        Ok(())
    }

    /// Blocks or unblocks somebody who is known only from groups. For contacts there is
    /// [`block_contact`](Self::block_contact), which counts in groups as well.
    ///
    /// They are not told. They still see what the owner writes in a common group, because
    /// the others pass it on; only leaving the group helps against that.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Store::set_person_blocked`] or another [`Error`].
    pub async fn set_person_blocked(
        &self,
        profile: ProfileId,
        is_blocked: bool,
    ) -> Result<(), Error> {
        self.write(move |store| store.set_person_blocked(&profile, is_blocked))
            .await?;
        if is_blocked {
            self.context.groups.close(&profile);
        } else {
            self.context.greet_members().await?;
        }
        self.context.reporter.report(Event::GroupsChanged);
        Ok(())
    }

    /// What is missing here according to those who are connected now.
    ///
    /// # Errors
    ///
    /// Returns [`Error`] if the database cannot be read.
    pub async fn group_gaps(&self, group: GroupId) -> Result<Vec<GroupGap>, Error> {
        let theirs = self.context.groups.heads(&group);
        let generation = self.context.record.generation();
        let gaps = self.read(move |store| store.group_gaps(&group, generation, &theirs));
        let gaps = gaps.await?.into_iter();
        Ok(gaps
            .map(|(author, count)| GroupGap { author, count })
            .collect())
    }
}

/// Puts files into the content store until their message has a name.
fn import(
    files: &mut ContentStore,
    keeper: &OwnerId,
    outgoing: Vec<OutgoingFile>,
) -> Result<Vec<Attachment>, Error> {
    let mut attachments: Vec<Attachment> = Vec::new();
    for OutgoingFile { path, name } in outgoing {
        let imported = File::open(path)
            .map_err(Error::from)
            .and_then(|file| Ok(files.import(file, keeper)?));
        match imported {
            Ok(hash) => attachments.push(Attachment {
                hash,
                file_name: name,
                size: files.size(&hash).unwrap_or(0),
            }),
            Err(error) => {
                for attachment in &attachments {
                    let _ = files.release(&attachment.hash, keeper);
                }
                return Err(error);
            }
        }
    }
    Ok(attachments)
}
