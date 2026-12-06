//! Exact selected-file candidate verification; hashes are not equality proof.
use crate::context::Cancellation;
use std::io::{self, Read};

pub(crate) fn equal(
    mut left: impl Read,
    mut right: impl Read,
    mut remaining: usize,
    cancel: &Cancellation,
    mut charge: impl FnMut(usize) -> io::Result<()>,
) -> io::Result<bool> {
    let mut a = [0; 8192];
    let mut b = [0; 8192];
    while remaining > 0 {
        cancel.check()?;
        let n = remaining.min(a.len());
        charge(n)?;
        left.read_exact(&mut a[..n])?;
        right.read_exact(&mut b[..n])?;
        if a[..n] != b[..n] {
            return Ok(false);
        }
        remaining -= n;
    }
    Ok(left.read(&mut a[..1])? == 0 && right.read(&mut b[..1])? == 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_candidate_must_match_original_bytes_and_eof() {
        let cancel = Cancellation::default();
        assert!(equal(&b"abc"[..], &b"abc"[..], 3, &cancel, |_| Ok(())).unwrap());
        assert!(!equal(&b"abc"[..], &b"abd"[..], 3, &cancel, |_| Ok(())).unwrap());
        assert!(!equal(&b"abc"[..], &b"abcd"[..], 3, &cancel, |_| Ok(())).unwrap());
    }
}
