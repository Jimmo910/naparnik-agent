use super::Format;
use super::office::kind;

// Tiny stored entries with distinct local and central headers. No decompression or CRC needed
// to identify the package type.
fn archive(entries: &[&str]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut catalog = Vec::new();
    for name in entries {
        let mut local = [0_u8; 30];
        local[..4].copy_from_slice(b"PK\x03\x04");
        local[4] = 20;
        local[18] = 4;
        local[22] = 4;
        local[26] = name.len() as u8;
        let mut central = [0_u8; 46];
        central[..4].copy_from_slice(b"PK\x01\x02");
        central[6..32].copy_from_slice(&local[4..30]);
        central[42..].copy_from_slice(&(out.len() as u32).to_le_bytes());
        catalog.extend(central);
        catalog.extend(name.as_bytes());
        out.extend(local);
        out.extend(name.as_bytes());
        out.extend(b"<a/>");
    }
    let mut end = [0_u8; 22];
    end[..4].copy_from_slice(b"PK\x05\x06");
    end[8] = entries.len() as u8;
    end[10] = entries.len() as u8;
    end[12..16].copy_from_slice(&(catalog.len() as u32).to_le_bytes());
    end[16..20].copy_from_slice(&(out.len() as u32).to_le_bytes());
    out.extend(catalog);
    out.extend(end);
    out
}

#[test]
fn other_packages_are_not_reported_as_damaged_documents() {
    use super::{Reason, Refusal};

    let check = |bytes: &[u8], reason| {
        assert_eq!(
            Format::detect("list.docx", bytes),
            Err(Refusal::new("list.docx", reason))
        );
    };
    check(&archive(&["index.xml"]), Reason::Mismatch);
    let types = "[Content_Types].xml";
    check(&archive(&[types, "ppt/presentation.xml"]), Reason::Mismatch);
    let mut doc = archive(&[types, "word/document.xml"]);
    doc.pop();
    check(&doc, Reason::Damaged);
}

#[test]
fn the_package_parts_distinguish_word_and_excel() {
    let types = "[Content_Types].xml";
    let word = "word/document.xml";
    let excel = "xl/workbook.xml";
    for (part, expected, correct, wrong) in [
        (word, Format::Docx, "p.docx", "p.xlsx"),
        (excel, Format::Xlsx, "p.xlsx", "p.docx"),
    ] {
        let bytes = archive(&[types, "_rels/.rels", part]);
        assert_eq!(kind(&bytes), Some(expected));
        assert_eq!(Format::detect(correct, &bytes), Ok(expected));
        assert!(Format::detect(wrong, &bytes).is_err());
        assert!(Format::detect("p.zip", &bytes).is_err());
        for length in 0..bytes.len() {
            assert!(kind(&bytes[..length]).is_none());
        }
    }
    for other in [
        archive(&[types, "ppt/presentation.xml"]),
        archive(&[types, word, excel]),
        archive(&[types, "word/document.xml.bak"]),
        archive(&[word]),
        archive(&[types, word, "word/vbaProject.bin"]),
        b"PK\x03\x04[Content_Types].xml word/document.xml".to_vec(),
    ] {
        assert!(kind(&other).is_none());
    }
}

#[test]
fn numbered_main_parts_and_ascii_case_are_accepted_only_once() {
    let types = "[content_TYPES].XML";
    for (part, name, expected) in [
        ("word/document2.xml", "invoice.docx", Format::Docx),
        ("Word/DOCUMENT27.Xml", "invoice.docx", Format::Docx),
        ("XL/WorkBook109.XML", "total.xlsx", Format::Xlsx),
    ] {
        let bytes = archive(&[types, part]);
        assert_eq!(Format::detect(name, &bytes), Ok(expected));
        for extra in [
            "word/document.xml",
            "xl/workbook.xml",
            "WORD/VBAPROJECT.BIN",
        ] {
            assert!(kind(&archive(&[types, part, extra])).is_none());
        }
    }
    for bad in [
        "word/document2.xml.bak",
        "word/documentA.xml",
        "xl/workbook-4.xml",
    ] {
        assert!(kind(&archive(&["[Content_Types].xml", bad])).is_none());
    }
}

#[test]
fn forged_sizes_offsets_and_an_inconsistent_local_name_are_refused() {
    let bytes = archive(&["[Content_Types].xml", "xl/workbook.xml"]);
    for index in [30, bytes.len() - 3, bytes.len() - 9, bytes.len() - 11] {
        let mut bad = bytes.clone();
        bad[index] = 0xff;
        assert!(kind(&bad).is_none());
    }
}
