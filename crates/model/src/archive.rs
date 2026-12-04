// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! A local, rolling mail archive. Download history and account settings stay in the working file.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ArchivePolicy {
    pub path: String,
    pub keep_months: u8,
    pub enabled: bool,
    /// Random binding between this working mailbox and its archive; never an account credential.
    pub key: String,
    pub last_completed: i64,
    /// Owner-confirmed original dates of imported messages whose local reception time was reset.
    /// The expected date must still match the message; reception metadata itself is never changed.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub original_dates: BTreeMap<crate::Id, i64>,
}
