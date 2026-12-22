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
    /// Refuse to attach shadow roots.
    refuse_shadow_roots: bool,
    /// Every element created.
    created: RefCell<Vec<Handle>>,
    /// Elements popped off the stack of open elements.
    popped: RefCell<Vec<Handle>>,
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
        !self.refuse_shadow_roots
    }

    fn pop(&self, node: &Handle) {
        self.popped.borrow_mut().push(node.clone());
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
        let element = self.dom.create_element(name, attrs, flags);
        self.created.borrow_mut().push(element.clone());
        element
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

/// The elements popped while parsing `html`, without `html`, `head` and `body`.
fn popped(html: &str) -> Vec<String> {
    let sink = parse(html);
    let popped = sink.popped.borrow();
    popped
        .iter()
        .map(|node| name(node).to_owned())
        .filter(|name| !matches!(&**name, "html" | "head" | "body"))
        .collect()
}

#[test]
fn every_element_that_leaves_the_stack_is_popped() {
    // An end tag that closes other elements.
    assert_eq!(popped("<div><span><u></div>"), ["u", "span", "div"]);
    // Implied by a start tag.
    assert_eq!(popped("<p><custom><p>"), ["custom", "p", "p"]);
    // "Clear the stack back to a table context".
    assert_eq!(
        popped("<table><tr><td>x</td><tbody></table>"),
        ["td", "tr", "tbody", "tbody", "table"]
    );
    // Foreign content.
    assert_eq!(popped("<svg><g><path></g></svg>"), ["path", "g", "svg"]);
    // A frameset replaces the body.
    assert_eq!(
        popped("<div><p></p></div><frameset></frameset>"),
        ["p", "div", "frameset"]
    );
    // The adoption agency without a furthest block.
    assert_eq!(popped("<b><u></b>"), ["u", "b"]);
    // The adoption agency with a node that is not a formatting element (13.6).
    // The clone of `b` is the current node at the end.
    assert_eq!(popped("<b><custom><div></b>"), ["custom", "b", "b", "div"]);
}

/// The adoption agency replaces an element on the stack by its clone (13.7).
#[test]
fn element_replaced_by_its_clone_is_popped() {
    assert_eq!(popped("<a><b><div></a>"), ["b", "a", "a", "div", "b"]);
}

#[test]
fn elements_are_popped_once() {
    let sink = parse(
        "<table><b><tr><td><select><option>a<option>b</table>\
         <a><div><a></div><p><b><i><u><s><div></b></p><template><td></template>",
    );
    let popped = sink.popped.borrow();
    for (index, node) in popped.iter().enumerate() {
        assert!(
            popped[..index]
                .iter()
                .all(|other| !sink.same_node(node, other)),
            "{} was popped twice",
            name(node)
        );
    }
}

#[test]
fn refused_shadow_root_inserts_the_template_it_was_offered() {
    let sink = RecordingDom {
        refuse_shadow_roots: true,
        ..Default::default()
    };
    let sink = parse_document(sink, ParseOpts::default())
        .one("<div><template shadowrootmode=open id=x><b></b></template><i></i></div>");
    let attached = sink.attached.borrow();
    let (host, template) = &attached[0];
    let created = sink.created.borrow();
    let templates = created.iter().filter(|node| name(node) == "template");
    assert_eq!(templates.count(), 1);

    let children = host.children.borrow();
    assert_eq!(children.len(), 2);
    assert!(sink.same_node(&children[0], template));
    assert_eq!(name(&children[1]), "i");
    let contents = sink.get_template_contents(template);
    assert_eq!(name(&contents.children.borrow()[0]), "b");
}
