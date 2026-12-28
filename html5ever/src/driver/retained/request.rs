// Copyright 2014-2017 The html5ever Project Developers. See the
// COPYRIGHT file at the top-level directory of this distribution.
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Operations on the tree, as values that the caller takes, performs and answers.

use super::nodes::{Node, Nodes};
use crate::interface::tree_builder::element_flags;
use crate::interface::{AppendText, ElementFlags, NodeOrText, QuirksMode};
use crate::tendril::StrTendril;
use crate::tree_builder::InsertionPoint;
use crate::{Attribute, ExpandedName, QualName};
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::future::poll_fn;
use std::rc::Rc;
use std::task::Poll;

/// Where an element is created.
pub struct CreationContext<Handle> {
    /// Where the element is going to be inserted. This was decided before the
    /// element is created, and is not always at the end of the current node.
    pub location: InsertionPoint<Handle>,
    /// Is this parser parsing a fragment?
    pub fragment: bool,
}

/// An operation on the tree. Unless noted otherwise it does the same as the
/// [`TreeSink`](crate::interface::TreeSink) method in its description, and
/// [`Request::complete`] answers it.
///
/// Text comes as one operation for all characters that go to one place, up to the next
/// token of another kind or the end of the drive ("flush pending text" in the
/// specification).
pub enum Operation<H> {
    /// `create_element`. Answered by [`Request::complete_node`].
    CreateElement {
        name: QualName,
        attrs: Vec<Attribute>,
        flags: ElementFlags,
        context: CreationContext<Node<H>>,
    },
    /// `create_comment`. Answered by [`Request::complete_node`].
    CreateComment(StrTendril),
    /// `create_pi`. Answered by [`Request::complete_node`].
    CreateProcessingInstruction {
        target: StrTendril,
        data: StrTendril,
    },
    /// `append`.
    Append {
        parent: Node<H>,
        child: NodeOrText<Node<H>>,
    },
    /// Insert an element that the parser just created. This is the only insertion
    /// of the element unless the adoption agency moves it. An element that got a
    /// parent since it was created should stay there.
    InsertElement {
        point: InsertionPoint<Node<H>>,
        element: Node<H>,
    },
    /// `append_before_sibling`.
    AppendBefore {
        sibling: Node<H>,
        child: NodeOrText<Node<H>>,
    },
    /// `append_based_on_parent_node`.
    Foster {
        element: Node<H>,
        previous: Node<H>,
        child: NodeOrText<Node<H>>,
    },
    /// `append_doctype_to_document`.
    Doctype {
        name: StrTendril,
        public_id: StrTendril,
        system_id: StrTendril,
    },
    /// `mark_script_already_started`.
    MarkScriptStarted(Node<H>),
    /// `pop`. This comes after the elements were popped, but before the next operation
    /// of another kind: when the rule that popped them performs that operation, or when
    /// it is done.
    Pop(Node<H>),
    /// `get_template_contents`. Answered by [`Request::complete_node`].
    TemplateContents(Node<H>),
    /// `set_quirks_mode`.
    Quirks(QuirksMode),
    /// `add_attrs_if_missing`.
    AddAttributes {
        node: Node<H>,
        attrs: Vec<Attribute>,
    },
    /// `associate_with_form`.
    AssociateForm {
        node: Node<H>,
        form: Node<H>,
        target: Node<H>,
        previous: Option<Node<H>>,
    },
    /// `remove_from_parent`.
    Remove(Node<H>),
    /// List the children of a node. Answered by [`Request::complete_nodes`].
    Children(Node<H>),
    /// `allow_declarative_shadow_roots`. Answered by [`Request::complete_bool`].
    AllowDeclarativeShadow(Node<H>),
    /// `attach_declarative_shadow`. Answered by [`Request::complete_bool`].
    AttachDeclarativeShadow {
        location: Node<H>,
        template: Node<H>,
        attrs: Vec<Attribute>,
    },
    /// `maybe_clone_an_option_into_selectedcontent`.
    CloneSelectedContent(Node<H>),
}

