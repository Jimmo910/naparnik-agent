//! The form of a Russian word after a number, shared by the texts that name a count.

/// The form of a word after `n`: of one, of two to four, of the rest.
pub(crate) fn plural(n: u64, [one, few, many]: [&'static str; 3]) -> &'static str {
    match (n % 10, n % 100) {
        (1, r) if r != 11 => one,
        (2..=4, r) if !(12..=14).contains(&r) => few,
        _ => many,
    }
}
