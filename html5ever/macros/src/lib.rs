// Copyright 2014-2017 The html5ever Project Developers. See the
// COPYRIGHT file at the top-level directory of this distribution.
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! A procedural macro used inside html5ever. Not meant to be used by other crates.

use proc_macro2::{Span, TokenStream, TokenTree};
use quote::{quote, quote_spanned};
use syn::spanned::Spanned;
use syn::visit_mut::{self, VisitMut};
use syn::{
    parse_quote, Block, Expr, ExprField, ExprMethodCall, ExprPath, FieldPat, ImplItem, ItemImpl,
    Local, Macro, Member, Pat, Type,
};

/// `TreeBuilder` methods that perform an operation on the tree, directly or
/// through another method.
///
/// If a method is missing here, its async copy does not compile, because it awaits in
/// a function that is not async.
const SUSPENDING_METHODS: &[&str] = &[
    "adoption_agency",
    "append_comment",
    "append_comment_to_doc",
    "append_comment_to_html",
    "append_text",
    "appropriate_place_for_insertion",
    "attach_declarative_shadow",
    "create_element_at",
    "create_formatting_element_for",
    "create_root",
    "enter_foreign",
    "foreign_start_tag",
    "foster_parent_in_body",
    "handle_misnested_a_tags",
    "insert_and_pop_element_for",
    "insert_appropriately",
    "insert_at",
    "insert_element",
    "insert_element_at",
    "insert_element_for",
    "insert_foreign_element",
    "insert_phantom",
    "parse_raw_data",
    "process_chars_in_table",
    "process_to_completion",
    "process_token",
    "reconstruct_active_formatting_elements",
    "set_quirks_mode",
    "should_attach_declarative_shadow",
    "step",
    "step_foreign",
    "unexpected_start_tag_in_foreign_content",
];

/// `TreeSink` methods that do not wait, because the parser can answer them itself or
/// reports them later. All others are operations on the tree.
const IMMEDIATE_SINK_METHODS: &[&str] = &[
    "elem_name",
    "get_document",
    "is_mathml_annotation_xml_integration_point",
    "parse_error",
    "pop",
    "same_node",
    "set_current_line",
];

/// Compile the methods of a `TreeBuilder` impl block twice: as they are written,
/// for any `TreeSink`, and as async methods for the retained driver
/// (`html5ever::driver::retained`), whose operations on the tree wait for an
/// answer from outside of the parser.
///
/// The second version differs from the source only in this:
///
/// - The block is an inherent impl of `TreeBuilder<Node<H>, Requests<H>>`, and
///   `Handle` is `Node<H>`. Functions without a `self` parameter are left out.
/// - The methods in `SUSPENDING_METHODS` are async, and calls to them on `self` are
///   awaited. So are calls to methods of `self.sink` that are not in
///   `IMMEDIATE_SINK_METHODS`, and closures that contain such a call.
///
/// Only calls that are written as `self.method()` or `self.sink.method()` can be
/// awaited. Other ways to call these methods, and other uses of `self.sink`, are
/// errors. Should one get through nevertheless, the second version denies
/// `unused_must_use`, which reports a future that is dropped.
///
/// Other input can be parsed on the same tree builder while one of these methods
/// waits. The source must therefore not hold a `RefCell` borrow across such a call.
/// The second version denies `clippy::await_holding_refcell_ref`, which finds these
/// borrows when clippy runs.
#[proc_macro_attribute]
pub fn suspendable(
    _: proc_macro::TokenStream,
    item: proc_macro::TokenStream,
) -> proc_macro::TokenStream {
    let immediate = TokenStream::from(item.clone());
    let block = syn::parse_macro_input!(item as ItemImpl);
    let suspending = suspending_copy(block).unwrap_or_else(syn::Error::into_compile_error);
    quote! {
        #immediate
        #suspending
    }
    .into()
}

fn suspending_copy(mut block: ItemImpl) -> syn::Result<TokenStream> {
    let is_trait_impl = block.trait_.take().is_some();
    block.generics = parse_quote!(<H: Clone + Eq + ::std::hash::Hash>);
    block.self_ty = parse_quote!(
        crate::tree_builder::TreeBuilder<
            crate::driver::retained::Node<H>,
            crate::driver::retained::Requests<H>,
        >
    );
    block
        .items
        .retain(|item| matches!(item, ImplItem::Fn(method) if method.sig.receiver().is_some()));
    for item in &mut block.items {
        let ImplItem::Fn(method) = item else {
            continue;
        };
        if is_trait_impl {
            method.vis = parse_quote!(pub(crate));
        }
        if SUSPENDING_METHODS.contains(&&*method.sig.ident.to_string()) {
            method.sig.asyncness = Some(parse_quote!(async));
        }
        let mut suspend = Suspend::default();
        suspend.visit_impl_item_fn_mut(method);
        if let Some(error) = suspend.error {
            return Err(error);
        }
    }

    Ok(quote! {
        #[doc(hidden)]
        #[allow(dead_code)]
        #[deny(unused_must_use, clippy::await_holding_refcell_ref)]
        #block
    })
}