enum Reply<H> {
    Done,
    Node(Node<H>),
    Nodes(Vec<Node<H>>),
    Bool(bool),
}

/// An [`Operation`] and the means to answer it. The method of the tree builder
/// that asked for the operation goes on when the request was completed and its
/// parser is stepped again. Until then other requests can be answered.
pub struct Request<H> {
    pub operation: Operation<H>,
    reply: Rc<RefCell<Option<Reply<H>>>>,
    nodes: Rc<Nodes<H>>,
}

impl<H> Request<H> {
    /// Keep a node traced for as long as the result exists.
    pub fn lease_node(&self, node: H) -> Node<H> {
        self.nodes.node(node)
    }

    /// Like [`Self::lease_node`], for the node this request asks to create, before
    /// it is passed to [`Self::complete_node`].
    pub fn lease_created_node(&self, node: H) -> Node<H> {
        match &self.operation {
            Operation::CreateElement { name, flags, .. } => self.nodes.element(
                node,
                name.clone(),
                flags.mathml_annotation_xml_integration_point,
            ),
            _ => self.nodes.node(node),
        }
    }

    /// Report that the operation was performed.
    ///
    /// # Panics
    ///
    /// The methods that complete a request panic if the operation needs a
    /// different answer.
    pub fn complete(self) {
        assert!(!matches!(
            self.operation,
            Operation::CreateElement { .. }
                | Operation::CreateComment(_)
                | Operation::CreateProcessingInstruction { .. }
                | Operation::TemplateContents(_)
                | Operation::Children(_)
                | Operation::AllowDeclarativeShadow(_)
                | Operation::AttachDeclarativeShadow { .. }
        ));
        self.answer(Reply::Done);
    }

    /// Answer with a node.
    pub fn complete_node(self, node: H) {
        assert!(matches!(
            self.operation,
            Operation::CreateElement { .. }
                | Operation::CreateComment(_)
                | Operation::CreateProcessingInstruction { .. }
                | Operation::TemplateContents(_)
        ));
        let node = self.lease_created_node(node);
        self.answer(Reply::Node(node));
    }

    /// Answer with a list of nodes.
    pub fn complete_nodes(self, nodes: impl IntoIterator<Item = H>) {
        assert!(matches!(self.operation, Operation::Children(_)));
        let nodes = nodes
            .into_iter()
            .map(|node| self.lease_node(node))
            .collect();
        self.answer(Reply::Nodes(nodes));
    }

    /// Answer yes or no.
    pub fn complete_bool(self, value: bool) {
        assert!(matches!(
            self.operation,
            Operation::AllowDeclarativeShadow(_) | Operation::AttachDeclarativeShadow { .. }
        ));
        self.answer(Reply::Bool(value));
    }

    fn answer(self, reply: Reply<H>) {
        *self.reply.borrow_mut() = Some(reply);
    }
}

/// The nodes that a fragment is parsed into.
struct Fragment<H> {
    /// The root `html` element, once it exists.
    root: RefCell<Option<Node<H>>>,
    /// Gets the children of the root element.
    target: Node<H>,
}

/// The sink of the retained tree builder. Its methods are those of
/// [`TreeSink`](crate::interface::TreeSink), but the operations are async: they
/// wait until the caller has answered a [`Request`].
pub(crate) struct Requests<H> {
    document: Node<H>,
    fragment: Option<Fragment<H>>,
    /// Elements that were popped off the stack of open elements, and were not
    /// reported yet. The parser can be in the middle of a rule when it pops an element,
    /// for example before it changes the insertion mode, where no other drive can run.
    popped: RefCell<VecDeque<Node<H>>>,
    /// The "pending text" of the specification, and where it goes. It is older than
    /// everything in `popped`.
    pending_text: RefCell<Option<(InsertionPoint<Node<H>>, StrTendril)>>,
    /// A request that the caller did not take yet.
    pending: RefCell<Option<Request<H>>>,
    nodes: Rc<Nodes<H>>,
}

