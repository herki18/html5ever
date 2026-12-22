// Copyright 2014-2017 The html5ever Project Developers. See the
// COPYRIGHT file at the top-level directory of this distribution.
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! An `RcDom` that is built by the retained driver.

use html5ever::driver::retained::{InputBoundary, Operation, Request, Session, Step};
use html5ever::interface::{NodeOrText, TreeSink};
use html5ever::tree_builder::{create_element_with_flags, InsertionPoint};
use html5ever::{Attribute, ParseOpts, QualName};
use markup5ever_rcdom::{Handle, Node, NodeData, RcDom};
use std::hash::{Hash, Hasher};
use std::rc::Rc;

/// A node of an `RcDom`, compared by identity.
#[derive(Clone)]
pub struct Id(pub Handle);

impl PartialEq for Id {
    fn eq(&self, other: &Id) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Id {}

impl Hash for Id {
    fn hash<S: Hasher>(&self, state: &mut S) {
        Rc::as_ptr(&self.0).hash(state)
    }
}

type NodeRef = html5ever::driver::retained::Node<Id>;

fn parent(node: &Handle) -> Option<Handle> {
    let parent = node.parent.take();
    node.parent.set(parent.clone());
    parent.and_then(|parent| parent.upgrade())
}

/// Insert a child if that is possible. Code that runs between two operations can
/// have moved the nodes, which the parser does not know.
fn insert(dom: &RcDom, point: &InsertionPoint<NodeRef>, child: &NodeOrText<NodeRef>) {
    let new_parent = match point {
        InsertionPoint::LastChild(parent) => Some(parent.id().0.clone()),
        InsertionPoint::BeforeSibling(sibling) => parent(&sibling.id().0),
        InsertionPoint::TableFosterParenting {
            element,
            prev_element,
        } => parent(&element.id().0).or_else(|| Some(prev_element.id().0.clone())),
    };
    let child = match child {
        NodeOrText::AppendNode(node) => {
            let node = &node.id().0;
            let mut ancestor = new_parent.clone();
            while let Some(current) = ancestor {
                if dom.same_node(&current, node) {
                    return;
                }
                ancestor = parent(&current);
            }
            dom.remove_from_parent(node);
            NodeOrText::AppendNode(node.clone())
        },
        NodeOrText::AppendText(text) => NodeOrText::AppendText(text.clone()),
    };
    match point {
        InsertionPoint::LastChild(parent) => dom.append(&parent.id().0, child),
        InsertionPoint::BeforeSibling(sibling) => {
            if new_parent.is_some() {
                dom.append_before_sibling(&sibling.id().0, child)
            }
        },
        InsertionPoint::TableFosterParenting {
            element,
            prev_element,
        } => dom.append_based_on_parent_node(&element.id().0, &prev_element.id().0, child),
    }
}

/// Can the caller run other code after this operation? These are the operations that have
/// custom element reactions, because they create, insert, move or remove an element or
/// change its attributes, and `Pop`, which can finish an element.
pub fn has_reactions(operation: &Operation<Id>) -> bool {
    match operation {
        Operation::CreateElement { .. }
        | Operation::InsertElement { .. }
        | Operation::AddAttributes { .. }
        | Operation::Pop(_)
        | Operation::Remove(_) => true,
        Operation::Append { child, .. }
        | Operation::AppendBefore { child, .. }
        | Operation::Foster { child, .. } => matches!(child, NodeOrText::AppendNode(_)),
        _ => false,
    }
}

/// Perform the operation of a request and complete it.
pub fn perform(dom: &RcDom, request: Request<Id>) {
    match &request.operation {
        Operation::CreateElement {
            name, attrs, flags, ..
        } => {
            let element = create_element_with_flags(
                dom,
                name.clone(),
                attrs.clone(),
                flags.had_duplicate_attributes,
            );
            // A dropped `Node` takes the children out of its descendants, although the
            // parser can still refer to them. Leak the elements to prevent that.
            std::mem::forget(element.clone());
            return request.complete_node(Id(element));
        },
        Operation::CreateComment(text) => {
            let comment = dom.create_comment(text.clone());
            return request.complete_node(Id(comment));
        },
        Operation::CreateProcessingInstruction { target, data } => {
            let pi = dom.create_pi(target.clone(), data.clone());
            return request.complete_node(Id(pi));
        },
        Operation::TemplateContents(template) => {
            let contents = dom.get_template_contents(&template.id().0);
            return request.complete_node(Id(contents));
        },
        Operation::Children(node) => {
            let children = node.id().0.children.borrow().clone();
            return request.complete_nodes(children.into_iter().map(Id));
        },
        Operation::AllowDeclarativeShadow(node) => {
            let allow = dom.allow_declarative_shadow_roots(&node.id().0);
            return request.complete_bool(allow);
        },
        Operation::AttachDeclarativeShadow {
            location,
            template,
            attrs,
        } => {
            let attached = dom.attach_declarative_shadow(&location.id().0, &template.id().0, attrs);
            return request.complete_bool(attached);
        },

        Operation::Append { parent, child } => {
            insert(dom, &InsertionPoint::LastChild(parent.clone()), child)
        },
        Operation::InsertElement { point, element } => {
            if parent(&element.id().0).is_none() {
                insert(dom, point, &NodeOrText::AppendNode(element.clone()))
            }
        },
        Operation::AppendBefore { sibling, child } => {
            insert(dom, &InsertionPoint::BeforeSibling(sibling.clone()), child)
        },
        Operation::Foster {
            element,
            previous,
            child,
        } => {
            let point = InsertionPoint::TableFosterParenting {
                element: element.clone(),
                prev_element: previous.clone(),
            };
            insert(dom, &point, child)
        },
        Operation::Doctype {
            name,
            public_id,
            system_id,
        } => {
            dom.append_doctype_to_document(name.clone(), public_id.clone(), system_id.clone());
        },
        Operation::MarkScriptStarted(node) => dom.mark_script_already_started(&node.id().0),
        Operation::Pop(node) => dom.pop(&node.id().0),
        Operation::Quirks(mode) => dom.set_quirks_mode(*mode),
        Operation::AddAttributes { node, attrs } => {
            dom.add_attrs_if_missing(&node.id().0, attrs.clone())
        },
        Operation::AssociateForm {
            node,
            form,
            target,
            previous,
        } => dom.associate_with_form(
            &node.id().0,
            &form.id().0,
            (
                &target.id().0,
                previous.as_ref().map(|previous| &previous.id().0),
            ),
        ),
        Operation::Remove(node) => dom.remove_from_parent(&node.id().0),
        Operation::CloneSelectedContent(option) => {
            dom.maybe_clone_an_option_into_selectedcontent(&option.id().0)
        },
    }
    request.complete()
}

/// A session and the tree it builds.
pub struct Parser {
    pub dom: RcDom,
    pub session: Session<Id>,
    /// The parent of the parsed nodes: the document, or the target of a fragment.
    pub root: Handle,
}

impl Parser {
    pub fn document(opts: ParseOpts) -> Parser {
        let dom = RcDom::default();
        let root = dom.document.clone();
        Parser {
            session: Session::document(Id(root.clone()), opts),
            dom,
            root,
        }
    }

