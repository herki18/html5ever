// Copyright 2014-2017 The html5ever Project Developers. See the
// COPYRIGHT file at the top-level directory of this distribution.
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The parts of the tree builder that are not the same for a [`TreeSink`] and for
//! the retained driver. `#[suspendable]` derives everything else.

use super::types::{InsertionMode, InsertionPoint};
use super::{create_element_with_flags, AppendNode, TreeBuilder, TreeBuilderOpts, TreeSink};
use crate::driver::retained::{CreationContext, Node, Requests};
use crate::{expanded_name, local_name, ns, Attribute, QualName};
use std::cell::{Cell, RefCell};
use std::hash::Hash;

/// With a `TreeSink`.
impl<Handle, Sink> TreeBuilder<Handle, Sink>
where
    Handle: Clone,
    Sink: TreeSink<Handle = Handle>,
{
    /// Create an element that is going to be inserted at `_location`.
    pub(super) fn create_element_at(
        &self,
        _location: &InsertionPoint<Handle>,
        name: QualName,
        attrs: Vec<Attribute>,
        had_duplicate_attributes: bool,
    ) -> Handle {
        create_element_with_flags(&self.sink, name, attrs, had_duplicate_attributes)
    }

    /// Insert an element that the parser just created.
    pub(super) fn insert_element_at(&self, location: InsertionPoint<Handle>, element: Handle) {
        self.insert_at(location, AppendNode(element));
    }

    /// The index in the list of active formatting elements of an element that was at
    /// `index` before the last operation. A `TreeSink` cannot change the list.
    pub(super) fn formatting_index_after_operation(
        &self,
        _element: &Handle,
        index: usize,
    ) -> Option<usize> {
        Some(index)
    }

    /// Like [`Self::formatting_index_after_operation`], for the stack of open elements.
    pub(super) fn stack_index_after_operation(
        &self,
        _element: &Handle,
        index: usize,
    ) -> Option<usize> {
        Some(index)
    }

    /// Can the adoption agency algorithm go on after an operation?
    pub(super) fn can_continue_adoption(
        &self,
        _formatting_element: &Handle,
        _furthest_block: &Handle,
    ) -> bool {
        true
    }
}

/// With the retained driver.
impl<H: Clone + Eq + Hash> TreeBuilder<Node<H>, Requests<H>> {
    /// Create a tree builder for a document, or for a fragment if there is a
    /// context element. For a fragment, [`Self::initialize_fragment`] has to run
    /// before the first token.
    pub(crate) fn retained(
        sink: Requests<H>,
        context_elem: Option<Node<H>>,
        form_elem: Option<Node<H>>,
        opts: TreeBuilderOpts,
    ) -> Self {
        let mut template_modes = vec![];
        if let Some(context_elem) = &context_elem {
            if sink.elem_name(context_elem) == expanded_name!(html "template") {
                template_modes.push(InsertionMode::InTemplate);
            }
        }
        TreeBuilder {
            opts,
            mode: Cell::new(InsertionMode::Initial),
            orig_mode: Cell::new(None),
            template_modes: RefCell::new(template_modes),
            pending_table_text: Default::default(),
            quirks_mode: Cell::new(opts.quirks_mode),
            doc_handle: sink.get_document(),
            open_elems: Default::default(),
            active_formatting: Default::default(),
            head_elem: Default::default(),
            form_elem: RefCell::new(form_elem),
            frameset_ok: Cell::new(true),
            ignore_lf: Default::default(),
            foster_parenting: Default::default(),
            context_elem: RefCell::new(context_elem),
            current_line: Cell::new(1),
            sink,
        }
    }

    /// The steps of [`TreeBuilder::new_for_fragment`] that perform operations.
    pub(crate) async fn initialize_fragment(&self) {
        self.create_root(vec![]).await;
        let root = self.html_elem().clone();
        self.sink.set_fragment_root(root);
        let mode = self.reset_insertion_mode();
        self.mode.set(mode);
    }

    pub(super) async fn create_element_at(
        &self,
        location: &InsertionPoint<Node<H>>,
        name: QualName,
        attrs: Vec<Attribute>,
        had_duplicate_attributes: bool,
    ) -> Node<H> {
        let context = CreationContext {
            location: location.clone(),
            fragment: self.is_fragment(),
        };
        self.sink
            .create_element(name, attrs, had_duplicate_attributes, context)
            .await
    }

    pub(super) async fn insert_element_at(
        &self,
        location: InsertionPoint<Node<H>>,
        element: Node<H>,
    ) {
        self.sink.insert_element(location, element).await;
    }

    /// The index in the list of active formatting elements of an element that was at
    /// `_index` before the last operation. Another drive can have changed the list, or
    /// have removed the element.
    pub(super) fn formatting_index_after_operation(
        &self,
        element: &Node<H>,
        _index: usize,
    ) -> Option<usize> {
        self.position_in_active_formatting(element)
    }

    /// Like [`Self::formatting_index_after_operation`], for the stack of open elements.
    pub(super) fn stack_index_after_operation(
        &self,
        element: &Node<H>,
        _index: usize,
    ) -> Option<usize> {
        self.open_elems_with_limit()
            .iter()
            .position(|open| self.sink.same_node(open, element))
    }

    /// Can the adoption agency algorithm go on after an operation?
    ///
    /// It moves nodes between the formatting element and the furthest block. Another
    /// drive that ran in the meantime can have closed one of them. The specification
    /// does not say what happens then (<https://github.com/whatwg/html/issues/12327>).
    /// The algorithm stops: what it did so far and what the other drive did stays, and
    /// the parser goes on with the next token.
    pub(super) fn can_continue_adoption(
        &self,
        formatting_element: &Node<H>,
        furthest_block: &Node<H>,
    ) -> bool {
        self.stack_index_after_operation(formatting_element, 0)
            .is_some()
            && self
                .stack_index_after_operation(furthest_block, 0)
                .is_some()
            && self
                .position_in_active_formatting(formatting_element)
                .is_some()
    }
}
