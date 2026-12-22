// Copyright 2014-2017 The html5ever Project Developers. See the
// COPYRIGHT file at the top-level directory of this distribution.
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The unread input of a session, and the positions in it that have a meaning
//! outside of the tokenizer.

use crate::tendril::StrTendril;
use crate::tokenizer::BufferQueue;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};

/// A position in the input of one [`Session`](super::Session).
///
/// It stays between the same two characters when input before it is read or when
/// input is inserted elsewhere. Input inserted at an insertion point goes before
/// that point, so that the next insertion there follows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputBoundary {
    input: u64,
    index: u64,
}

struct Position {
    boundary: InputBoundary,
    /// Distance from the start of the unread input, in bytes.
    offset: usize,
    is_insertion_point: bool,
}

/// The unread input, except for the part lent to the tokenizer.
///
/// The tokenizer reads from a [`BufferQueue`] of its own. It gets the input one
/// chunk at a time with [`Input::lend`], and [`Input::take_back`] returns what is
/// left. Every other method expects that nothing is lent.
pub(super) struct Input {
    chunks: RefCell<VecDeque<StrTendril>>,
    /// Length in bytes of the chunks that were lent since the last `take_back`.
    lent: Cell<usize>,
    positions: RefCell<Vec<Position>>,
    /// The tokenizer must not read past this position.
    limit: Cell<Option<InputBoundary>>,
    /// Distinguishes the boundaries of different sessions.
    identity: u64,
    next_index: Cell<u64>,
}

impl Default for Input {
    fn default() -> Input {
        static NEXT_IDENTITY: AtomicU64 = AtomicU64::new(0);
        Input {
            chunks: Default::default(),
            lent: Cell::new(0),
            positions: Default::default(),
            limit: Cell::new(None),
            identity: NEXT_IDENTITY.fetch_add(1, Ordering::Relaxed),
            next_index: Cell::new(0),
        }
    }
}

impl Input {
    /// Take the next chunk of input for the tokenizer, if there is any before the
    /// limit.
    pub(super) fn lend(&self) -> Option<StrTendril> {
        let mut chunks = self.chunks.borrow_mut();
        let mut chunk = chunks.pop_front()?;
        if let Some(limit) = self.limit.get().and_then(|limit| self.offset(limit)) {
            let visible = limit.saturating_sub(self.lent.get());
            if visible < chunk.len() {
                let hidden = chunk.len() - visible;
                chunks.push_front(chunk.subtendril(visible as u32, hidden as u32));
                chunk.pop_back(hidden as u32);
            }
            if visible == 0 {
                return None;
            }
        }
        self.lent.set(self.lent.get() + chunk.len());
        Some(chunk)
    }

    /// Return the lent input that the tokenizer did not read, and move all
    /// positions by the length of the input that it did read.
    pub(super) fn take_back(&self, unread: &BufferQueue) {
        let mut rest = vec![];
        while let Some(chunk) = unread.pop_front() {
            rest.push(chunk);
        }
        let len: usize = rest.iter().map(|chunk| chunk.len()).sum();
        let mut chunks = self.chunks.borrow_mut();
        for chunk in rest.into_iter().rev() {
            chunks.push_front(chunk);
        }

        let lent = self.lent.take();
        for position in self.positions.borrow_mut().iter_mut() {
            // The tokenizer can also put back characters it had read before.
            position.offset = (position.offset + len).saturating_sub(lent);
        }
    }

    /// Is there no input before the limit?
    pub(super) fn is_exhausted(&self) -> bool {
        self.chunks.borrow().is_empty()
            || self.limit.get().and_then(|limit| self.offset(limit)) == Some(0)
    }

    /// If the next character is a line feed, skip it. Returns `false` if there is no
    /// next character yet.
    pub(super) fn skip_line_feed(&self) -> bool {
        let mut chunks = self.chunks.borrow_mut();
        let Some(chunk) = chunks.front_mut() else {
            return false;
        };
        if chunk.starts_with('\n') {
            chunk.pop_front(1);
            if chunk.is_empty() {
                chunks.pop_front();
            }
            for position in self.positions.borrow_mut().iter_mut() {
                position.offset = position.offset.saturating_sub(1);
            }
        }
        true
    }

    pub(super) fn push_back(&self, text: StrTendril) {
        if !text.is_empty() {
            self.chunks.borrow_mut().push_back(text);
        }
    }

    /// A copy of all unread input, also the input after the limit.
    pub(super) fn to_text(&self) -> String {
        self.chunks.borrow().iter().map(|chunk| &**chunk).collect()
    }

    /// Mark the position before the next unread character, to insert input there.
    pub(super) fn insertion_point(&self) -> InputBoundary {
        self.mark(0, true)
    }

    /// Mark the end of the input that is there now.
    pub(super) fn end(&self) -> InputBoundary {
        let len = self.chunks.borrow().iter().map(|chunk| chunk.len()).sum();
        self.mark(len, false)
    }

