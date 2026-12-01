// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Hostile POP3 greetings, listings, retrieved messages and credentials.
#![no_main]

use mailcraft_proto::pop3::Pop3;
use std::io::{Cursor, Read, Write};

struct Server(Cursor<Vec<u8>>);
impl Read for Server {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(buf)
    }
}
impl Write for Server {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    let _ = Pop3::connect(Server(Cursor::new(data.to_vec())));
    for operation in 0..3 {
        let mut response = b"+OK\r\n+OK\r\n+OK\r\n+OK\r\n".to_vec();
        response.extend_from_slice(data);
        if let Ok(mut pop) = Pop3::connect(Server(Cursor::new(response))) {
            if pop.login("ada@example.org", "synthetic-pass").is_err() {
                continue;
            }
            match operation {
                0 => {
                    let _ = pop.uidl();
                }
                1 => {
                    let _ = pop.list();
                }
                _ => {
                    let _ = pop.retr(1, 1 << 20);
                }
            }
        }
    }
    if let Ok(mut pop) = Pop3::connect(Server(Cursor::new(b"+OK\r\n".to_vec()))) {
        let credential = String::from_utf8_lossy(data.get(..4_097).unwrap_or(data));
        let _ = pop.login(&credential, &credential);
    }
});