impl<H> Requests<H> {
    pub(super) fn new(
        document: Node<H>,
        fragment_target: Option<Node<H>>,
        nodes: Rc<Nodes<H>>,
    ) -> Self {
        Requests {
            document,
            fragment: fragment_target.map(|target| Fragment {
                root: RefCell::new(None),
                target,
            }),
            popped: Default::default(),
            pending_text: RefCell::new(None),
            pending: RefCell::new(None),
            nodes,
        }
    }

    pub(super) fn take_pending(&self) -> Option<Request<H>> {
        self.pending.take()
    }

    /// Report the elements that were popped. If another drive runs in the meantime, it
    /// reports the rest of them before its own.
    pub(super) async fn report_popped(&self) {
        while !self.popped.borrow().is_empty() {
            self.flush_text().await;
            let Some(node) = self.popped.borrow_mut().pop_front() else {
                return;
            };
            let Reply::Done = self.wait_for(Operation::Pop(node)).await else {
                unreachable!("answered by Request::complete");
            };
        }
    }

    /// Ask for the insertion of the pending text, if there is any.
    pub(super) async fn flush_text(&self) {
        let Some((point, text)) = self.pending_text.take() else {
            return;
        };
        let child = AppendText(text);
        let operation = match point {
            InsertionPoint::LastChild(parent) => Operation::Append { parent, child },
            InsertionPoint::BeforeSibling(sibling) => Operation::AppendBefore { sibling, child },
            InsertionPoint::TableFosterParenting {
                element,
                prev_element,
            } => Operation::Foster {
                element,
                previous: prev_element,
                child,
            },
        };
        let Reply::Done = self.wait_for(operation).await else {
            unreachable!("answered by Request::complete");
        };
    }

    async fn request(&self, operation: Operation<H>) -> Reply<H> {
        self.report_popped().await;
        self.flush_text().await;
        self.wait_for(operation).await
    }

    async fn wait_for(&self, operation: Operation<H>) -> Reply<H> {
        let reply = Rc::new(RefCell::new(None));
        let previous = self.pending.replace(Some(Request {
            operation,
            reply: reply.clone(),
            nodes: self.nodes.clone(),
        }));
        debug_assert!(previous.is_none());
        poll_fn(|_| match reply.take() {
            Some(reply) => Poll::Ready(reply),
            None => Poll::Pending,
        })
        .await
    }

    async fn perform(&self, operation: Operation<H>) {
        let Reply::Done = self.request(operation).await else {
            unreachable!("answered by Request::complete");
        };
    }

    async fn request_node(&self, operation: Operation<H>) -> Node<H> {
        let Reply::Node(node) = self.request(operation).await else {
            unreachable!("answered by Request::complete_node");
        };
        node
    }

    async fn request_bool(&self, operation: Operation<H>) -> bool {
        let Reply::Bool(value) = self.request(operation).await else {
            unreachable!("answered by Request::complete_bool");
        };
        value
    }
}

impl<H: Eq> Requests<H> {
    pub(crate) fn set_fragment_root(&self, root: Node<H>) {
        if let Some(fragment) = &self.fragment {
            *fragment.root.borrow_mut() = Some(root);
        }
    }

    /// The node that gets the children of `parent`.
    fn insertion_parent(&self, parent: &Node<H>) -> Node<H> {
        match &self.fragment {
            Some(Fragment { root, target })
                if root
                    .borrow()
                    .as_ref()
                    .is_some_and(|root| self.same_node(root, parent)) =>
            {
                target.clone()
            },
            _ => parent.clone(),
        }
    }

