// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Persistent local productivity tools. Forms only collect parameters for these commands.
use super::{bad, fail, needs_compose, needs_message};
use crate::{CmdError, CmdResult, CommandSpec, Filter, Module, Scope, Session, p};
use mailcraft_model::productivity::{ContactGroup, MAX_ITEMS, MAX_MEMBERS, MAX_TEMPLATE_BYTES, MailTemplate, QuickStep, SearchFolder, SearchScope};
use mailcraft_model::{Address, FolderKind, clean_name, format_list};
use serde_json::{Value, json};
use std::sync::Arc;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("searchFolders.list", "Search Folders", "Folder › New", searches).reads(),
        CommandSpec::new("searchFolders.save", "New Search Folder", "Folder › New", save_search)
            .params(r#"{"name": string, "query": string, "folder"?: number, "scope"?: "folder"|"subfolders"|"mailbox"|"everywhere"} — local saved search, updated as mail changes; no messages are moved"#),
        CommandSpec::new("searchFolders.open", "Open Search Folder", "Folder Pane", open_search).reads().params(r#"{"name": string}"#),
        CommandSpec::new("searchFolders.remove", "Delete Search Folder", "Folder › New", remove_search).params(r#"{"name": string} — deletes the saved search only"#),
        CommandSpec::new("quickSteps.list", "Action Shortcuts", "Home › Action Shortcuts", steps).reads(),
        CommandSpec::new("quickSteps.new", "Create Action Shortcut", "Home › Action Shortcuts", save_step).params(STEP),
        CommandSpec::new("quickSteps.manage", "Manage Action Shortcuts", "Home › Action Shortcuts", steps).reads(),
        CommandSpec::new("quickSteps.run", "Run Action Shortcut", "Home › Action Shortcuts", run_step).selection(needs_message)
            .params(r#"{"name": string, "id"?: number | "ids"?: [number]} — one undoable operation; never sends mail or deletes for good"#),
        CommandSpec::new("quickSteps.remove", "Delete Action Shortcut", "Home › Action Shortcuts", remove_step).params(r#"{"name": string}"#),
        CommandSpec::new("templates.list", "Mail Templates", "Home › New", templates).reads(),
        CommandSpec::new("templates.save", "Save as Template", "Message › Include", save_template).when_writing(needs_compose)
            .params(r#"{"name": string} — saves the current message's recipients, subject, formatted body and attachments; never sends"#),
        CommandSpec::new("templates.new", "New from Template", "Home › New", new_template).pure().params(r#"{"name": string, "account"?: number} — opens a new editable message; never sends"#),
        CommandSpec::new("templates.remove", "Delete Template", "Home › New", remove_template).params(r#"{"name": string}"#),
        CommandSpec::new("contactGroups.list", "Contact Groups", "People › New", groups).reads(),
        CommandSpec::new("contactGroups.save", "New Contact Group", "People › New", save_group)
            .params(r#"{"name": string, "members": string (addresses separated by ; or ,)} — a local group, at most 200 distinct valid addresses"#),
        CommandSpec::new("contactGroups.remove", "Delete Contact Group", "People › New", remove_group).params(r#"{"name": string}"#),
        CommandSpec::new("contactGroups.email", "Email Contact Group", "People › Communicate", email_group).pure()
            .params(r#"{"name": string, "field"?: "to"|"cc"|"bcc"} — opens a new editable message; never sends"#),
        CommandSpec::new("contactGroups.insert", "Insert Contact Group", "Message › Names", insert_group).pure().when_writing(needs_compose)
            .params(r#"{"name": string, "field"?: "to"|"cc"|"bcc"} — expands explicit member addresses into the current message; never sends"#),
    ]
}
const STEP: &str = r#"{"name": string, "markRead"?: bool, "flagged"?: bool, "category"?: string, "folder"?: number, "archive"?: bool} — combines at least one action; Move stays in the same account and never targets Outbox"#;

fn name(v: &Value) -> Result<String, CmdError> {
    let raw = p::req_str(v, "name")?;
    let name = clean_name(raw).ok_or_else(|| bad("give this item a name"))?;
    if raw.chars().count() > 200 {
        return Err(bad("give this item a name of at most 200 characters"));
    }
    Ok(name)
}
fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}
fn put<T>(list: &mut Vec<T>, value: T, matches: impl Fn(&T) -> bool) -> Result<(), CmdError> {
    if let Some(old) = list.iter_mut().find(|x| matches(x)) {
        *old = value;
    } else {
        if list.len() >= MAX_ITEMS {
            return Err(bad("this list already has 100 items"));
        }
        list.push(value);
    }
    Ok(())
}
fn searches(s: &mut Session, _: &Value) -> CmdResult {
    Ok(json!({"searchFolders": s.mailbox.productivity.searches}))
}
fn steps(s: &mut Session, _: &Value) -> CmdResult {
    Ok(json!({"quickSteps": s.mailbox.productivity.quick_steps}))
}
fn groups(s: &mut Session, _: &Value) -> CmdResult {
    Ok(json!({"contactGroups": s.mailbox.productivity.groups}))
}
fn templates(s: &mut Session, _: &Value) -> CmdResult {
    Ok(
        json!({"templates": s.mailbox.productivity.templates.iter().map(|t| json!({"name": t.name, "subject": t.message.subject, "attachments": t.message.attachments.len()})).collect::<Vec<_>>()}),
    )
}
fn save_search(s: &mut Session, v: &Value) -> CmdResult {
    p::only(v, &["name", "query", "folder", "scope"])?;
    let name = name(v)?;
    let query = p::req_str(v, "query")?.trim();
    if query.is_empty() || query.chars().count() > 2000 || query.chars().any(char::is_control) {
        return Err(bad("a search query is 1 to 2000 characters on one line"));
    }
    let folder = p::id_strict(v, "folder")?.unwrap_or(s.view.folder);
    if s.mailbox.folder(folder).is_none() {
        return Err(bad("choose an existing search folder scope"));
    }
    let scope: SearchScope = match p::str(v, "scope").unwrap_or("mailbox") {
        "folder" => SearchScope::Folder,
        "subfolders" => SearchScope::Subfolders,
        "mailbox" => SearchScope::Mailbox,
        "everywhere" => SearchScope::Everywhere,
        _ => return Err(bad("scope is folder, subfolders, mailbox or everywhere")),
    };
    let item = SearchFolder { name: name.clone(), query: query.into(), folder, scope };
    put(&mut s.mailbox.productivity.searches, item, |x| same(&x.name, &name))?;
    Ok(json!({"name": name}))
}
pub fn scope(of: SearchScope) -> Scope {
    match of {
        SearchScope::Folder => Scope::Folder,
        SearchScope::Subfolders => Scope::Subfolders,
        SearchScope::Mailbox => Scope::Mailbox,
        SearchScope::Everywhere => Scope::Everywhere,
    }
}
pub fn current_search(s: &Session) -> Option<&SearchFolder> {
    s.mailbox
        .productivity
        .searches
        .iter()
        .find(|f| s.view.search == f.query && s.view.folder == f.folder && s.view.scope == scope(f.scope) && s.view.unified.is_none())
}
fn open_search(s: &mut Session, v: &Value) -> CmdResult {
    let name = name(v)?;
    let item = s.mailbox.productivity.searches.iter().find(|x| same(&x.name, &name)).cloned().ok_or_else(|| bad("no search folder has that name"))?;
    if s.mailbox.folder(item.folder).is_none() {
        return Err(bad("this search folder's source was deleted; edit its scope"));
    }
    s.view.folder = item.folder;
    s.view.scope = scope(item.scope);
    s.view.search = item.query;
    s.view.unified = None;
    s.view.gmail = None;
    s.view.filter = Filter::All;
    s.view.module = Module::Mail;
    s.view.open.clear();
    s.sel.clear_messages();
    s.server_search.forget();
    Ok(json!({"name": name, "found": crate::list::listed(&s.rows())}))
}
fn remove_search(s: &mut Session, v: &Value) -> CmdResult {
    let name = name(v)?;
    s.mailbox.productivity.searches.retain(|x| !same(&x.name, &name));
    Ok(json!({"name": name}))
}
fn save_step(s: &mut Session, v: &Value) -> CmdResult {
    p::only(v, &["name", "markRead", "flagged", "category", "folder", "archive"])?;
    let name = name(v)?;
    let folder = p::id_strict(v, "folder")?;
    if let Some(id) = folder
        && s.mailbox.folder(id).is_none_or(|f| f.kind == FolderKind::Outbox)
    {
        return Err(bad("choose a destination folder other than Outbox"));
    }
    let category = match v.get("category") {
        None => None,
        Some(Value::String(c)) if c.chars().count() <= 200 => Some(clean_name(c).ok_or_else(|| bad("category is a nonempty category name"))?),
        _ => return Err(bad("category is a nonempty category name")),
    };
    let item = QuickStep {
        name: name.clone(),
        mark_read: p::opt_bool(v, "markRead")?,
        flagged: p::opt_bool(v, "flagged")?,
        category,
        folder,
        archive: p::opt_bool(v, "archive")?.unwrap_or(false),
    };
    if item.archive && item.folder.is_some() {
        return Err(bad("choose either Move or Archive"));
    }
    if item.mark_read.is_none() && item.flagged.is_none() && item.category.is_none() && item.folder.is_none() && !item.archive {
        return Err(bad("choose at least one Action Shortcut action"));
    }
    put(&mut s.mailbox.productivity.quick_steps, item, |x| same(&x.name, &name))?;
    Ok(json!({"name": name}))
}
fn run_mail(s: &mut Session, id: &str, params: &Value) -> CmdResult {
    let command = super::mail::specs().into_iter().find(|spec| spec.id == id).ok_or_else(|| fail("Action Shortcut action is unavailable"))?;
    (command.run)(s, params)
}
fn run_step(s: &mut Session, v: &Value) -> CmdResult {
    p::only(v, &["name", "id", "ids"])?;
    let name = name(v)?;
    let step =
        s.mailbox.productivity.quick_steps.iter().find(|x| same(&x.name, &name)).cloned().ok_or_else(|| bad("no Action Shortcut has that name"))?;
    let ids = super::targets_whole(s, v)?;
    if let Some(folder) = step.folder {
        let dest = s.mailbox.folder(folder).ok_or_else(|| bad("the Action Shortcut destination folder was deleted"))?;
        if dest.kind == FolderKind::Outbox || ids.iter().any(|id| s.mailbox.message(*id).is_none_or(|m| m.account != dest.account)) {
            return Err(bad("an Action Shortcut moves mail within one account only, and never into Outbox"));
        }
    }
    if let Some(category) = &step.category
        && ids.iter().any(|id| s.mailbox.message(*id).is_none_or(|m| s.mailbox.category_of(m.account, category).is_none()))
    {
        return Err(bad("add this category to each selected account before running the Action Shortcut"));
    }
    let mut args = json!({"ids": ids});
    if let Some(read) = step.mark_read {
        run_mail(s, if read { "mail.markRead" } else { "mail.markUnread" }, &args)?;
    }
    if let Some(flagged) = step.flagged {
        run_mail(s, if flagged { "mail.flag" } else { "mail.clearFlag" }, &args)?;
    }
    if let Some(category) = step.category {
        args["category"] = json!(category);
        args["value"] = json!(true);
        run_mail(s, "mail.categorize", &args)?;
        args = json!({"ids": ids});
    }
    if let Some(folder) = step.folder {
        args["folder"] = json!(folder);
        run_mail(s, "mail.move", &args)?;
    }
    if step.archive {
        run_mail(s, "mail.archive", &args)?;
    }
    Ok(json!({"name": name, "changed": ids.len()}))
}
fn remove_step(s: &mut Session, v: &Value) -> CmdResult {
    let name = name(v)?;
    s.mailbox.productivity.quick_steps.retain(|x| !same(&x.name, &name));
    Ok(json!({"name": name}))
}
fn save_template(s: &mut Session, v: &Value) -> CmdResult {
    p::only(v, &["name"])?;
    let name = name(v)?;
    let c = s.compose.as_ref().ok_or_else(|| bad("write a message first"))?;
    let mut message = super::compose::build_as(s, c, false, None)?;
    let size = message.attachments.iter().try_fold(0usize, |n, a| n.checked_add(a.size())).ok_or_else(|| bad("template is too large"))?;
    if size > MAX_TEMPLATE_BYTES || message.body.text.len().saturating_add(message.body.html.as_ref().map_or(0, String::len)) > 4 << 20 {
        return Err(bad("a template holds at most 20 MiB of attachments and 4 MiB of text"));
    }
    for attachment in &mut message.attachments {
        attachment.data = s.attachment_reader(attachment)?()?;
        attachment.kept = None;
    }
    message.message_id.clear();
    message.in_reply_to.clear();
    message.references.clear();
    message.send_at = None;
    message.follow_up = None;
    message.date = 0;
    message.received = 0;
    let item = MailTemplate { name: name.clone(), message: Arc::new(message) };
    let total = s
        .mailbox
        .productivity
        .templates
        .iter()
        .filter(|t| !same(&t.name, &name))
        .fold(item.message.size() as usize, |sum, t| sum.saturating_add(t.message.size() as usize));
    if total > 64 << 20 {
        return Err(bad("templates together hold at most 64 MiB"));
    }
    put(&mut s.mailbox.productivity.templates, item, |x| same(&x.name, &name))?;
    Ok(json!({"name": name}))
}
fn new_template(s: &mut Session, v: &Value) -> CmdResult {
    p::only(v, &["name", "account"])?;
    let name = name(v)?;
    let item = s.mailbox.productivity.templates.iter().find(|x| same(&x.name, &name)).ok_or_else(|| bad("no template has that name"))?;
    let account = p::id_strict(v, "account")?.unwrap_or(item.message.account);
    if s.mailbox.account(account).is_none() {
        return Err(bad("the template's account was removed; choose another account"));
    }
    let mut compose = super::compose::reopened(s, &item.message);
    compose.account = account;
    compose.from.clear();
    compose.send_at = None;
    compose.follow_up = None;
    compose.in_reply_to.clear();
    compose.references.clear();
    compose.dirty = true;
    let id = s.open_compose(compose)?;
    s.view.module = Module::Mail;
    Ok(json!({"compose": id, "composing": true}))
}
fn remove_template(s: &mut Session, v: &Value) -> CmdResult {
    let name = name(v)?;
    s.mailbox.productivity.templates.retain(|x| !same(&x.name, &name));
    Ok(json!({"name": name}))
}
fn save_group(s: &mut Session, v: &Value) -> CmdResult {
    p::only(v, &["name", "members"])?;
    let name = name(v)?;
    let raw = p::req_str(v, "members")?;
    if raw.len() > 128 << 10 || raw.chars().any(|c| matches!(c, '\r' | '\n' | '\0')) {
        return Err(bad("give the group valid addresses on one line"));
    }
    let mut members = Address::parse_list(raw);
    if members.is_empty() || members.len() > MAX_MEMBERS || members.iter().any(|m| !m.is_valid()) {
        return Err(bad("a contact group has 1 to 200 valid addresses"));
    }
    let mut seen = std::collections::HashSet::new();
    members.retain(|m| seen.insert(m.email.to_lowercase()));
    let count = members.len();
    put(&mut s.mailbox.productivity.groups, ContactGroup { name: name.clone(), members }, |x| same(&x.name, &name))?;
    Ok(json!({"name": name, "members": count}))
}
fn members(s: &Session, v: &Value) -> Result<String, CmdError> {
    let name = name(v)?;
    let group = s.mailbox.productivity.groups.iter().find(|x| same(&x.name, &name)).ok_or_else(|| bad("no contact group has that name"))?;
    if group.members.is_empty() || group.members.len() > MAX_MEMBERS || group.members.iter().any(|a| !a.is_valid()) {
        return Err(bad("edit the group's invalid member addresses first"));
    }
    Ok(format_list(&group.members))
}
fn field(v: &Value) -> Result<&str, CmdError> {
    match p::str(v, "field").unwrap_or("to") {
        key @ ("to" | "cc" | "bcc") => Ok(key),
        _ => Err(bad("field is to, cc or bcc")),
    }
}
fn email_group(s: &mut Session, v: &Value) -> CmdResult {
    p::only(v, &["name", "field"])?;
    let key = field(v)?;
    let mut args = json!({});
    args[key] = json!(members(s, v)?);
    let command = super::compose::specs().into_iter().find(|c| c.id == "mail.new").ok_or_else(|| fail("New Email is unavailable"))?;
    (command.run)(s, &args)
}
fn insert_group(s: &mut Session, v: &Value) -> CmdResult {
    p::only(v, &["name", "field"])?;
    let key = field(v)?;
    let list = members(s, v)?;
    let c = s.compose.as_mut().ok_or_else(|| bad("write a message first"))?;
    let line = match key {
        "cc" => &mut c.cc,
        "bcc" => &mut c.bcc,
        _ => &mut c.to,
    };
    let addresses = Address::parse_list(line);
    let mut seen: std::collections::HashSet<_> = addresses.iter().map(|a| a.email.to_lowercase()).collect();
    let added: Vec<_> = Address::parse_list(&list).into_iter().filter(|a| seen.insert(a.email.to_lowercase())).collect();
    if addresses.len().saturating_add(added.len()) > MAX_MEMBERS {
        return Err(bad("recipient line would have more than 200 addresses"));
    }
    if !added.is_empty() {
        if !line.trim().is_empty() && !line.trim_end().ends_with([';', ',']) {
            line.push(';');
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(&format_list(&added));
        c.dirty = true;
    }
    Ok(json!({"field": key, "members": addresses.len().saturating_add(added.len())}))
}
fn remove_group(s: &mut Session, v: &Value) -> CmdResult {
    let name = name(v)?;
    s.mailbox.productivity.groups.retain(|x| !same(&x.name, &name));
    Ok(json!({"name": name}))
}
