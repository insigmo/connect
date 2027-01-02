//! Groups: members, messages, and who has received what.

use super::Shared;
use crate::{
    app::groups::{DrawnDto, GapDto, GroupMessageDto, RecipientDto, StrokeDto},
    app::groups::{LogEntryDto, RulesInput},
    dto::{DraftDto, PageStartDto},
    error::Code,
};

/// The id of the group for saved messages, which is made if there is none.
#[tauri::command]
pub(crate) async fn saved_messages(app: Shared<'_>) -> Result<String, Code> {
    app.saved_messages().await
}

/// Returns the id of the new group.
#[tauri::command]
pub(crate) async fn create_group(
    app: Shared<'_>,
    name: String,
    members: Vec<String>,
) -> Result<String, Code> {
    app.create_group(name, &members).await
}

#[tauri::command]
pub(crate) async fn add_to_group(
    app: Shared<'_>,
    group: String,
    contact: String,
) -> Result<(), Code> {
    app.add_to_group(&group, &contact).await
}

#[tauri::command]
pub(crate) async fn remove_from_group(
    app: Shared<'_>,
    group: String,
    member: String,
) -> Result<(), Code> {
    app.remove_from_group(&group, &member).await
}

#[tauri::command]
pub(crate) async fn set_group_admin(
    app: Shared<'_>,
    group: String,
    member: String,
    admin: bool,
) -> Result<(), Code> {
    app.set_group_admin(&group, &member, admin).await
}

#[tauri::command]
pub(crate) async fn rename_group(app: Shared<'_>, group: String, name: String) -> Result<(), Code> {
    app.rename_group(&group, name).await
}

#[tauri::command]
pub(crate) async fn join_group(app: Shared<'_>, group: String) -> Result<(), Code> {
    app.join_group(&group).await
}

#[tauri::command]
pub(crate) async fn leave_group(app: Shared<'_>, group: String) -> Result<(), Code> {
    app.leave_group(&group).await
}

#[tauri::command]
pub(crate) async fn delete_group(app: Shared<'_>, group: String) -> Result<(), Code> {
    app.delete_group(&group).await
}

#[tauri::command]
pub(crate) async fn group_messages(
    app: Shared<'_>,
    group: String,
    channel: Option<String>,
    start: PageStartDto,
    limit: usize,
) -> Result<Vec<GroupMessageDto>, Code> {
    app.group_messages(&group, channel, start, limit).await
}

#[tauri::command]
pub(crate) async fn send_to_group(
    app: Shared<'_>,
    group: String,
    draft: DraftDto,
) -> Result<(), Code> {
    app.send_to_group(&group, draft).await
}

#[tauri::command]
pub(crate) async fn edit_in_group(
    app: Shared<'_>,
    group: String,
    id: String,
    text: String,
) -> Result<(), Code> {
    app.edit_in_group(&group, &id, text).await
}

#[tauri::command]
pub(crate) async fn delete_in_group(
    app: Shared<'_>,
    group: String,
    id: String,
) -> Result<(), Code> {
    app.delete_in_group(&group, &id).await
}

#[tauri::command]
pub(crate) async fn react_in_group(
    app: Shared<'_>,
    group: String,
    id: String,
    reaction: Option<String>,
) -> Result<(), Code> {
    app.react_in_group(&group, &id, reaction).await
}

#[tauri::command]
pub(crate) async fn group_history(
    app: Shared<'_>,
    group: String,
) -> Result<Vec<LogEntryDto>, Code> {
    app.group_history(&group).await
}

#[tauri::command]
pub(crate) async fn set_group_rules(
    app: Shared<'_>,
    group: String,
    rules: RulesInput,
) -> Result<(), Code> {
    app.set_group_rules(&group, rules).await
}

#[tauri::command]
pub(crate) async fn pin_in_group(
    app: Shared<'_>,
    group: String,
    id: Option<String>,
) -> Result<(), Code> {
    app.pin_in_group(&group, id.as_deref()).await
}

#[tauri::command]
pub(crate) async fn mark_group_read(
    app: Shared<'_>,
    group: String,
    through: i64,
) -> Result<(), Code> {
    app.mark_group_read(&group, through).await
}

#[tauri::command]
pub(crate) async fn request_group_file(
    app: Shared<'_>,
    group: String,
    message: String,
    hash: String,
) -> Result<(), Code> {
    app.request_group_file(&group, &message, &hash).await
}

#[tauri::command]
pub(crate) async fn group_recipients(
    app: Shared<'_>,
    group: String,
    id: String,
) -> Result<Vec<RecipientDto>, Code> {
    app.group_recipients(&group, &id).await
}

#[tauri::command]
pub(crate) async fn group_gaps(app: Shared<'_>, group: String) -> Result<Vec<GapDto>, Code> {
    app.group_gaps(&group).await
}

#[tauri::command]
pub(crate) async fn set_member_blocked(
    app: Shared<'_>,
    id: String,
    blocked: bool,
) -> Result<(), Code> {
    app.set_member_blocked(&id, blocked).await
}

#[tauri::command]
pub(crate) async fn group_board(app: Shared<'_>, group: String) -> Result<Vec<DrawnDto>, Code> {
    app.group_board(&group).await
}

#[tauri::command]
pub(crate) async fn draw_on_board(
    app: Shared<'_>,
    group: String,
    stroke: StrokeDto,
) -> Result<(), Code> {
    app.draw_on_board(&group, stroke).await
}

#[tauri::command]
pub(crate) async fn erase_from_board(
    app: Shared<'_>,
    group: String,
    ids: Vec<String>,
) -> Result<(), Code> {
    app.erase_from_board(&group, ids).await
}
