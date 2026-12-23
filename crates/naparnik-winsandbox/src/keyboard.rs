//! What the keys of the keyboard type: the terminal UI tells by it the release of a key from a
//! character that no key has.

use std::ptr;

use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyboardLayout, GetKeyboardLayoutList, HKL, MAPVK_VK_TO_CHAR, MapVirtualKeyExW,
};

/// The characters the keys type without Shift, Ctrl and Alt, in every keyboard layout of the
/// session (Latin letters as capitals).
pub fn plain_characters() -> Vec<char> {
    let mut found: Vec<char> = layouts()
        .into_iter()
        .flat_map(|layout| (1..=0xFF).filter_map(move |key| plain_character(key, layout)))
        .collect();
    found.sort_unstable();
    found.dedup();
    found
}

fn layouts() -> Vec<HKL> {
    // SAFETY: with the length 0 nothing is written; the call returns the number of layouts.
    let count = unsafe { GetKeyboardLayoutList(0, ptr::null_mut()) };
    let mut list: Vec<HKL> = vec![ptr::null_mut(); usize::try_from(count).unwrap_or(0)];
    if !list.is_empty() {
        // SAFETY: `list` has room for `count` layouts.
        let filled = unsafe { GetKeyboardLayoutList(count, list.as_mut_ptr()) };
        list.truncate(usize::try_from(filled).unwrap_or(0));
    }
    // SAFETY: no pointers; 0 is the current thread.
    list.push(unsafe { GetKeyboardLayout(0) });
    list
}

fn plain_character(key: u32, layout: HKL) -> Option<char> {
    // SAFETY: the layout comes from the system; a key it does not have gives 0.
    let typed = unsafe { MapVirtualKeyExW(key, MAPVK_VK_TO_CHAR, layout) };
    // The character is in the low word; the top bit marks a dead key.
    char::from_u32(typed & 0xFFFF).filter(|c| *c != '\0')
}

#[cfg(test)]
mod tests {
    use super::plain_characters;

    #[test]
    fn the_keys_type_the_space_and_the_digits_block_but_no_dash() {
        let plain = plain_characters();
        for c in [' ', '*', '+'] {
            assert!(plain.contains(&c), "{c:?} is missing: {plain:?}");
        }
        for c in ['—', '№', '\0'] {
            assert!(!plain.contains(&c), "{c:?} is there: {plain:?}");
        }
    }
}