#[derive(Default)]
struct Suspend {
    /// How many calls are awaited so far.
    awaited: usize,
    /// Local variables that hold a closure that was made async.
    closures: Vec<syn::Ident>,
    /// Calls that this macro cannot await.
    error: Option<syn::Error>,
}

fn is_self(expr: &Expr) -> bool {
    matches!(expr, Expr::Path(path) if path.path.is_ident("self"))
}

fn is_sink(field: &ExprField) -> bool {
    is_self(&field.base) && matches!(&field.member, Member::Named(name) if name == "sink")
}

impl Suspend {
    fn suspends(&self, expr: &Expr) -> bool {
        match expr {
            Expr::MethodCall(call) => {
                let method = &*call.method.to_string();
                match &*call.receiver {
                    Expr::Field(field) => {
                        is_sink(field) && !IMMEDIATE_SINK_METHODS.contains(&method)
                    },
                    receiver => is_self(receiver) && SUSPENDING_METHODS.contains(&method),
                }
            },
            Expr::Call(call) => matches!(
                &*call.func,
                Expr::Path(function)
                    if self.closures.iter().any(|closure| function.path.is_ident(closure))
            ),
            _ => false,
        }
    }

    fn fail(&mut self, span: Span, message: &str) {
        let error = syn::Error::new(span, message);
        match &mut self.error {
            Some(errors) => errors.combine(error),
            None => self.error = Some(error),
        }
    }

    /// Look for calls that would have to be awaited in the tokens of a macro.
    fn check_macro(&mut self, tokens: TokenStream) {
        let tokens: Vec<TokenTree> = tokens.into_iter().collect();
        // The name in `.name` at an index.
        let member = |index: usize| match (tokens.get(index), tokens.get(index + 1)) {
            (Some(TokenTree::Punct(punct)), Some(TokenTree::Ident(name)))
                if punct.as_char() == '.' =>
            {
                Some(name.to_string())
            },
            _ => None,
        };
        for (index, token) in tokens.iter().enumerate() {
            if let TokenTree::Group(group) = token {
                self.check_macro(group.stream());
            }
            let Some(name) = member(index) else {
                continue;
            };
            let suspends = if name == "sink" {
                !member(index + 2).is_some_and(|method| IMMEDIATE_SINK_METHODS.contains(&&*method))
            } else {
                SUSPENDING_METHODS.contains(&&*name)
            };
            if suspends {
                self.fail(
                    tokens[index + 1].span(),
                    "`suspendable` cannot await a call in the arguments of a macro",
                );
            }
        }
    }
}

