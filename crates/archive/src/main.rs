// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#[cfg(target_arch = "wasm32")]
fn main() -> Result<(), &'static str> {
    Err("Local archives require a desktop filesystem")
}

#[cfg(not(target_arch = "wasm32"))]
fn main() -> mailcraft_archive::Result<()> {
    let mut args = std::env::args_os().skip(1).map(std::path::PathBuf::from);
    let dest = args.next().ok_or("usage: mailcraft-archive NEW.sqlite THUNDERBIRD_MBOX...")?;
    if dest == std::path::Path::new("--restore") {
        let db = args.next().ok_or("expected archive path")?;
        let name = args.next().ok_or("expected folder name")?;
        let output = args.next().ok_or("expected new output path")?;
        let n = mailcraft_archive::Store::open(&db, false)?.restore_mbox(name.to_str().ok_or("invalid folder name")?, &output)?;
        println!("Restored {n} records");
        return Ok(());
    }
    mailcraft_archive::import(&dest, &args.collect::<Vec<_>>())
}