    pub fn fragment(name: QualName, attrs: Vec<Attribute>, opts: ParseOpts) -> Parser {
        let dom = RcDom::default();
        let target = Node::new(NodeData::Document);
        let context = html5ever::interface::create_element(&dom, name.clone(), attrs.clone());
        Parser {
            session: Session::fragment(
                Id(dom.document.clone()),
                Id(target.clone()),
                Id(context),
                name,
                attrs,
                None,
                opts,
            ),
            dom,
            root: target,
        }
    }

    /// Step a new drive until it is over. Scripts do nothing. `react` is called after
    /// each operation, before the drive goes on, with the result of `has_reactions`. Returns whether the document is
    /// complete.
    pub fn drive(
        &mut self,
        limit: Option<InputBoundary>,
        react: &mut dyn FnMut(&mut Parser, bool),
    ) -> bool {
        let drive = self.session.begin_drive(limit);
        loop {
            match self.session.step(drive) {
                Step::Request(request) => {
                    let has_reactions = has_reactions(&request.operation);
                    perform(&self.dom, request);
                    react(self, has_reactions);
                },
                Step::Script(script) => {
                    assert!(self.session.acknowledge_script(drive, script.id()));
                },
                Step::EncodingIndicator(_) => {},
                Step::NeedInput => return false,
                Step::Completed => return true,
                Step::Suspended => panic!("nothing else is running"),
            }
        }
    }
}