    fn insertion_point(&self, point: InsertionPoint<Node<H>>) -> InsertionPoint<Node<H>> {
        match point {
            InsertionPoint::LastChild(parent) => {
                InsertionPoint::LastChild(self.insertion_parent(&parent))
            },
            InsertionPoint::BeforeSibling(_) => point,
            InsertionPoint::TableFosterParenting {
                element,
                prev_element,
            } => InsertionPoint::TableFosterParenting {
                element,
                prev_element: self.insertion_parent(&prev_element),
            },
        }
    }

    /// Add characters to the pending text, or begin a new one if they go somewhere else.
    async fn append_text(&self, point: InsertionPoint<Node<H>>, text: StrTendril) {
        self.report_popped().await;
        if let Some((pending_point, pending_text)) = &mut *self.pending_text.borrow_mut() {
            if self.same_point(pending_point, &point) {
                pending_text.push_tendril(&text);
                return;
            }
        }
        self.flush_text().await;
        *self.pending_text.borrow_mut() = Some((point, text));
    }

    fn same_point(&self, x: &InsertionPoint<Node<H>>, y: &InsertionPoint<Node<H>>) -> bool {
        match (x, y) {
            (InsertionPoint::LastChild(x), InsertionPoint::LastChild(y))
            | (InsertionPoint::BeforeSibling(x), InsertionPoint::BeforeSibling(y)) => {
                self.same_node(x, y)
            },
            (
                InsertionPoint::TableFosterParenting {
                    element,
                    prev_element,
                },
                InsertionPoint::TableFosterParenting {
                    element: other_element,
                    prev_element: other_prev_element,
                },
            ) => {
                self.same_node(element, other_element)
                    && self.same_node(prev_element, other_prev_element)
            },
            _ => false,
        }
    }

    // Methods that do not wait.

    pub(crate) fn get_document(&self) -> Node<H> {
        self.document.clone()
    }

