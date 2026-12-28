// Copyright 2014-2017 The html5ever Project Developers. See the
// COPYRIGHT file at the top-level directory of this distribution.
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! A parser that can stop in the middle of a token.
//!
//! A [`Parser`](crate::Parser) calls its [`TreeSink`](crate::interface::TreeSink)
//! for every operation on the tree. That does not work if an operation runs code
//! that uses the parser again. In a browser, inserting an element can run a custom
//! element reaction, and the reaction can call `document.write`, which parses its
//! input right there, between two steps of the algorithm that inserts the element.
//!
//! A [`Session`] never calls out. Its caller steps the parser and gets each
//! operation as a [`Request`]. The caller performs the operation, runs whatever
//! follows from it, and completes the request. In the meantime nothing in the
//! session is borrowed, so the caller can insert input and begin another drive that
//! parses it, on the same tokenizer and stack of open elements.
//!
//! ```
//! use html5ever::driver::retained::{Operation, Session, Step};
//!
//! let mut last_node = 0;
//! let mut session = Session::document(last_node, Default::default());
//! session.append_input("<p>Hello".into());
//! session.request_eof();
//!
//! let mut elements = vec![];
//! let drive = session.begin_drive(None);
//! loop {
//!     let request = match session.step(drive) {
//!         Step::Request(request) => request,
//!         Step::Completed => break,
//!         _ => unreachable!("no scripts, and the input is complete"),
//!     };
//!     match &request.operation {
//!         Operation::CreateElement { name, .. } => {
//!             elements.push(name.local.to_string());
//!             last_node += 1;
//!             request.complete_node(last_node);
//!         },
//!         _ => request.complete(),
//!     }
//! }
//! assert_eq!(elements, ["html", "head", "body", "p"]);
//! ```

mod input;
mod nodes;
mod request;

pub use self::input::InputBoundary;
pub use self::nodes::Node;
pub(crate) use self::request::Requests;
pub use self::request::{CreationContext, Operation, Request};

use self::input::Input;
use self::nodes::Nodes;
use crate::interface::tree_builder::element_flags;
use crate::interface::Tracer;
use crate::tendril::StrTendril;
use crate::tokenizer::{
    BufferQueue, CharacterTokens, NullCharacterToken, ParseError, Token, TokenSink,
    TokenSinkResult, Tokenizer, TokenizerOpts,
};
use crate::tree_builder::TreeBuilder;
use crate::{local_name, ns, Attribute, ParseOpts, QualName, TokenizerResult};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::future::Future;
use std::hash::Hash;
use std::pin::Pin;
use std::rc::{Rc, Weak};
use std::task::{Context, Poll, Waker};

/// The sink of the tokenizer. The tokenizer cannot wait, so this only queues the
/// tokens, and the driver passes them to the tree builder between two steps of the
/// tokenizer.
struct TokenQueue<H> {
    tree_builder: TreeBuilder<Node<H>, Requests<H>>,
    tokens: RefCell<Vec<(Token, u64)>>,
    /// What the tokenizer reads from.
    input: BufferQueue,
    /// The input after the first token of a step. The tokenizer can only read it
    /// after the tree builder has processed that token.
    held_back: BufferQueue,
}

impl<H: Clone + Eq + Hash> TokenSink for TokenQueue<H> {
    type Handle = Node<H>;

    fn process_token(&self, token: Token, line_number: u64) -> TokenSinkResult<Node<H>> {
        if !matches!(token, ParseError(_)) {
            self.tokens.borrow_mut().push((token, line_number));
            if !self.input.is_empty() {
                self.input.swap_with(&self.held_back);
            }
        }
        TokenSinkResult::Continue
    }

    fn adjusted_current_node_present_but_not_in_html_namespace(&self) -> bool {
        self.tree_builder
            .adjusted_current_node_present_but_not_in_html_namespace()
    }
}

/// The state of the parser, which all drives share.
struct Core<H> {
    tokenizer: Tokenizer<TokenQueue<H>>,
    input: Input,
    nodes: Rc<Nodes<H>>,
    eof_requested: Cell<bool>,
    /// A drive is processing the end of the input.
    ending: Cell<bool>,
    /// The end-of-file token was processed. Input no longer has an effect, but the
    /// last elements were not reported as popped yet.
    ended: Cell<bool>,
    completed: Cell<bool>,
    fragment_initialized: Cell<bool>,
    /// The active insertion points. The last one is current.
    scopes: RefCell<Vec<(u64, InputBoundary)>>,
    next_scope: Cell<u64>,
}

