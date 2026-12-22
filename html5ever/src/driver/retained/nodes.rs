// Copyright 2014-2017 The html5ever Project Developers. See the
// COPYRIGHT file at the top-level directory of this distribution.
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Handles to the nodes that a session refers to.

use crate::interface::Tracer;
use crate::{ExpandedName, QualName};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::hash::Hash;
use std::rc::{Rc, Weak};

struct Entry<H> {
    id: H,
    /// The name, if this is an element.
    name: Option<QualName>,
    mathml_annotation_xml_integration_point: bool,
}

/// A node that the parser, a request or its reply refers to.
///
/// [`Session::trace_handles`](super::Session::trace_handles) reports the node as
/// long as a clone of this exists.
pub struct Node<H>(Rc<Entry<H>>);

impl<H> Clone for Node<H> {
    fn clone(&self) -> Self {
        Node(self.0.clone())
    }
}

impl<H> Node<H> {
    /// The handle of the node in the tree of the caller.
    pub fn id(&self) -> &H {
        &self.0.id
    }

    pub(super) fn name(&self) -> ExpandedName<'_> {
        self.0.name.as_ref().expect("not an element").expanded()
    }

    pub(super) fn is_mathml_annotation_xml_integration_point(&self) -> bool {
        self.0.mathml_annotation_xml_integration_point
    }
}

/// All nodes that a session refers to. Some of them are only held by the methods
/// of the tree builder that wait for a reply.
pub(super) struct Nodes<H> {
    entries: RefCell<Vec<Weak<Entry<H>>>>,
    /// Remove dead entries when there are this many.
    prune_at: Cell<usize>,
}

impl<H> Default for Nodes<H> {
    fn default() -> Self {
        Nodes {
            entries: Default::default(),
            prune_at: Cell::new(64),
        }
    }
}

impl<H> Nodes<H> {
    pub(super) fn node(&self, id: H) -> Node<H> {
        self.insert(id, None, false)
    }

    pub(super) fn element(
        &self,
        id: H,
        name: QualName,
        mathml_annotation_xml_integration_point: bool,
    ) -> Node<H> {
        self.insert(id, Some(name), mathml_annotation_xml_integration_point)
    }

    fn insert(
        &self,
        id: H,
        name: Option<QualName>,
        mathml_annotation_xml_integration_point: bool,
    ) -> Node<H> {
        let entry = Rc::new(Entry {
            id,
            name,
            mathml_annotation_xml_integration_point,
        });
        let mut entries = self.entries.borrow_mut();
        if entries.len() >= self.prune_at.get() {
            entries.retain(|entry| entry.strong_count() != 0);
            self.prune_at.set(entries.len() * 2 + 64);
        }
        entries.push(Rc::downgrade(&entry));
        Node(entry)
    }
}

impl<H: Clone + Eq + Hash> Nodes<H> {
    pub(super) fn trace(&self, tracer: &dyn Tracer<Handle = H>) {
        let mut traced = HashSet::new();
        for entry in self.entries.borrow().iter().filter_map(Weak::upgrade) {
            if traced.insert(entry.id.clone()) {
                tracer.trace_handle(&entry.id);
            }
        }
    }
}
