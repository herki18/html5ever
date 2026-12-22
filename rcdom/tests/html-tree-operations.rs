// Copyright 2014-2017 The html5ever Project Developers. See the
// COPYRIGHT file at the top-level directory of this distribution.
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Tests for the calls the tree builder makes on its `TreeSink`, where the
//! resulting tree alone does not tell whether they were made.

use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::{parse_document, Attribute, ExpandedName, ParseOpts, QualName};
use markup5ever::interface::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use markup5ever_rcdom::{Handle, NodeData, RcDom};
use std::borrow::Cow;
use std::cell::RefCell;

/// An `RcDom` that records the calls under test.
#[derive(Default)]
struct RecordingDom {
    dom: RcDom,
    /// Elements passed to `attach_declarative_shadow`: the host and the template.
    attached: RefCell<Vec<(Handle, Handle)>>,
}

impl TreeSink for RecordingDom {
    type Handle = Handle;
    type Output = Self;
    type ElemName<'a> = ExpandedName<'a>;

    fn finish(self) -> Self {
        self
    }

    fn attach_declarative_shadow(
        &self,
        location: &Handle,
        template: &Handle,
        _attrs: &[Attribute],
    ) -> bool {
        self.attached
            .borrow_mut()
            .push((location.clone(), template.clone()));
        true
    }

    fn parse_error(&self, msg: Cow<'static, str>) {
        self.dom.parse_error(msg)
    }
    fn get_document(&self) -> Handle {
        self.dom.get_document()
    }
    fn get_template_contents(&self, target: &Handle) -> Handle {
        self.dom.get_template_contents(target)
    }
    fn set_quirks_mode(&self, mode: QuirksMode) {
        self.dom.set_quirks_mode(mode)
    }
    fn same_node(&self, x: &Handle, y: &Handle) -> bool {
        self.dom.same_node(x, y)
    }
    fn elem_name<'a>(&'a self, target: &'a Handle) -> ExpandedName<'a> {
        self.dom.elem_name(target)
    }
    fn create_element(&self, name: QualName, attrs: Vec<Attribute>, flags: ElementFlags) -> Handle {
        self.dom.create_element(name, attrs, flags)
    }
    fn create_comment(&self, text: StrTendril) -> Handle {
        self.dom.create_comment(text)
    }
    fn create_pi(&self, target: StrTendril, data: StrTendril) -> Handle {
        self.dom.create_pi(target, data)
    }
    fn append(&self, parent: &Handle, child: NodeOrText<Handle>) {
        self.dom.append(parent, child)
    }
    fn append_before_sibling(&self, sibling: &Handle, child: NodeOrText<Handle>) {
        self.dom.append_before_sibling(sibling, child)
    }
    fn append_based_on_parent_node(
        &self,
        element: &Handle,
        prev_element: &Handle,
        child: NodeOrText<Handle>,
    ) {
        self.dom
            .append_based_on_parent_node(element, prev_element, child)
    }
    fn append_doctype_to_document(&self, name: StrTendril, public: StrTendril, system: StrTendril) {
        self.dom.append_doctype_to_document(name, public, system)
    }
    fn add_attrs_if_missing(&self, target: &Handle, attrs: Vec<Attribute>) {
        self.dom.add_attrs_if_missing(target, attrs)
    }
    fn remove_from_parent(&self, target: &Handle) {
        self.dom.remove_from_parent(target)
    }
    fn reparent_children(&self, node: &Handle, new_parent: &Handle) {
        self.dom.reparent_children(node, new_parent)
    }
}

fn parse(html: &str) -> RecordingDom {
    parse_document(RecordingDom::default(), ParseOpts::default()).one(html)
}

fn name(node: &Handle) -> &str {
    match &node.data {
        NodeData::Element { name, .. } => &name.local,
        _ => panic!("not an element"),
    }
}

#[test]
fn shadowrootmode_is_ascii_case_insensitive() {
    for (mode, attaches) in [
        ("open", true),
        ("closed", true),
        ("OPEN", true),
        ("cLoSeD", true),
        ("open ", false),
        ("", false),
    ] {
        let sink = parse(&format!(
            "<div><template shadowrootmode='{mode}'></template>"
        ));
        let attached = sink.attached.borrow();
        assert_eq!(attached.len(), usize::from(attaches), "mode {mode:?}");
        if attaches {
            assert_eq!(name(&attached[0].0), "div");
            assert_eq!(name(&attached[0].1), "template");
        }
    }
}
