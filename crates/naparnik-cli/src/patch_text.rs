//! Git writes UTF-8 headers and the original lines of each file into the same patch.

/// For display only. A Windows-1251 line that is also valid UTF-8 is read as UTF-8.
pub(crate) fn decode(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len());
    for line in bytes.split_inclusive(|&b| b == b'\n') {
        match std::str::from_utf8(line) {
            Ok(line) => text.push_str(line),
            Err(_) => text.extend(line.iter().copied().map(windows_1251)),
        }
    }
    text
}

fn windows_1251(byte: u8) -> char {
    // 0x80..0xff. Byte 0x98 is undefined.
    const HIGH: [char; 128] = [
        'Ђ', 'Ѓ', '‚', 'ѓ', '„', '…', '†', '‡', '€', '‰', 'Љ', '‹', 'Њ', 'Ќ', 'Ћ', 'Џ', 'ђ', '‘',
        '’', '“', '”', '•', '–', '—', '\u{fffd}', '™', 'љ', '›', 'њ', 'ќ', 'ћ', 'џ', '\u{a0}', 'Ў',
        'ў', 'Ј', '¤', 'Ґ', '¦', '§', 'Ё', '©', 'Є', '\u{ab}', '¬', '\u{ad}', '®', 'Ї', '°', '±',
        'І', 'і', 'ґ', 'µ', '¶', '·', 'ё', '№', 'є', '\u{bb}', 'ј', 'Ѕ', 'ѕ', 'ї', 'А', 'Б', 'В',
        'Г', 'Д', 'Е', 'Ж', 'З', 'И', 'Й', 'К', 'Л', 'М', 'Н', 'О', 'П', 'Р', 'С', 'Т', 'У', 'Ф',
        'Х', 'Ц', 'Ч', 'Ш', 'Щ', 'Ъ', 'Ы', 'Ь', 'Э', 'Ю', 'Я', 'а', 'б', 'в', 'г', 'д', 'е', 'ж',
        'з', 'и', 'й', 'к', 'л', 'м', 'н', 'о', 'п', 'р', 'с', 'т', 'у', 'ф', 'х', 'ц', 'ч', 'ш',
        'щ', 'ъ', 'ы', 'ь', 'э', 'ю', 'я',
    ];
    if byte.is_ascii() {
        char::from(byte)
    } else {
        HIGH[usize::from(byte - 0x80)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_utf8_and_decodes_only_the_other_lines_even_without_a_final_lf() {
        let mut bytes = "+++ b/Отчёт\n-Ёж\n".as_bytes().to_vec();
        bytes.extend_from_slice(b"+\xa8\xe6 \xb9 1 \x97 \xff\r\n \xb8");
        assert_eq!(decode(&bytes), "+++ b/Отчёт\n-Ёж\n+Ёж № 1 — я\r\n ё");
    }
}
