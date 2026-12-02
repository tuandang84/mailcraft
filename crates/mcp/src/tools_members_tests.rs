// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Address-list framing is independent of whether a command is available to agents.

use super::{frame, unframe};
use serde_json::json;

#[test]
fn member_addresses_copied_from_an_answer_are_decoded_as_data() {
    let addresses = "Ada <ada@example.org>; Lin <lin@example.org>";
    let framed = frame(json!({"members": addresses}));
    let params = unframe(json!({"members": framed["members"]}), false);
    assert_eq!(params["members"], addresses);

    let framed = frame(json!({"members": ["ada@example.org", "lin@example.org"]}));
    let params = unframe(json!({"members": framed["members"]}), false);
    assert_eq!(params["members"], json!(["ada@example.org", "lin@example.org"]));
}