impl<H: Clone + Eq + Hash> Core<H> {
    async fn drive(self: Rc<Self>, limit: Option<InputBoundary>) -> TokenizerResult<Node<H>> {
        if self.ended.get() {
            return TokenizerResult::Done;
        }
        if !self.fragment_initialized.replace(true) {
            self.tokenizer.sink.tree_builder.initialize_fragment().await;
        }
        let mut result = self.run().await;
        if matches!(result, TokenizerResult::Done)
            && limit.is_none()
            && self.eof_requested.get()
            && !self.ending.replace(true)
        {
            result = self.finish().await;
            self.ending.set(false);
        }
        // Whoever comes next, a script or more input, finds the text in the tree.
        self.tokenizer.sink.tree_builder.sink.flush_text().await;
        result
    }

    /// Parse until the input runs out or something interrupts the tokenizer.
    async fn run(&self) -> TokenizerResult<Node<H>> {
        let queue = &self.tokenizer.sink;
        let first = queue.tokens.borrow().len();
        loop {
            if queue.input.is_empty() {
                if let Some(chunk) = self.input.lend() {
                    queue.input.push_back(chunk);
                }
            }
            let can_continue = self.tokenizer.feed_step(&queue.input);
            if queue.tokens.borrow().len() == first {
                if !can_continue {
                    self.input.take_back(&queue.input);
                    if self.input.is_exhausted() {
                        return TokenizerResult::Done;
                    }
                }
                continue;
            }

            // Other input can be inserted before the next character while the tokens are
            // processed. The tokenizer must not know anything about that character.
            self.tokenizer.unread_char(&queue.held_back);
            self.input.take_back(&queue.held_back);
            let mut ignore_lf = self.tokenizer.take_ignore_lf();
            if ignore_lf && self.input.skip_line_feed() {
                ignore_lf = false;
            }
            let interruption = self.process_tokens(first).await;
            if ignore_lf {
                self.tokenizer.set_ignore_lf();
            }
            if let Some(interruption) = interruption {
                return interruption;
            }
        }
    }

    /// Pass the queued tokens to the tree builder, starting with the one at index
    /// `first`. The tokens before it belong to a drive that is waiting.
    async fn process_tokens(&self, first: usize) -> Option<TokenizerResult<Node<H>>> {
        let queue = &self.tokenizer.sink;
        while queue.tokens.borrow().len() > first {
            let (token, line_number) = queue.tokens.borrow_mut().remove(first);
            let answer = self.process_token(token, line_number).await;
            // Only a tag is answered with something else than `Continue`, and a tag
            // is the last token of its step.
            let interruption = self.tokenizer.resume_after_token(answer);
            // Now the tokenizer and the tree builder are both ready for other input.
            queue.tree_builder.sink.report_popped().await;
            if interruption.is_some() {
                return interruption;
            }
        }
        None
    }

    /// Pass one token to the tree builder. Characters are collected as pending text. Any
    /// other token inserts that text first, even if the tree builder then ignores the token.
    async fn process_token(&self, token: Token, line_number: u64) -> TokenSinkResult<Node<H>> {
        let tree_builder = &self.tokenizer.sink.tree_builder;
        if !matches!(token, CharacterTokens(_) | NullCharacterToken) {
            tree_builder.sink.flush_text().await;
        }
        tree_builder.process_token(token, line_number).await
    }

    /// Parse the end of the input.
    async fn finish(&self) -> TokenizerResult<Node<H>> {
        let queue = &self.tokenizer.sink;
        let first = queue.tokens.borrow().len();
        loop {
            self.tokenizer.emit_end_of_input();
            if queue.tokens.borrow().len() == first + 1 {
                break;
            }
            // There are tokens before the end-of-file token, from an unfinished
            // character reference for example. More input can be inserted while they
            // are processed, so look for the end again.
            queue.tokens.borrow_mut().pop();
            let interruption = self.process_tokens(first).await;
            debug_assert!(interruption.is_none());
            let result = self.run().await;
            if !matches!(result, TokenizerResult::Done) {
                return result;
            }
        }
        let (token, line_number) = queue.tokens.borrow_mut().remove(first);
        let answer = self.process_token(token, line_number).await;
        debug_assert!(matches!(answer, TokenSinkResult::Continue));
        self.ended.set(true);
        queue.tree_builder.end();
        queue.tree_builder.sink.report_popped().await;
        self.completed.set(true);
        TokenizerResult::Done
    }
}

