//! The letters a list sorted by title can skip to.

/// `#`, for what comes before A (digits and signs), then A to Z.
pub const LETTERS: [char; 27] = [
    '#', 'A', 'B', 'C', 'D', 'E', 'F', 'G', 'H', 'I', 'J', 'K', 'L', 'M', 'N', 'O', 'P', 'Q', 'R',
    'S', 'T', 'U', 'V', 'W', 'X', 'Y', 'Z',
];

/// How many of `titles`, in the order they are listed, come before those of
/// `letter`: where the list skips to. With none of that letter it is where
/// they would be.
pub fn start<S: AsRef<str>>(
    titles: impl IntoIterator<Item = S>,
    letter: char,
    descending: bool,
) -> usize {
    let letter = letter.to_ascii_lowercase();
    let before = |title: &str| {
        let first = title.chars().flat_map(char::to_lowercase).next();
        match (letter, descending) {
            ('#', false) => false,
            ('#', true) => first.is_some_and(|c| c >= 'a'),
            (_, false) => first.is_none_or(|c| c < letter),
            (_, true) => first.is_some_and(|c| c > letter),
        }
    };
    titles
        .into_iter()
        .take_while(|title| before(title.as_ref()))
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_letter_starts_after_the_titles_before_it() {
        let up = ["", "[REC]", "12 Days", "amelie", "Bay", "Dawn", "Élite"];
        for (letter, at) in [('#', 0), ('A', 3), ('B', 4), ('C', 5), ('D', 5), ('Z', 6)] {
            assert_eq!(start(up, letter, false), at, "{letter}");
        }
        let down = ["Élite", "Dawn", "Bay", "amelie", "12 Days", ""];
        for (letter, at) in [('Z', 1), ('D', 1), ('C', 2), ('A', 3), ('#', 4)] {
            assert_eq!(start(down, letter, true), at, "{letter}");
        }
        assert_eq!(start(["A", "B"], 'S', false), 2, "past the last");
    }
}
