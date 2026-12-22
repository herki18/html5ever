// Copyright 2014-2017 The html5ever Project Developers. See the
// COPYRIGHT file at the top-level directory of this distribution.
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! What the retained driver needs from the tokenizer, whose sink only queues the
//! tokens: running it one step at a time, and handing it the answer to a tag
//! after the step that emitted the tag.

use super::{states, ProcessResult, TokenSink, TokenSinkResult, Tokenizer};
use crate::buffer_queue::BufferQueue;
use crate::tendril::StrTendril;
use crate::TokenizerResult;

impl<Sink: TokenSink> Tokenizer<Sink> {
    /// Like [`Tokenizer::feed`], but for a single step of the state machine.
    /// Returns whether the tokenizer can continue without more input.
    pub(crate) fn feed_step(&self, input: &BufferQueue) -> bool {
        if self.discard_bom.get() {
            let Some(c) = input.peek() else {
                return false;
            };
            if c == '\u{feff}' {
                input.next();
            }
            self.discard_bom.set(false);
        }
        matches!(self.step(input), ProcessResult::Continue)
    }

    /// Do what `emit_current_tag` does with the answer of its sink. Returns the
    /// interruption that the answer asks for, if any.
    pub(crate) fn resume_after_token<Handle>(
        &self,
        answer: TokenSinkResult<Handle>,
    ) -> Option<TokenizerResult<Handle>> {
        match answer {
            TokenSinkResult::Continue => {},
            TokenSinkResult::Plaintext => self.switch_to(states::Plaintext),
            TokenSinkResult::RawData(kind) => self.switch_to(states::RawData(kind)),
            // The state is `Data` already, unless input that was parsed while the token was
            // processed changed it.
            TokenSinkResult::Script(node) => return Some(TokenizerResult::Script(node)),
            TokenSinkResult::EncodingIndicator(encoding) => {
                return Some(TokenizerResult::EncodingIndicator(encoding));
            },
        }
        None
    }

    /// Input that was parsed while the token was processed can have ended in a character
    /// reference. Like any other unfinished token it is lost when the state changes.
    fn switch_to(&self, state: states::State) {
        self.char_ref_tokenizer.take();
        self.state.set(state);
    }

    /// Emit the tokens for the end of the input. More input can follow: the end
    /// belongs to the caller, not to a parser that runs while the caller waits.
    pub(crate) fn emit_end_of_input(&self) {
        self.end();
        self.at_eof.set(false);
        self.reconsume.set(false);
    }

    /// Put the character that the next step would read again back in front of `input`,
    /// if there is one.
    pub(crate) fn unread_char(&self, input: &BufferQueue) {
        if !self.reconsume.take() {
            return;
        }
        let mut c = self.current_char.get();
        if c == '\n' {
            self.current_line.set(self.current_line.get() - 1);
            if self.ignore_lf.take() {
                c = '\r';
            }
        }
        input.push_front(StrTendril::from_char(c));
    }

    /// Was the last character a CR, so that a LF after it belongs to the same newline?
    /// The tokenizer forgets about it.
    pub(crate) fn take_ignore_lf(&self) -> bool {
        self.ignore_lf.take()
    }

    pub(crate) fn set_ignore_lf(&self) {
        self.ignore_lf.set(true);
    }
}