impl VisitMut for Suspend {
    fn visit_expr_mut(&mut self, expr: &mut Expr) {
        let awaited = self.awaited;
        visit_mut::visit_expr_mut(self, expr);

        if self.suspends(expr) {
            self.awaited += 1;
            let span = expr.span();
            // The rules for one insertion mode use those of another. An async
            // function can only call itself through a box.
            let is_step = matches!(expr, Expr::MethodCall(call) if call.method == "step");
            *expr = Expr::Verbatim(if is_step {
                quote_spanned!(span=> ::std::boxed::Box::pin(#expr).await)
            } else {
                quote_spanned!(span=> #expr.await)
            });
        } else if let Expr::Closure(closure) = expr {
            if self.awaited > awaited {
                closure.asyncness = Some(parse_quote!(async));
            }
        }
    }

    fn visit_expr_method_call_mut(&mut self, call: &mut ExprMethodCall) {
        // `self.sink` is only allowed as the receiver of a call.
        if matches!(&*call.receiver, Expr::Field(field) if is_sink(field)) {
            for argument in &mut call.args {
                self.visit_expr_mut(argument);
            }
        } else {
            visit_mut::visit_expr_method_call_mut(self, call);
        }
    }

    fn visit_expr_field_mut(&mut self, field: &mut ExprField) {
        if is_sink(field) {
            self.fail(
                field.span(),
                "`suspendable` can only await calls that are written as `self.sink.method()`",
            );
        }
        visit_mut::visit_expr_field_mut(self, field);
    }

    fn visit_expr_path_mut(&mut self, path: &mut ExprPath) {
        let segments = &path.path.segments;
        let is_method = segments.len() > 1
            && segments
                .last()
                .is_some_and(|name| SUSPENDING_METHODS.contains(&&*name.ident.to_string()));
        if is_method {
            self.fail(
                path.span(),
                "`suspendable` can only await calls that are written as `self.method()`",
            );
        }
    }

    fn visit_field_pat_mut(&mut self, field: &mut FieldPat) {
        if matches!(&field.member, Member::Named(name) if name == "sink") {
            self.fail(
                field.span(),
                "`suspendable` can only await calls that are written as `self.sink.method()`",
            );
        }
        visit_mut::visit_field_pat_mut(self, field);
    }

    fn visit_macro_mut(&mut self, call: &mut Macro) {
        self.check_macro(call.tokens.clone());
    }

    fn visit_block_mut(&mut self, block: &mut Block) {
        let outer = self.closures.clone();
        visit_mut::visit_block_mut(self, block);
        self.closures = outer;
    }

    fn visit_local_mut(&mut self, local: &mut Local) {
        visit_mut::visit_local_mut(self, local);
        let (Pat::Ident(name), Some(init)) = (&local.pat, &local.init) else {
            return;
        };
        self.closures.retain(|closure| *closure != name.ident);
        if matches!(&*init.expr, Expr::Closure(closure) if closure.asyncness.is_some()) {
            self.closures.push(name.ident.clone());
        }
    }

    fn visit_type_mut(&mut self, ty: &mut Type) {
        if matches!(ty, Type::Path(path) if path.path.is_ident("Handle")) {
            *ty = parse_quote!(crate::driver::retained::Node<H>);
        }
        visit_mut::visit_type_mut(self, ty);
    }
}

#[cfg(test)]
mod test {
    use super::*;

    fn copy(body: TokenStream) -> Result<String, String> {
        let block = parse_quote!(
            impl<Handle, Sink> TreeBuilder<Handle, Sink> {
                fn step(&self, node: Handle) {
                    #body
                }
            }
        );
        match suspending_copy(block) {
            Ok(tokens) => Ok(tokens.to_string()),
            Err(error) => Err(error.to_string()),
        }
    }

    #[test]
    fn operations_are_awaited() {
        let copy = copy(quote! {
            self.sink.append(&node);
            self.append_text(text);
            self.step(node);
            self.sink.same_node(&node, &node);
            self.sink.pop(&node);
            self.open_elems.borrow_mut().pop();
            assert!(self.sink.same_node(&node, &node));
            let anything_else = |token| self.create_root(token);
            anything_else(token)
        })
        .unwrap();
        for expected in [
            quote!(async fn step),
            quote!(self.sink.append(&node).await;),
            quote!(self.append_text(text).await;),
            quote!(::std::boxed::Box::pin(self.step(node)).await;),
            quote!(self.sink.same_node(&node, &node);),
            quote!(self.sink.pop(&node);),
            quote!(async |token| self.create_root(token).await;),
            quote!(anything_else(token).await),
        ] {
            assert!(copy.contains(&expected.to_string()), "{expected}\n{copy}");
        }
    }

    #[test]
    fn closures_are_only_async_if_they_wait() {
        let copy = copy(quote! {
            { let f = |token| self.create_root(token); f(1) }
            { let f = |token| self.pop(token); f(2) }
            let f = |token| self.create_root(token);
            f(3);
            let f = |token| self.pop(token);
            f(4)
        })
        .unwrap();
        for (number, awaited) in [(1, true), (2, false), (3, true), (4, false)] {
            let number = proc_macro2::Literal::i32_unsuffixed(number);
            let call = quote!(f(#number)).to_string();
            assert!(copy.contains(&call), "{call}\n{copy}");
            let call = quote!(f(#number).await).to_string();
            assert_eq!(copy.contains(&call), awaited, "{call}\n{copy}");
        }
    }

    #[test]
    fn calls_that_cannot_be_awaited_are_errors() {
        for body in [
            quote!(Self::append_text(self, text);),
            quote!(TreeBuilder::append_text(self, text);),
            quote!(let sink = &self.sink; sink.append(&node);),
            quote!(create_element(&self.sink, node);),
            quote!(TreeSink::append(&self.sink, &node);),
            quote!(let Self { sink, .. } = self; sink.append(&node);),
            quote!(assert!(matches!(self.append_text(text), Done));),
            quote!(let x = vec![self.sink.create_comment(text)];),
        ] {
            assert!(copy(body.clone()).is_err(), "{body}");
        }
    }
}
