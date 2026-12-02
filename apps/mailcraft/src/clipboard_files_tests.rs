// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;

fn list(paths: &[&str]) -> Vec<u8> {
    let mut bytes = vec![0; 20];
    bytes.get_mut(..4).unwrap().copy_from_slice(&20_u32.to_le_bytes());
    bytes.get_mut(16..20).unwrap().copy_from_slice(&1_u32.to_le_bytes());
    for path in paths {
        bytes.extend(path.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
    }
    bytes.extend([0, 0]);
    bytes
}

#[test]
fn explorer_paths_preserve_unicode_spaces_and_order() {
    let paths = [r"D:\Báo cáo\Tháng 12.xlsx", r"C:\Notes\hello.txt", r"\\server\share\report.pdf"];
    assert_eq!(decode(&list(&paths)).unwrap(), paths);
}

#[test]
fn a_header_can_have_padding_before_the_names() {
    let mut bytes = list(&[r"D:\notes.txt"]);
    bytes.splice(20..20, [0; 4]);
    bytes.get_mut(..4).unwrap().copy_from_slice(&24_u32.to_le_bytes());
    assert_eq!(decode(&bytes).unwrap(), [r"D:\notes.txt"]);
}

#[test]
fn empty_list_and_padding_after_its_terminator_are_harmless() {
    assert!(decode(&list(&[])).unwrap().is_empty());
    let mut bytes = list(&[r"D:\notes.txt"]);
    bytes.extend([1, 2, 3]);
    assert_eq!(decode(&bytes).unwrap(), [r"D:\notes.txt"]);
}

#[test]
fn truncated_headers_offsets_and_terminators_are_refused() {
    let bytes = list(&[r"D:\notes.txt"]);
    for end in 0..bytes.len() {
        assert!(decode(bytes.get(..end).unwrap()).is_err(), "truncated at {end}");
    }
    for offset in [0, 1, 18, 19, 21, u32::MAX] {
        let mut invalid = bytes.clone();
        invalid.get_mut(..4).unwrap().copy_from_slice(&offset.to_le_bytes());
        assert!(decode(&invalid).is_err(), "offset {offset}");
    }
}

#[test]
fn ansi_invalid_unicode_and_relative_paths_are_never_guessed() {
    let mut ansi = list(&[r"D:\notes.txt"]);
    ansi.get_mut(16..20).unwrap().fill(0);
    assert!(decode(&ansi).is_err());
    let mut invalid_unicode = list(&[r"D:\notes.txt"]);
    invalid_unicode.get_mut(26..28).unwrap().copy_from_slice(&0xd800_u16.to_le_bytes());
    assert!(decode(&invalid_unicode).is_err());
    for path in ["notes.txt", r"..\secret.txt", r"D:notes.txt", r"\notes.txt"] {
        assert!(decode(&list(&[path])).is_err(), "{path}");
    }
}

#[test]
fn file_count_path_length_and_total_allocation_are_bounded() {
    assert!(decode(&list(&vec![r"D:\a"; MAX_PATHS])).is_ok());
    assert!(decode(&list(&vec![r"D:\a"; MAX_PATHS + 1])).is_err());
    let long = format!("D:\\{}", "a".repeat(MAX_PATH_UNITS));
    assert!(decode(&list(&[&long])).is_err());
    assert!(decode(&vec![0; MAX_BYTES + 1]).is_err());
}

#[test]
fn arbitrary_clipboard_bytes_never_panic() {
    let mut state = 0x1357_9bdf_u32;
    for size in 0..2048 {
        let bytes: Vec<_> = (0..size)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state >> 24) as u8
            })
            .collect();
        let _ = decode(&bytes);
    }
}

#[test]
fn device_names_pipes_and_alternate_streams_are_refused_before_any_file_is_opened() {
    for path in
        [r"\\.\pipe\mail", r"\\?\GLOBALROOT\Device\disk", r"D:\NUL", r"D:\con.txt", r"D:\COM1", r"D:\LPT².txt", r"D:\a.txt:hidden", r"D:\..\a.txt"]
    {
        assert!(decode(&list(&[path])).is_err(), "{path}");
    }
    for path in [r"\\?\D:\notes.txt", r"\\?\UNC\server\share\notes.txt", r"D:\company.txt", r"D:\lpt10.txt"] {
        assert!(decode(&list(&[path])).is_ok(), "{path}");
    }
}
