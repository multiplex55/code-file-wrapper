//! Original physical lines and their byte ranges, including original terminators.
use crate::context::OriginalLines;
use std::{num::NonZeroUsize, ops::Range};

pub(crate) fn lines(text: &str) -> impl Iterator<Item = (usize, Range<usize>, &str)> {
    let mut start = 0;
    text.split_inclusive('\n').enumerate().map(move |(i, raw)| {
        let end = start + raw.len();
        let bytes = start..end;
        start = end;
        (i + 1, bytes, raw)
    })
}

pub(crate) fn range(first: usize, last: usize) -> OriginalLines {
    OriginalLines {
        first: NonZeroUsize::new(first).expect("one-based source line"),
        last: NonZeroUsize::new(last).expect("one-based source line"),
    }
}

pub(crate) fn merge(mut ranges: Vec<OriginalLines>) -> Vec<OriginalLines> {
    ranges.sort_unstable_by_key(|r| r.first);
    let mut merged: Vec<OriginalLines> = Vec::new();
    for next in ranges {
        if let Some(last) = merged
            .last_mut()
            .filter(|last| next.first.get() <= last.last.get().saturating_add(1))
        {
            last.last = last.last.max(next.last);
        } else {
            merged.push(next);
        }
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_lines_and_union_preserve_coordinates() {
        let text = "é\r\nx\n終";
        assert_eq!(
            lines(text).collect::<Vec<_>>(),
            [(1, 0..4, "é\r\n"), (2, 4..6, "x\n"), (3, 6..9, "終")]
        );
        assert_eq!(
            merge(vec![
                range(4, 7),
                range(1, 2),
                range(3, 4),
                range(1, 2),
                range(9, 9)
            ]),
            [range(1, 7), range(9, 9)]
        );
    }
}
