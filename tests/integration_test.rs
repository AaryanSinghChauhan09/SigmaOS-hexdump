//! Integration tests for SigmaOS-hexdump.
//!
//! Expected outputs were captured from the reference `hexdump` CLI on
//! fixture inputs; the AAA blocks below assert byte-identical rendering.

use sigmaos_hexdump_lib::{add_default, add_fmt, add_preset, dump, Hexdump};

fn out(hex: &mut Hexdump, data: &[u8]) -> String {
    String::from_utf8(dump(data, hex).expect("dump should succeed")).expect("utf8 output")
}

#[test]
fn default_layout_matches_reference() {
    // Arrange
    let data = b"Hello, World!\n";
    let mut hex = Hexdump::default();
    add_default(&mut hex).expect("default format should parse");

    // Act
    let rendered = out(&mut hex, data);

    // Assert
    assert_eq!(
        rendered,
        "0000000 6548 6c6c 2c6f 5720 726f 646c 0a21     \n000000e\n"
    );
}

#[test]
fn canonical_layout_matches_reference() {
    // Arrange
    let data = b"Hello, World!\n";
    let mut hex = Hexdump::default();
    add_preset(&mut hex, 'C').expect("-C preset should parse");

    // Act
    let rendered = out(&mut hex, data);

    // Assert
    assert_eq!(
        rendered,
        "00000000  48 65 6c 6c 6f 2c 20 57  6f 72 6c 64 21 0a        |Hello, World!.|\n0000000e\n"
    );
}

#[test]
fn identical_blocks_are_suppressed() {
    // Arrange: 64 identical bytes -> two full 16-byte blocks then a dup
    let data = [b'A'; 64];
    let mut hex = Hexdump::default();
    add_preset(&mut hex, 'C').expect("-C preset should parse");

    // Act
    let rendered = out(&mut hex, &data);

    // Assert
    assert_eq!(
        rendered,
        "00000000  41 41 41 41 41 41 41 41  41 41 41 41 41 41 41 41  |AAAAAAAAAAAAAAAA|\n*\n00000040\n"
    );
}

#[test]
fn no_squeeze_prints_every_block() {
    // Arrange
    let data = [b'A'; 64];
    let mut hex = Hexdump {
        no_squeeze: true,
        ..Hexdump::default()
    };
    add_preset(&mut hex, 'C').expect("-C preset should parse");

    // Act
    let rendered = out(&mut hex, &data);

    // Assert
    assert!(!rendered.contains('*'));
    assert_eq!(rendered.matches("AAAAAAAAAAAAAAAA").count(), 4);
    assert!(rendered.ends_with("00000040\n"));
}

#[test]
fn custom_format_spec_renders_bytes() {
    // Arrange: offset + four hex bytes per line
    let data = [0x00u8, 0x01, 0x02, 0x03];
    let mut hex = Hexdump::default();
    add_fmt("\"%07.7_ax \" 4/1 \"%02x \" \"\\n\"", &mut hex).expect("format should parse");

    // Act
    let rendered = out(&mut hex, &data);

    // Assert
    assert_eq!(rendered, "0000000 00 01 02 03\n");
}

#[test]
fn length_option_truncates_input() {
    // Arrange
    let data = b"Hello, World!\n";
    let mut hex = Hexdump {
        length: Some(5),
        ..Hexdump::default()
    };
    add_default(&mut hex).expect("default format should parse");

    // Act
    let rendered = out(&mut hex, data);

    // Assert
    assert!(rendered.contains("0000005"));
    assert!(!rendered.contains("6f72"));
}