    /// Insert `text` at a position and return the position after it. Returns
    /// `None` if the position was released or belongs to a different session.
    pub(super) fn insert(&self, at: InputBoundary, text: StrTendril) -> Option<InputBoundary> {
        let offset = self.offset(at)?;
        let len = text.len();
        if len != 0 {
            let mut chunks = self.chunks.borrow_mut();
            let mut index = 0;
            let mut remaining = offset;
            while remaining != 0 && remaining >= chunks[index].len() {
                remaining -= chunks[index].len();
                index += 1;
            }
            if remaining != 0 {
                let chunk = &mut chunks[index];
                let tail_len = chunk.len() - remaining;
                let tail = chunk.subtendril(remaining as u32, tail_len as u32);
                chunk.pop_back(tail_len as u32);
                index += 1;
                chunks.insert(index, tail);
            }
            chunks.insert(index, text);

            for position in self.positions.borrow_mut().iter_mut() {
                if position.offset > offset
                    || (position.offset == offset && position.is_insertion_point)
                {
                    position.offset += len;
                }
            }
        }
        Some(self.mark(offset + len, false))
    }

    /// Set the position up to which the tokenizer can read. Returns `false` if the
    /// position was released or belongs to a different session.
    #[must_use]
    pub(super) fn set_limit(&self, limit: Option<InputBoundary>) -> bool {
        if limit.is_some_and(|limit| self.offset(limit).is_none()) {
            return false;
        }
        self.limit.set(limit);
        true
    }

    pub(super) fn release(&self, boundary: InputBoundary) {
        self.positions
            .borrow_mut()
            .retain(|position| position.boundary != boundary);
    }

    fn mark(&self, offset: usize, is_insertion_point: bool) -> InputBoundary {
        let index = self.next_index.get();
        self.next_index.set(index + 1);
        let boundary = InputBoundary {
            input: self.identity,
            index,
        };
        self.positions.borrow_mut().push(Position {
            boundary,
            offset,
            is_insertion_point,
        });
        boundary
    }

    fn offset(&self, boundary: InputBoundary) -> Option<usize> {
        self.positions
            .borrow()
            .iter()
            .find(|position| position.boundary == boundary)
            .map(|position| position.offset)
    }
}

#[cfg(test)]
mod test {
    use super::*;

    /// Read up to `count` characters like the tokenizer does.
    fn read(input: &Input, mut count: usize) -> String {
        let queue = BufferQueue::default();
        let mut text = String::new();
        while count != 0 {
            let Some(c) = queue.next() else {
                match input.lend() {
                    Some(chunk) => queue.push_back(chunk),
                    None => break,
                }
                continue;
            };
            text.push(c);
            count -= 1;
        }
        input.take_back(&queue);
        text
    }

    #[test]
    fn insertions_at_one_point_keep_their_order() {
        let input = Input::default();
        input.push_back("abc".into());
        input.push_back("def".into());
        assert_eq!(read(&input, 1), "a");
        let point = input.insertion_point();
        assert_eq!(read(&input, 0), "");
        input.insert(point, "1".into()).unwrap();
        input.insert(point, "é2".into()).unwrap();
        assert_eq!(input.to_text(), "1é2bcdef");
        assert_eq!(read(&input, 5), "1é2bc");
        // The point has been read past. It is now at the start of the input.
        input.insert(point, "3".into()).unwrap();
        assert_eq!(input.to_text(), "3def");
    }

    #[test]
    fn insertion_in_a_chunk() {
        let input = Input::default();
        input.push_back("ab".into());
        let end = input.end();
        input.push_back("cd".into());
        let middle = input.insert(end, "-".into()).unwrap();
        assert_eq!(input.to_text(), "ab-cd");
        assert_eq!(read(&input, 1), "a");
        input.insert(middle, "+".into()).unwrap();
        // `end` is not an insertion point: it stays where the input ended.
        input.insert(end, "=".into()).unwrap();
        assert_eq!(input.to_text(), "b=-+cd");
    }

    #[test]
    fn limit_hides_the_input_after_it() {
        let input = Input::default();
        input.push_back("tail".into());
        let point = input.insertion_point();
        let first = input.insert(point, "one".into()).unwrap();
        let second = input.insert(point, "two".into()).unwrap();
        for (limit, text) in [(first, "one"), (first, ""), (second, "two")] {
            assert!(input.set_limit(Some(limit)));
            assert_eq!(read(&input, 100), text);
        }
        assert!(input.set_limit(None));
        assert_eq!(read(&input, 100), "tail");
    }

    #[test]
    fn positions_move_back_with_characters_that_are_put_back() {
        let input = Input::default();
        input.push_back("&noxyz".into());
        let start = input.insertion_point();
        let queue = BufferQueue::default();
        queue.push_back(input.lend().unwrap());
        for _ in 0..3 {
            queue.next();
        }
        input.take_back(&queue);
        queue.push_front("no".into());
        input.take_back(&queue);
        assert_eq!(input.to_text(), "noxyz");
        input.insert(start, "|".into()).unwrap();
        assert_eq!(input.to_text(), "no|xyz");
    }

    #[test]
    fn skipped_line_feed_moves_the_positions() {
        let input = Input::default();
        assert!(!input.skip_line_feed());
        input.push_back("\n".into());
        let end = input.end();
        input.push_back("ab".into());
        assert!(input.skip_line_feed());
        assert!(input.skip_line_feed());
        input.insert(end, "|".into()).unwrap();
        assert_eq!(input.to_text(), "|ab");
    }

    #[test]
    fn foreign_and_released_boundaries_are_rejected() {
        let a = Input::default();
        let b = Input::default();
        let point = a.insertion_point();
        b.insertion_point();
        assert!(b.insert(point, "x".into()).is_none());
        assert!(!b.set_limit(Some(point)));
        assert!(a.insert(point, "x".into()).is_some());
        a.release(point);
        assert!(a.insert(point, "x".into()).is_none());
        assert!(!a.set_limit(Some(point)));
    }
}