/// One call of [`Session::begin_drive`] that has not returned yet.
struct Frame<H> {
    id: DriveId,
    limit: Option<InputBoundary>,
    /// The script that interrupted this drive and was not acknowledged yet.
    pending_script: Option<Node<H>>,
    /// `pending_script` is done, but a drive that began later is not.
    script_completed: bool,
    queued_scripts: VecDeque<Node<H>>,
    future: DriveFuture<H>,
}

type DriveFuture<H> = Pin<Box<dyn Future<Output = TokenizerResult<Node<H>>>>>;

/// Identifies a drive of a [`Session`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DriveId(u64);

/// What a drive needs from the caller.
pub enum Step<H> {
    /// Perform an operation and complete the request.
    Request(Request<H>),
    /// Prepare and run a script, then call [`Session::acknowledge_script`].
    Script(Node<H>),
    /// See [`TokenizerResult::EncodingIndicator`]. The drive can be stepped again.
    EncodingIndicator(StrTendril),
    /// The drive has parsed its input and is over.
    NeedInput,
    /// The drive is over, and so is the document.
    Completed,
    /// The drive cannot continue: a drive that began later is not over, or a
    /// request or a script has to be completed first.
    Suspended,
}

/// A parser whose caller performs the operations on the tree.
///
/// `H` identifies a node in the tree of the caller. Dropping the session cancels
/// all drives.
pub struct Session<H> {
    core: Rc<Core<H>>,
    frames: Vec<Frame<H>>,
    last_drive: u64,
}

