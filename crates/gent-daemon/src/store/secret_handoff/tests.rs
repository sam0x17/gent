use super::*;
use age::armor::{ArmoredWriter, Format};
use std::io::Write;

// Generated with the website's sealerFor, age-encryption 0.3.1, on public test text.
const BROWSER: &str = "-----BEGIN AGE ENCRYPTED FILE-----
YWdlLWVuY3J5cHRpb24ub3JnL3YxCi0+IFgyNTUxOSB3ekdndGJFZU01Q3dqenBF
c1FlcEZ2aVZtMHVtTVBBVkVXVmZnQmQwd0FjCmJjVGtIZDVYRVZiNmI3OGhpODdu
T3BKeWJWK2FFNG9YM0dueHVqZlpHYlkKLS0tIG15SnpuWjFPeXpYSFNoNmhCMjli
NnNvWURLcnhjU0RudWQ2VDJFalFQeGcKpqHhCjdc2l/hWbQm4h0X9BfxyjpSqdLk
d49wHddJU9vb2iN3v2AlcRM4OIIZfgraEc/u+LMm
-----END AGE ENCRYPTED FILE-----\n";

fn wrap(binary: &[u8]) -> String {
    let mut w = ArmoredWriter::wrap_output(Vec::new(), Format::AsciiArmor).unwrap();
    w.write_all(binary).unwrap();
    String::from_utf8(w.finish().unwrap()).unwrap()
}

#[test]
fn browser_and_native_envelopes_preserve_bytes_and_size_bounds() {
    let recipient = age::x25519::Identity::generate().to_public();
    for length in [0, 1, MAX_SECRET_BYTES, MAX_SECRET_BYTES + 1] {
        let armor = age::encrypt_and_armor(&recipient, &vec![42; length]).unwrap();
        assert_eq!(
            file_part(&armor).is_ok(),
            (1..=MAX_SECRET_BYTES).contains(&length)
        );
    }
    for armor in [
        BROWSER.to_owned(),
        BROWSER.replace('\n', "\r\n"),
        BROWSER.trim_end().into(),
    ] {
        let file = file_part(&armor).unwrap();
        assert_eq!(file.name, FILENAME);
        assert_eq!(file.media_type, MEDIA_TYPE);
        assert_eq!(STANDARD.decode(file.data_base64).unwrap(), armor.as_bytes());
    }
}

#[test]
fn rejects_partial_or_mislabeled_data_with_constant_errors() {
    let mut binary = Vec::new();
    ArmoredReader::new(BROWSER.as_bytes())
        .read_to_end(&mut binary)
        .unwrap();
    let header_end = binary.windows(4).position(|w| w == b"--- ").unwrap() + 4 + 43 + 1;
    let header = std::str::from_utf8(&binary[..header_end]).unwrap();
    let altered = |header: String| wrap(&[header.as_bytes(), &binary[header_end..]].concat());
    let invalid = [
        "private fixture marker".into(),
        wrap(b"private fixture marker"),
        BROWSER.replace("-----END AGE ENCRYPTED FILE-----", ""),
        format!("{BROWSER}private fixture marker"),
        format!("{BROWSER}{BROWSER}"),
        "x".repeat(MAX_ARMOR_BYTES + 1),
        altered(header.replace("org/v1", "org/v2")),
        altered(header.replace("-> X25519 ", "-> scrypt ")),
        altered(header.replace("-> X25519 ", "-> another-recipient ")),
        altered(header.replace("-> X25519 ", "-> X25519 x ")),
        altered(header.replace("-> X25519 ", "-> X25519 ?")),
        altered(header.replace("bcTk", "")),
        altered(header.replace("--- ", "--- ?")),
        wrap(&binary[..header_end - 1]),
        wrap(&binary[..header_end + NONCE_BYTES - 1]),
        wrap(&binary[..header_end + NONCE_BYTES + TAG_BYTES]),
    ];
    for armor in invalid {
        assert_eq!(
            file_part(&armor).unwrap_err().to_string(),
            "invalid armored age handoff"
        );
    }
}
