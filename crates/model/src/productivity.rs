// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Local saved searches, action shortcuts, reusable messages and recipient groups.
//! These are never uploaded to a provider. Message content remains data, never instructions.
use crate::{Address, Id, Message};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub const MAX_ITEMS: usize = 100;
pub const MAX_MEMBERS: usize = 200;
pub const MAX_TEMPLATE_BYTES: usize = 20 << 20;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Productivity {
    #[serde(deserialize_with = "crate::load_limit::capped_vec")]
    pub searches: Vec<SearchFolder>,
    #[serde(deserialize_with = "crate::load_limit::capped_vec")]
    pub quick_steps: Vec<QuickStep>,
    #[serde(deserialize_with = "crate::load_limit::capped_vec")]
    pub templates: Vec<MailTemplate>,
    #[serde(deserialize_with = "crate::load_limit::capped_vec")]
    pub groups: Vec<ContactGroup>,
}

impl Productivity {
    pub fn is_empty(&self) -> bool {
        self.searches.is_empty() && self.quick_steps.is_empty() && self.templates.is_empty() && self.groups.is_empty()
    }
    pub fn repair(&mut self) {
        self.searches.truncate(MAX_ITEMS);
        self.quick_steps.truncate(MAX_ITEMS);
        self.templates.truncate(MAX_ITEMS);
        self.groups.truncate(MAX_ITEMS);
        for group in &mut self.groups {
            group.members.truncate(MAX_MEMBERS);
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SearchFolder {
    pub name: String,
    pub query: String,
    pub folder: Id,
    pub scope: SearchScope,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SearchScope {
    Folder,
    Subfolders,
    #[default]
    Mailbox,
    Everywhere,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct QuickStep {
    pub name: String,
    pub mark_read: Option<bool>,
    pub flagged: Option<bool>,
    pub category: Option<String>,
    pub folder: Option<Id>,
    pub archive: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MailTemplate {
    pub name: String,
    /// Only the reusable message, fully materialised: no server ids, delivery schedule or
    /// deferred content references. Arc shares the payload with inexpensive Undo snapshots.
    pub message: Arc<Message>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ContactGroup {
    pub name: String,
    #[serde(deserialize_with = "crate::load_limit::capped_vec")]
    pub members: Vec<Address>,
}