impl<H: Clone + Eq + Hash + 'static> Session<H> {
    /// Create a parser for the document `root`.
    pub fn document(root: H, opts: ParseOpts) -> Session<H> {
        let nodes = Rc::new(Nodes::default());
        let sink = Requests::new(nodes.node(root), None, nodes.clone());
        let tree_builder = TreeBuilder::retained(sink, None, None, opts.tree_builder);
        Session::new(tree_builder, opts.tokenizer, nodes)
    }

    /// Create a parser for a fragment.
    ///
    /// The root `html` element of the fragment parsing algorithm goes into the
    /// document `root`, and the nodes that would be its children go into `target`.
    /// The other arguments are the context element with its name and attributes, and
    /// the form element that is its closest inclusive ancestor.
    pub fn fragment(
        root: H,
        target: H,
        context: H,
        name: QualName,
        attrs: Vec<Attribute>,
        form: Option<H>,
        opts: ParseOpts,
    ) -> Session<H> {
        let nodes = Rc::new(Nodes::default());
        let flags = element_flags(&name, &attrs, false);
        let context = nodes.element(context, name, flags.mathml_annotation_xml_integration_point);
        let form = form.map(|form| {
            let name = QualName::new(None, ns!(html), local_name!("form"));
            nodes.element(form, name, false)
        });
        let sink = Requests::new(nodes.node(root), Some(nodes.node(target)), nodes.clone());
        let tree_builder = TreeBuilder::retained(sink, Some(context), form, opts.tree_builder);
        let initial_state =
            tree_builder.tokenizer_state_for_context_elem(opts.tree_builder.scripting_enabled);
        let tokenizer_opts = TokenizerOpts {
            initial_state: Some(initial_state),
            ..opts.tokenizer
        };
        Session::new(tree_builder, tokenizer_opts, nodes)
    }

    fn new(
        tree_builder: TreeBuilder<Node<H>, Requests<H>>,
        opts: TokenizerOpts,
        nodes: Rc<Nodes<H>>,
    ) -> Session<H> {
        let is_fragment = tree_builder.is_fragment();
        let sink = TokenQueue {
            tree_builder,
            tokens: Default::default(),
            input: Default::default(),
            held_back: Default::default(),
        };
        Session {
            core: Rc::new(Core {
                tokenizer: Tokenizer::new(sink, opts),
                input: Default::default(),
                nodes,
                eof_requested: Cell::new(false),
                ending: Cell::new(false),
                ended: Cell::new(false),
                completed: Cell::new(false),
                fragment_initialized: Cell::new(!is_fragment),
                scopes: Default::default(),
                next_scope: Cell::new(0),
            }),
            frames: vec![],
            last_drive: 0,
        }
    }

    /// Add input at the end.
    pub fn append_input(&self, input: StrTendril) {
        self.core.input.push_back(input)
    }

    /// Report that no more input is going to be appended. A drive without a limit
    /// parses the end of the document after the input.
    pub fn request_eof(&self) {
        self.core.eof_requested.set(true)
    }

    /// Has the end of the document been parsed?
    pub fn is_complete(&self) -> bool {
        self.core.completed.get()
    }

    /// Copy the input that was not parsed yet.
    pub fn unread_input(&self) -> String {
        self.core.input.to_text()
    }

    /// Mark the position before the next input character. Input inserted there goes
    /// before the position. Use [`Self::release_boundary`] when it is no longer
    /// needed.
    pub fn insertion_point(&self) -> InputBoundary {
        self.core.input.insertion_point()
    }

    /// Mark the end of the input that is there now.
    pub fn end_point(&self) -> InputBoundary {
        self.core.input.end()
    }

    /// Insert input at a position. Returns the end of the inserted input, which can
    /// be the limit of a drive. Returns `None` if the position was released or
    /// belongs to a different session.
    pub fn insert(&self, point: InputBoundary, input: StrTendril) -> Option<InputBoundary> {
        self.core.input.insert(point, input)
    }

    /// Forget a position in the input.
    pub fn release_boundary(&self, boundary: InputBoundary) {
        self.core.input.release(boundary)
    }

    /// Make the position before the next input character the current insertion
    /// point, for as long as the result or a clone of it exists.
    pub fn author_input_scope(&self) -> InputScope<H> {
        let core = &self.core;
        let point = core.input.insertion_point();
        let id = core.next_scope.get();
        core.next_scope.set(id + 1);
        core.scopes.borrow_mut().push((id, point));
        InputScope {
            _lease: Rc::new(ScopeLease {
                core: Rc::downgrade(core),
                id,
                point,
            }),
        }
    }

    /// Like [`Self::author_input_scope`], for running the script that interrupted
    /// the current drive. Returns `None` if `script` is not that script.
    ///
    /// The insertion point is defined when the script runs. If the script had to
    /// wait, input that was inserted in the meantime comes after it.
    pub fn script_input_scope(&self, drive: DriveId, script: &H) -> Option<InputScope<H>> {
        let frame = self.frames.last()?;
        (frame.id == drive && frame.is_waiting_for(script)).then(|| self.author_input_scope())
    }

    /// Is there a current insertion point?
    pub fn has_insertion_point(&self) -> bool {
        !self.core.scopes.borrow().is_empty()
    }

    /// Insert input at the current insertion point. Returns the end of the inserted
    /// input, or `None` if there is no insertion point.
    pub fn write_input(&self, input: StrTendril) -> Option<InputBoundary> {
        let (_, point) = *self.core.scopes.borrow().last()?;
        self.insert(point, input)
    }

    /// Begin to parse the input up to `limit`, or all of it. Drives that began
    /// earlier wait until this one is over.
    pub fn begin_drive(&mut self, limit: Option<InputBoundary>) -> DriveId {
        self.last_drive += 1;
        let id = DriveId(self.last_drive);
        self.frames.push(Frame {
            id,
            limit,
            pending_script: None,
            script_completed: false,
            queued_scripts: Default::default(),
            future: Box::pin(self.core.clone().drive(limit)),
        });
        id
    }

    /// The drive that can continue, and its limit.
    pub fn current_drive(&self) -> Option<(DriveId, Option<InputBoundary>)> {
        self.frames.last().map(|frame| (frame.id, frame.limit))
    }

    /// Continue a drive until it needs something from the caller.
    ///
    /// # Panics
    ///
    /// If the limit of the drive was released or belongs to a different session.
    pub fn step(&mut self, drive: DriveId) -> Step<H> {
        let Some(frame) = self.current_frame(drive) else {
            return Step::Suspended;
        };
        if frame.pending_script.is_some() {
            return Step::Suspended;
        }
        if let Some(script) = frame.queued_scripts.pop_front() {
            frame.pending_script = Some(script.clone());
            return Step::Script(script);
        }

        let limit = frame.limit;
        let core = self.core.clone();
        assert!(core.input.set_limit(limit), "unknown limit");
        let frame = self.frames.last_mut().expect("found above");
        let result = frame
            .future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()));

        let Poll::Ready(result) = result else {
            return match core.tokenizer.sink.tree_builder.sink.take_pending() {
                Some(request) => Step::Request(request),
                None => Step::Suspended,
            };
        };
        match result {
            TokenizerResult::Done => {
                self.frames.pop();
                if core.completed.get() {
                    Step::Completed
                } else {
                    Step::NeedInput
                }
            },
            TokenizerResult::Script(node) => {
                frame.pending_script = Some(node.clone());
                frame.future = Box::pin(core.drive(limit));
                Step::Script(node)
            },
            TokenizerResult::EncodingIndicator(encoding) => {
                frame.future = Box::pin(core.drive(limit));
                Step::EncodingIndicator(encoding)
            },
        }
    }

    /// Return a script from the next step of the current drive, before the drive
    /// goes on. This is for scripts that the caller inserted while it performed an
    /// operation. Returns `false` if `drive` is not the current drive.
    pub fn queue_script_after_operation(&mut self, drive: DriveId, script: H) -> bool {
        let script = self.core.nodes.node(script);
        let Some(frame) = self.current_frame(drive) else {
            return false;
        };
        frame.queued_scripts.push_back(script);
        true
    }

    /// Report that the script that interrupted the current drive is done. Returns
    /// `false`, and does nothing, if the drive is not waiting for `script`.
    pub fn acknowledge_script(&mut self, drive: DriveId, script: &H) -> bool {
        let Some(frame) = self
            .current_frame(drive)
            .filter(|frame| frame.is_waiting_for(script))
        else {
            return false;
        };
        frame.pending_script = None;
        frame.script_completed = false;
        true
    }

    /// Report that the script that interrupted `drive` is done, but that a later
    /// drive is not over. [`Self::take_completed_parent`] returns the drive when it
    /// can continue. Returns `false`, and does nothing, if the drive is the current
    /// one or is not waiting for `script`.
    pub fn defer_script_completion(&mut self, drive: DriveId, script: &H) -> bool {
        let Some((_, earlier)) = self.frames.split_last_mut() else {
            return false;
        };
        let Some(frame) = earlier.iter_mut().find(|frame| {
            frame.id == drive && frame.is_waiting_for(script) && !frame.script_completed
        }) else {
            return false;
        };
        frame.script_completed = true;
        true
    }

    /// If the script of the current drive was reported to be done before, return
    /// the drive to continue with. Without any drive this begins one if the end of
    /// the document has not been parsed yet but [`Self::request_eof`] was called.
    pub fn take_completed_parent(&mut self) -> Option<(DriveId, Option<InputBoundary>)> {
        if let Some(frame) = self.frames.last_mut() {
            if !std::mem::take(&mut frame.script_completed) {
                return None;
            }
            frame.pending_script = None;
            return self.current_drive();
        }
        (self.core.eof_requested.get() && !self.is_complete())
            .then(|| (self.begin_drive(None), None))
    }

    /// Call the tracer for every node the session refers to, also for nodes in
    /// requests and scripts that the caller holds.
    pub fn trace_handles(&self, tracer: &dyn Tracer<Handle = H>) {
        self.core.nodes.trace(tracer)
    }

    fn current_frame(&mut self, drive: DriveId) -> Option<&mut Frame<H>> {
        self.frames.last_mut().filter(|frame| frame.id == drive)
    }
}

impl<H: Eq> Frame<H> {
    fn is_waiting_for(&self, script: &H) -> bool {
        self.pending_script
            .as_ref()
            .is_some_and(|pending| pending.id() == script)
    }
}

/// Keeps an insertion point of a [`Session`] active. The session can be dropped
/// earlier.
pub struct InputScope<H> {
    _lease: Rc<ScopeLease<H>>,
}

impl<H> Clone for InputScope<H> {
    fn clone(&self) -> Self {
        InputScope {
            _lease: self._lease.clone(),
        }
    }
}

struct ScopeLease<H> {
    core: Weak<Core<H>>,
    id: u64,
    point: InputBoundary,
}

impl<H> Drop for ScopeLease<H> {
    fn drop(&mut self) {
        if let Some(core) = self.core.upgrade() {
            core.scopes.borrow_mut().retain(|(id, _)| *id != self.id);
            core.input.release(self.point);
        }
    }
}