    pub(crate) fn elem_name<'a>(&self, node: &'a Node<H>) -> ExpandedName<'a> {
        node.name()
    }

    pub(crate) fn same_node(&self, x: &Node<H>, y: &Node<H>) -> bool {
        x.id() == y.id()
    }

    pub(crate) fn is_mathml_annotation_xml_integration_point(&self, node: &Node<H>) -> bool {
        node.is_mathml_annotation_xml_integration_point()
    }

    pub(crate) fn parse_error(&self, _message: Cow<'static, str>) {}

    pub(crate) fn set_current_line(&self, _line_number: u64) {}

    pub(crate) fn pop(&self, node: &Node<H>) {
        self.popped.borrow_mut().push_back(node.clone());
    }

    // Operations.

    pub(crate) async fn create_element(
        &self,
        name: QualName,
        attrs: Vec<Attribute>,
        had_duplicate_attributes: bool,
        context: CreationContext<Node<H>>,
    ) -> Node<H> {
        let flags = element_flags(&name, &attrs, had_duplicate_attributes);
        self.request_node(Operation::CreateElement {
            name,
            attrs,
            flags,
            context: CreationContext {
                location: self.insertion_point(context.location),
                fragment: context.fragment,
            },
        })
        .await
    }

    pub(crate) async fn insert_element(&self, point: InsertionPoint<Node<H>>, element: Node<H>) {
        self.perform(Operation::InsertElement {
            point: self.insertion_point(point),
            element,
        })
        .await
    }

    pub(crate) async fn create_comment(&self, text: StrTendril) -> Node<H> {
        self.request_node(Operation::CreateComment(text)).await
    }

    pub(crate) async fn append(&self, parent: &Node<H>, child: NodeOrText<Node<H>>) {
        let parent = self.insertion_parent(parent);
        match child {
            AppendText(text) => {
                self.append_text(InsertionPoint::LastChild(parent), text)
                    .await
            },
            child => self.perform(Operation::Append { parent, child }).await,
        }
    }

    pub(crate) async fn append_before_sibling(
        &self,
        sibling: &Node<H>,
        child: NodeOrText<Node<H>>,
    ) {
        let sibling = sibling.clone();
        match child {
            AppendText(text) => {
                self.append_text(InsertionPoint::BeforeSibling(sibling), text)
                    .await
            },
            child => {
                self.perform(Operation::AppendBefore { sibling, child })
                    .await
            },
        }
    }

    pub(crate) async fn append_based_on_parent_node(
        &self,
        element: &Node<H>,
        prev_element: &Node<H>,
        child: NodeOrText<Node<H>>,
    ) {
        let element = element.clone();
        let previous = self.insertion_parent(prev_element);
        match child {
            AppendText(text) => {
                let point = InsertionPoint::TableFosterParenting {
                    element,
                    prev_element: previous,
                };
                self.append_text(point, text).await
            },
            child => {
                self.perform(Operation::Foster {
                    element,
                    previous,
                    child,
                })
                .await
            },
        }
    }

    pub(crate) async fn append_doctype_to_document(
        &self,
        name: StrTendril,
        public_id: StrTendril,
        system_id: StrTendril,
    ) {
        self.perform(Operation::Doctype {
            name,
            public_id,
            system_id,
        })
        .await
    }

    pub(crate) async fn mark_script_already_started(&self, node: &Node<H>) {
        self.perform(Operation::MarkScriptStarted(node.clone()))
            .await
    }

    pub(crate) async fn get_template_contents(&self, template: &Node<H>) -> Node<H> {
        // This is asked for each piece of text in a template. The answer does not depend on
        // the pending text, so the text waits for its next piece.
        self.report_popped().await;
        let operation = Operation::TemplateContents(template.clone());
        let Reply::Node(contents) = self.wait_for(operation).await else {
            unreachable!("answered by Request::complete_node");
        };
        contents
    }

    pub(crate) async fn set_quirks_mode(&self, mode: QuirksMode) {
        self.perform(Operation::Quirks(mode)).await
    }

    pub(crate) async fn add_attrs_if_missing(&self, node: &Node<H>, attrs: Vec<Attribute>) {
        self.perform(Operation::AddAttributes {
            node: node.clone(),
            attrs,
        })
        .await
    }

    pub(crate) async fn associate_with_form(
        &self,
        node: &Node<H>,
        form: &Node<H>,
        (target, previous): (&Node<H>, Option<&Node<H>>),
    ) {
        // The nodes of a fragment leave its tree when parsing is done, which would
        // end the association.
        if self.fragment.is_some() {
            return;
        }
        self.perform(Operation::AssociateForm {
            node: node.clone(),
            form: form.clone(),
            target: target.clone(),
            previous: previous.cloned(),
        })
        .await
    }

    pub(crate) async fn remove_from_parent(&self, node: &Node<H>) {
        self.perform(Operation::Remove(node.clone())).await
    }

    /// Move the children one by one, so that the caller can react to each of them.
    pub(crate) async fn reparent_children(&self, node: &Node<H>, new_parent: &Node<H>) {
        let Reply::Nodes(children) = self.request(Operation::Children(node.clone())).await else {
            unreachable!("answered by Request::complete_nodes");
        };
        for child in children {
            self.remove_from_parent(&child).await;
            self.append(new_parent, NodeOrText::AppendNode(child)).await;
        }
    }

    pub(crate) async fn allow_declarative_shadow_roots(&self, intended_parent: &Node<H>) -> bool {
        self.request_bool(Operation::AllowDeclarativeShadow(
            self.insertion_parent(intended_parent),
        ))
        .await
    }

    pub(crate) async fn attach_declarative_shadow(
        &self,
        location: &Node<H>,
        template: &Node<H>,
        attrs: &[Attribute],
    ) -> bool {
        self.request_bool(Operation::AttachDeclarativeShadow {
            location: location.clone(),
            template: template.clone(),
            attrs: attrs.to_vec(),
        })
        .await
    }

    pub(crate) async fn maybe_clone_an_option_into_selectedcontent(&self, option: &Node<H>) {
        self.perform(Operation::CloneSelectedContent(option.clone()))
            .await
    }
}
