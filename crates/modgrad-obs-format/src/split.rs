//! Streaming line splitter over byte chunks (design `obs-client-side.md`
//! §4.1, review r12).
//!
//! Invariants, the ones the native file reader always had:
//!
//! * A line is cut at `\n`; a chunk boundary may fall anywhere, including
//!   inside a line, so the unfinished tail is carried to the next
//!   [`LineSplitter::feed`]. The lines produced do not depend on how the
//!   input was chunked.
//! * A line longer than `max_line` bytes is consumed without being kept
//!   ([`Piece::Overlong`]); the carry never grows past `max_line`.
//! * A final segment with no newline is *never* produced as a line: it is a
//!   torn tail ([`LineSplitter::finish`] reports it, [`LineSplitter::pending`]
//!   sizes it). A live reader simply keeps feeding; the tail completes when
//!   its newline arrives.

use alloc::vec::Vec;

/// What [`LineSplitter::feed`] hands to its callback.
#[derive(Debug, PartialEq, Eq)]
pub enum Piece<'a> {
    /// One newline-terminated line, without the newline (may be empty).
    Line(&'a [u8]),
    /// A newline-terminated line longer than the cap: consumed, not kept.
    Overlong,
}

#[derive(Debug, Clone)]
pub struct LineSplitter {
    max_line: usize,
    carry: Vec<u8>,
    over: bool,
}

impl LineSplitter {
    pub fn new(max_line: usize) -> Self {
        LineSplitter { max_line, carry: Vec::new(), over: false }
    }

    /// Bytes of an unfinished line held back (0 when the input so far ended
    /// on a newline). An overlong unfinished line counts as 1.
    pub fn pending(&self) -> usize {
        if self.over { self.carry.len().max(1) } else { self.carry.len() }
    }

    /// Split `chunk`; every line completed by it goes to `f`, in order.
    pub fn feed(&mut self, chunk: &[u8], mut f: impl FnMut(Piece<'_>)) {
        let mut rest = chunk;
        while !rest.is_empty() {
            let (take, done) = match rest.iter().position(|&b| b == b'\n') {
                Some(i) => (i, true),
                None => (rest.len(), false),
            };
            let seg = &rest[..take];
            rest = &rest[(take + usize::from(done)).min(rest.len())..];
            if self.over {
                // discarding until the newline
            } else if self.carry.is_empty() && done {
                // whole line inside this chunk: no copy
                f(if seg.len() > self.max_line { Piece::Overlong } else { Piece::Line(seg) });
                continue;
            } else if self.carry.len() + seg.len() > self.max_line {
                self.over = true;
                self.carry.clear();
            } else {
                self.carry.extend_from_slice(seg);
            }
            if done {
                if self.over {
                    self.over = false;
                    f(Piece::Overlong);
                } else {
                    f(Piece::Line(&self.carry));
                    self.carry.clear();
                }
            }
        }
    }

    /// End of input: drop the torn tail, if any, and say whether there was one.
    pub fn finish(&mut self) -> bool {
        let torn = self.pending() > 0;
        self.carry.clear();
        self.over = false;
        torn
    }
}
