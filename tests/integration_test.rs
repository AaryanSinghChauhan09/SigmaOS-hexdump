//! Integration tests for SigmaOS-hexdump.
//!
//! Expected outputs were captured from the reference `hexdump` CLI on
//! fixture inputs; the AAA blocks below assert byte-identical rendering.

use sigmaos_hexdump_lib::{add_default, add_fmt, add_preset, dump, rewrite_rules, Hexdump};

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

#[test]
fn end_address_unit_suppresses_following_units() {
    // Arrange: %_A marks its format unit ignored; an ignored unit also
    // suppresses later units, and the end-address unit prints once at EOF
    let data = b"ABCDEFGH";
    let mut hex = Hexdump::default();
    add_fmt("\"%_Ax\\n\" 1/1 \"%02x\"", &mut hex).expect("format should parse");

    // Act
    let rendered = out(&mut hex, data);

    // Assert
    assert_eq!(rendered, "8\n");
}

#[test]
fn address_only_format_produces_no_output() {
    // Arrange: %_A consumes no bytes -> block size 0 -> no address -> empty
    let data = b"ABCDEFGH";
    let mut hex = Hexdump::default();
    add_fmt("\"%_Ax\"", &mut hex).expect("format should parse");

    // Act
    let rendered = out(&mut hex, data);

    // Assert
    assert_eq!(rendered, "");
}

#[test]
fn address_unit_reports_running_offset() {
    // Arrange: lowercase %_a prints the address per repetition
    let data = b"ABCD";
    let mut hex = Hexdump::default();
    add_fmt("2 \"%_p\" \"%_ax\"", &mut hex).expect("format should parse");

    // Act
    let rendered = out(&mut hex, data);

    // Assert
    assert_eq!(rendered, "AB2CD4");
}

#[test]
fn float_conversion_applies_sign_flags() {
    // Arrange: '+' flag must prefix positive float results
    let data = [0x00u8, 0x00, 0x00, 0x00, 0x00, 0x00, 0xf0, 0x3f]; // 1.0
    let mut hex = Hexdump::default();
    add_fmt("\"%+.0E\"", &mut hex).expect("format should parse");

    // Act
    let rendered = out(&mut hex, &data);

    // Assert
    assert_eq!(rendered, "+1E+00");
}

#[test]
fn precision_zero_suppresses_zero_value() {
    // Arrange: %.0x of 0 prints nothing (0 flag also suppressed);
    // the partial block pads via the literal-only remainder
    let data = [0x00u8];
    let mut hex = Hexdump::default();
    add_fmt("\"%5.0x|\" 1/1 \"%c\"", &mut hex).expect("format should parse");

    // Act
    let rendered = out(&mut hex, &data);

    // Assert
    assert_eq!(rendered, "     |");
}

#[test]
fn string_conversion_stops_at_nul() {
    // Arrange: %s with precision consumes that many bytes but printf's
    // %s semantics stop the string at the first NUL
    let data = b"AB\0CD";
    let mut hex = Hexdump::default();
    add_fmt("\"%.4s|\"", &mut hex).expect("format should parse");

    // Act
    let rendered = out(&mut hex, data);

    // Assert
    assert_eq!(rendered, "AB|D|");
}

#[test]
fn string_conversion_requires_precision_or_count() {
    // Arrange & Act & Assert: bare %s is rejected at rewrite time
    let mut hex = Hexdump::default();
    add_fmt("\"%s\"", &mut hex).expect("unit should parse");
    assert!(rewrite_rules(&mut hex).is_err());
}

#[test]
fn zero_byte_count_format_produces_no_output() {
    // Arrange: empty format -> block size 0 -> no address -> empty output
    let data = b"AB";
    let mut hex = Hexdump::default();
    add_fmt("\"\"", &mut hex).expect("empty format should parse");

    // Act
    let rendered = out(&mut hex, data);

    // Assert
    assert_eq!(rendered, "");
}
