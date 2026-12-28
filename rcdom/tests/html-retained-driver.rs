// Copyright 2014-2017 The html5ever Project Developers. See the
// COPYRIGHT file at the top-level directory of this distribution.
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Tests for `html5ever::driver::retained`. The tree construction tests also run
//! with that driver, see `html-tree-builder.rs`.

use html5ever::driver::retained::{DriveId, InputBoundary, Operation, Request, Session, Step};
use html5ever::interface::{NodeOrText, Tracer};
use html5ever::serialize::{serialize, SerializeOpts, TraversalScope};
use html5ever::tendril::TendrilSink;
use html5ever::tree_builder::InsertionPoint;
use html5ever::{expanded_name, local_name, ns, parse_document, Attribute, ParseOpts, QualName};
use markup5ever_rcdom::{Handle, NodeData, RcDom, SerializableHandle};
use std::cell::RefCell;
use util::retained::{perform, Id, Parser};

mod util {
    pub mod retained;
}

fn html(node: &Handle) -> String {
    let mut buffer = vec![];
    let opts = SerializeOpts {
        traversal_scope: TraversalScope::ChildrenOnly(None),
        ..Default::default()
    };
    serialize(&mut buffer, &SerializableHandle::from(node.clone()), opts).unwrap();
    String::from_utf8(buffer).unwrap()
}

/// The contents of the body.
fn body(parser: &Parser) -> String {
    let document = html(&parser.root);
    let (_, body) = document.split_once("<body>").expect("no body");
    body.replace("</body></html>", "")
}

fn is_element(node: &Handle, tag: &str) -> bool {
    matches!(&node.data, NodeData::Element { name, .. } if &*name.local == tag)
}

fn attribute(name: &str, value: &str) -> Attribute {
    Attribute {
        name: QualName::new(None, ns!(), name.into()),
        value: value.into(),
    }
}

/// What a step returned, apart from the operations, which are performed.
#[derive(Debug, PartialEq)]
enum Event {
    Script,
    NeedInput,
    Completed,
}

/// Step until something else than an operation happens. Returns the script for
/// `Event::Script`.
fn advance(parser: &mut Parser, drive: DriveId) -> (Event, Option<Id>) {
    loop {
        match parser.session.step(drive) {
            Step::Request(request) => perform(&parser.dom, request),
            Step::Script(node) => return (Event::Script, Some(node.id().clone())),
            Step::EncodingIndicator(_) => {},
            Step::NeedInput => return (Event::NeedInput, None),
            Step::Completed => return (Event::Completed, None),
            Step::Suspended => panic!("the drive cannot continue"),
        }
    }
}

fn feed(parser: &mut Parser, input: &str) {
    parser.session.append_input(input.into());
    let drive = parser.session.begin_drive(None);
    assert_eq!(advance(parser, drive).0, Event::NeedInput);
}

fn finish(parser: &mut Parser) {
    parser.session.request_eof();
    assert!(parser.drive(None, &mut |_, _| ()));
    assert!(parser.session.is_complete());
}

/// Parse `input` before the unread input, like `document.write`.
fn write(parser: &mut Parser, input: &str) {
    let point = parser.session.insertion_point();
    let limit = parser.session.insert(point, input.into()).unwrap();
    let drive = parser.session.begin_drive(Some(limit));
    assert_eq!(advance(parser, drive).0, Event::NeedInput);
    parser.session.release_boundary(limit);
    parser.session.release_boundary(point);
}

/// Step a drive to its end, and call `react` for the `nth` time (from 1) that an
/// element with the given tag is inserted by the parser.
fn drive_reacting_to(
    parser: &mut Parser,
    drive: DriveId,
    tag: &str,
    nth: usize,
    react: impl FnOnce(&mut Parser, &Handle),
) -> Event {
    let mut count = 0;
    let mut react = Some(react);
    let event = loop {
        match parser.session.step(drive) {
            Step::Request(request) => {
                let inserted = match &request.operation {
                    Operation::InsertElement { element, .. } => Some(element.id().0.clone()),
                    _ => None,
                };
                perform(&parser.dom, request);
                let Some(element) = inserted.filter(|element| is_element(element, tag)) else {
                    continue;
                };
                count += 1;
                if count == nth {
                    react.take().unwrap()(parser, &element);
                }
            },
            Step::NeedInput => break Event::NeedInput,
            Step::Completed => break Event::Completed,
            _ => panic!("unexpected step"),
        }
    };
    assert!(react.is_none(), "the reaction did not run");
    event
}

#[test]
fn unfinished_tokens_continue_in_the_next_drive() {
    let mut parser = Parser::document(ParseOpts::default());
    for input in [
        "\u{feff}<!doctype html><meta charset=utf-8><p id='o",
        "ne' title='x&am",
        "p;y'>a\r",
        "\nb&NotEqual",
        "Tilde;c<!-",
        "- d --><",
        "/p><i>e",
    ] {
        feed(&mut parser, input);
    }
    assert_eq!(
        body(&parser),
        "<p id=\"one\" title=\"x&amp;y\">a\nb\u{2242}\u{338}c<!-- d --></p><i>e</i>"
    );
    finish(&mut parser);
}

#[test]
fn unfinished_tokens_end_with_the_input() {
    for (input, expected) in [
        ("a&not", "a¬"),
        ("a&noti", "a¬i"),
        ("a&amp", "a&amp;"),
        ("a&", "a&amp;"),
        ("a<", "a&lt;"),
        ("a</", "a&lt;/"),
        ("a<!-", "a<!----->"),
        ("a<!doct", "a<!--doct-->"),
        ("a<b title='", "a"),
        ("a<!--b<", "a<!--b<-->"),
        ("a<!--b<!", "a<!--b<!-->"),
        ("a<!--b<!-", "a<!--b<!-->"),
        ("a<b c=", "a"),
        ("<table>a&no", "a&amp;no<table></table>"),
        ("", ""),
    ] {
        let mut parser = Parser::document(ParseOpts::default());
        feed(&mut parser, input);
        finish(&mut parser);
        assert_eq!(body(&parser), expected, "{input}");
        let ordinary = parse_document(RcDom::default(), ParseOpts::default()).one(input);
        assert_eq!(html(&parser.root), html(&ordinary.document), "{input}");
    }
}

#[test]
fn character_references_do_not_wait_after_a_semicolon() {
    let mut parser = Parser::document(ParseOpts::default());
    feed(&mut parser, "<p>&amp;");
    assert_eq!(body(&parser), "<p>&amp;</p>");
    feed(&mut parser, "&NotEqualTilde;");
    assert_eq!(body(&parser), "<p>&amp;\u{2242}\u{338}</p>");
    feed(&mut parser, "&not");
    assert_eq!(body(&parser), "<p>&amp;\u{2242}\u{338}</p>");
}

#[test]
fn input_written_by_a_script_stops_at_its_limit() {
    let mut parser = Parser::document(ParseOpts::default());
    parser
        .session
        .append_input("<body><script>write()</script><p>tail</p>".into());
    // The end of the input is not the end of what the script writes.
    parser.session.request_eof();
    let drive = parser.session.begin_drive(None);
    let (event, script) = advance(&mut parser, drive);
    let script = script.unwrap();
    assert_eq!(event, Event::Script);
    assert!(matches!(parser.session.step(drive), Step::Suspended));
    let wrong = Id(parser.root.clone());
    assert!(!parser.session.acknowledge_script(drive, &wrong));

    let point = parser.session.insertion_point();
    for input in ["<i id='on", "e'>x&am", "p;y</i>"] {
        let limit = parser.session.insert(point, input.into()).unwrap();
        let nested = parser.session.begin_drive(Some(limit));
        assert!(!parser.session.acknowledge_script(drive, &script));
        assert!(matches!(parser.session.step(drive), Step::Suspended));
        assert_eq!(advance(&mut parser, nested).0, Event::NeedInput);
        parser.session.release_boundary(limit);
        assert!(!parser.session.is_complete());
    }
    assert_eq!(
        body(&parser),
        "<script>write()</script><i id=\"one\">x&amp;y</i>"
    );

    assert!(parser.session.acknowledge_script(drive, &script));
    assert!(!parser.session.acknowledge_script(drive, &script));
    assert_eq!(advance(&mut parser, drive).0, Event::Completed);
    assert_eq!(
        body(&parser),
        "<script>write()</script><i id=\"one\">x&amp;y</i><p>tail</p>"
    );
}

/// The insertion point of a script is before the next input character when the
/// script runs. Input that was written while it had to wait comes after what the
/// script writes itself.
#[test]
fn insertion_point_is_defined_when_the_script_runs() {
    let mut parser = Parser::document(ParseOpts::default());
    parser.session.append_input("<script></script>tail".into());
    let outer = parser.session.begin_drive(None);
    let outer_script = advance(&mut parser, outer).1.unwrap();
    assert!(!parser.session.has_insertion_point());
    let outer_scope = parser.session.script_input_scope(outer, &outer_script);
    assert!(outer_scope.is_some());

    let limit = parser
        .session
        .write_input("<script src=a></script>".into())
        .unwrap();
    let inner = parser.session.begin_drive(Some(limit));
    let inner_script = advance(&mut parser, inner).1.unwrap();
    assert_eq!(parser.session.unread_input(), "tail");
    let wrong = parser.session.script_input_scope(outer, &outer_script);
    assert!(wrong.is_none());

    // The outer script goes on while the inner one is waiting.
    parser.session.write_input("<i>later</i>".into()).unwrap();
    drop(outer_scope);
    assert!(!parser.session.has_insertion_point());
    assert!(parser.session.write_input("nowhere".into()).is_none());

    let inner_scope = parser.session.script_input_scope(inner, &inner_script);
    let clone = inner_scope.clone();
    drop(inner_scope);
    parser.session.write_input("<b>first</b>".into()).unwrap();
    parser.session.write_input("<u>second</u>".into()).unwrap();
    assert_eq!(
        parser.session.unread_input(),
        "<b>first</b><u>second</u><i>later</i>tail"
    );
    drop(clone);
    assert!(!parser.session.has_insertion_point());
}

#[test]
fn deferred_script_completion_waits_for_later_drives() {
    for acknowledge in [false, true] {
        let mut parser = Parser::document(ParseOpts::default());
        parser
            .session
            .append_input("<script></script><p>tail</p>".into());
        let outer = parser.session.begin_drive(None);
        let outer_script = advance(&mut parser, outer).1.unwrap();
        let scope = parser.session.script_input_scope(outer, &outer_script);
        let limit = parser
            .session
            .write_input("<script></script><i>nested</i>".into());
        let inner = parser.session.begin_drive(limit);
        let inner_script = advance(&mut parser, inner).1.unwrap();
        parser.session.request_eof();

        let session = &mut parser.session;
        assert!(!session.defer_script_completion(inner, &inner_script));
        assert!(session.defer_script_completion(outer, &outer_script));
        assert!(!session.defer_script_completion(outer, &outer_script));
        assert!(!session.acknowledge_script(outer, &outer_script));
        assert!(session.take_completed_parent().is_none());
        assert_eq!(session.current_drive(), Some((inner, limit)));
        drop(scope);

        assert!(session.acknowledge_script(inner, &inner_script));
        assert_eq!(advance(&mut parser, inner).0, Event::NeedInput);
        if acknowledge {
            assert!(parser.session.acknowledge_script(outer, &outer_script));
        } else {
            let completed = parser.session.take_completed_parent();
            assert_eq!(completed, Some((outer, None)));
        }
        assert!(parser.session.take_completed_parent().is_none());
        assert_eq!(advance(&mut parser, outer).0, Event::Completed);
        assert!(parser.session.take_completed_parent().is_none());
        assert_eq!(
            html(&parser.root),
            "<html><head><script></script><script></script></head>\
             <body><i>nested</i><p>tail</p></body></html>"
        );
    }
}

#[test]
fn end_of_the_document_is_parsed_after_limited_drives() {
    let mut parser = Parser::document(ParseOpts::default());
    let point = parser.session.end_point();
    let limit = parser.session.insert(point, "<p>a".into());
    parser.session.request_eof();
    let drive = parser.session.begin_drive(limit);
    assert_eq!(advance(&mut parser, drive).0, Event::NeedInput);
    let (drive, limit) = parser.session.take_completed_parent().unwrap();
    assert_eq!(limit, None);
    assert_eq!(advance(&mut parser, drive).0, Event::Completed);
}

#[test]
fn each_limit_admits_its_own_input() {
    let mut parser = Parser::document(ParseOpts::default());
    feed(&mut parser, "<body>");
    parser.session.append_input("<p>tail</p>".into());
    let _scope = parser.session.author_input_scope();
    let first = parser.session.write_input("<b>1</b>".into());
    let second = parser.session.write_input("<i>2</i>".into());
    for (limit, expected) in [(first, "<b>1</b>"), (second, "<b>1</b><i>2</i>")] {
        let drive = parser.session.begin_drive(limit);
        assert_eq!(advance(&mut parser, drive).0, Event::NeedInput);
        assert_eq!(body(&parser), expected);
    }
}

#[test]
fn boundaries_of_other_sessions_are_rejected() {
    let a = Session::document(0, ParseOpts::default());
    let b = Session::document(0, ParseOpts::default());
    let point: InputBoundary = a.insertion_point();
    b.insertion_point();
    assert!(b.insert(point, "x".into()).is_none());
    assert!(a.insert(point, "x".into()).is_some());
}

/// An element is only pushed onto the stack of open elements after it was inserted
/// and the caller has reacted to that.
#[test]
fn reaction_to_an_insertion_uses_the_parent() {
    let mut parser = Parser::document(ParseOpts::default());
    parser
        .session
        .append_input("<body><x-a>text</x-a><p>tail</p>".into());
    let drive = parser.session.begin_drive(None);
    let event = drive_reacting_to(&mut parser, drive, "x-a", 1, |parser, _| {
        write(parser, "<b>now</b>");
        assert_eq!(body(parser), "<x-a></x-a><b>now</b>");
        assert_eq!(parser.session.unread_input(), "text</x-a><p>tail</p>");
    });
    assert_eq!(event, Event::NeedInput);
    assert_eq!(body(&parser), "<x-a>text</x-a><b>now</b><p>tail</p>");
}

#[test]
fn write_in_a_reaction_goes_to_the_active_insertion_point() {
    let mut parser = Parser::document(ParseOpts::default());
    feed(&mut parser, "<body>");
    let _scope = parser.session.author_input_scope();
    let limit = parser.session.write_input("<x-a></x-a><i>outer</i>".into());
    let drive = parser.session.begin_drive(limit);
    drive_reacting_to(&mut parser, drive, "x-a", 1, |parser, _| {
        let limit = parser.session.write_input("<b>inner</b>".into());
        let drive = parser.session.begin_drive(limit);
        assert_eq!(advance(parser, drive).0, Event::NeedInput);
    });
    assert_eq!(body(&parser), "<x-a></x-a><i>outer</i><b>inner</b>");
}

/// The first character of the reference reconstructs `b`, which leaves the
/// tokenizer inside of a tag. The second character still belongs to `b`.
#[test]
fn both_characters_of_a_reference_go_to_the_same_place() {
    for (written, rest, expected) in [
        ("<i title='", "'>", "<i title=\"Q\"></i>"),
        ("<i ", "='x'>", "<i q=\"x\"></i>"),
    ] {
        let mut parser = Parser::document(ParseOpts::default());
        parser
            .session
            .append_input("<p><b></p>&NotEqualTilde;Q".into());
        let drive = parser.session.begin_drive(None);
        drive_reacting_to(&mut parser, drive, "b", 2, |parser, _| {
            write(parser, written)
        });
        assert_eq!(body(&parser), "<p><b></b></p><b>\u{2242}\u{338}</b>");
        feed(&mut parser, rest);
        assert_eq!(
            body(&parser),
            format!("<p><b></b></p><b>\u{2242}\u{338}{expected}</b>")
        );
    }
}

/// `<` followed by something that is no tag name is text. That is only known after
/// reading the next character, which must stay behind the written input.
#[test]
fn reaction_runs_before_a_character_that_is_read_again() {
    let mut parser = Parser::document(ParseOpts::default());
    parser.session.append_input("<p><b></p><&amp;".into());
    let drive = parser.session.begin_drive(None);
    drive_reacting_to(&mut parser, drive, "b", 2, |parser, _| {
        write(parser, "<i></i>")
    });
    // `b` is not on the stack of open elements yet, so the written `i` gets another one.
    assert_eq!(
        body(&parser),
        "<p><b></b></p><b>&lt;&amp;</b><b><i></i></b>"
    );
}

#[test]
fn reaction_while_pending_table_text_is_flushed() {
    let mut parser = Parser::document(ParseOpts::default());
    parser
        .session
        .append_input("<p><b></p><table>x<tr><td>cell".into());
    let drive = parser.session.begin_drive(None);
    drive_reacting_to(&mut parser, drive, "b", 2, |parser, _| write(parser, "<i>"));
    let body = body(&parser);
    assert!(
        body.ends_with("<table><tbody><tr><td>cell</td></tr></tbody></table>"),
        "{body}"
    );
}

/// The written text switches to the "in table text" mode, and `textarea` then to "text".
/// The parser has to return to "in table" from there.
#[test]
fn reaction_changes_the_mode_to_return_to() {
    let mut parser = Parser::document(ParseOpts::default());
    parser
        .session
        .append_input("<table><textarea>a</textarea>y<tr>z<td>b".into());
    let drive = parser.session.begin_drive(None);
    drive_reacting_to(&mut parser, drive, "textarea", 1, |parser, _| {
        write(parser, "x")
    });
    finish(&mut parser);
    assert_eq!(
        body(&parser),
        "<textarea>a</textarea>yz<table><tbody><tr><td>b</td></tr></tbody></table>"
    );
}

#[test]
fn written_input_does_not_change_how_the_following_input_is_read() {
    for (rest, written, expected) in [
        // The written input stops where the tokenizer looks ahead.
        ("<1--x-->", "<!", "&lt;<!--1--x---->"),
        ("<--x-->", "<!", "&lt;<!--x-->"),
        // CR LF is one newline.
        ("\r\nx", "y", "\nx</b><b>y"),
        ("\r\nx", "\ny", "\nx</b><b>\ny"),
        ("<\r\nx", "y", "&lt;\nx</b><b>y"),
        // `|` splits the input into chunks.
        ("\r|\nx", "y", "\nx</b><b>y"),
        ("\r|\n|x", "y", "\nx</b><b>y"),
        ("\r|\nx", "\ny", "\nx</b><b>\ny"),
        ("<|\r|\nx", "y", "&lt;\nx</b><b>y"),
        ("\r|x", "y", "\nx</b><b>y"),
    ] {
        let mut parser = Parser::document(ParseOpts::default());
        parser.session.append_input("<p><b></p>".into());
        for chunk in rest.split('|') {
            parser.session.append_input(chunk.into());
        }
        let drive = parser.session.begin_drive(None);
        drive_reacting_to(&mut parser, drive, "b", 2, |parser, _| {
            write(parser, written)
        });
        let body = body(&parser);
        // The written text gets another `b`, because this one is not on the stack yet.
        assert_eq!(
            body,
            format!("<p><b></b></p><b>{expected}</b>"),
            "{rest:?} with {written:?}"
        );
    }
}

/// The LF arrives after the reaction to the CR has written something.
#[test]
fn line_feed_that_arrives_later_belongs_to_the_carriage_return() {
    let mut parser = Parser::document(ParseOpts::default());
    parser.session.append_input("<p><b></p>\r".into());
    let drive = parser.session.begin_drive(None);
    drive_reacting_to(&mut parser, drive, "b", 2, |parser, _| write(parser, "y"));
    feed(&mut parser, "\nx");
    assert_eq!(body(&parser), "<p><b></b></p><b>\nx</b><b>y</b>");
}

/// The newline after the tag is ignored, not one in the written input.
#[test]
fn newline_after_textarea_is_ignored_after_a_reaction() {
    for (written, expected) in [("a", "a"), ("\na", "\na")] {
        let mut parser = Parser::document(ParseOpts::default());
        parser
            .session
            .append_input("<body><textarea>\nfoo</textarea>".into());
        let drive = parser.session.begin_drive(None);
        drive_reacting_to(&mut parser, drive, "textarea", 1, |parser, _| {
            write(parser, written)
        });
        assert_eq!(body(&parser), format!("<textarea>foo</textarea>{expected}"));
    }
}

#[test]
fn raw_text_ends_an_unfinished_character_reference() {
    let mut parser = Parser::document(ParseOpts::default());
    parser
        .session
        .append_input("<body><textarea>in;</textarea>".into());
    let drive = parser.session.begin_drive(None);
    drive_reacting_to(&mut parser, drive, "textarea", 1, |parser, _| {
        write(parser, "a&not")
    });
    assert_eq!(body(&parser), "<textarea>in;</textarea>a");
}

/// The adoption agency moves children one by one, and the caller can react to each.
#[test]
fn children_are_moved_one_by_one() {
    let mut parser = Parser::document(ParseOpts::default());
    parser
        .session
        .append_input("<b><div><span></span><em></em></b>".into());
    let drive = parser.session.begin_drive(None);
    let mut moved = vec![];
    loop {
        match parser.session.step(drive) {
            Step::Request(request) => {
                if let Operation::Append {
                    child: NodeOrText::AppendNode(node),
                    ..
                } = &request.operation
                {
                    let node = node.id().0.clone();
                    perform(&parser.dom, request);
                    if is_element(&node, "span") {
                        assert!(body(&parser).contains("<div><em></em></div>"));
                    }
                    moved.push(is_element(&node, "span") || is_element(&node, "em"));
                } else {
                    perform(&parser.dom, request);
                }
            },
            Step::NeedInput => break,
            _ => panic!("unexpected step"),
        }
    }
    assert_eq!(moved.iter().filter(|moved| **moved).count(), 2);
    assert_eq!(
        body(&parser),
        "<b></b><div><b><span></span><em></em></b></div>"
    );
}

/// Elements that are created, as the tag, the tag of the parent they are created
/// for, and whether the parser parses a fragment.
fn creations(parser: &mut Parser, input: &str) -> Vec<(String, String, bool)> {
    let describe = |node: &Handle| match &node.data {
        NodeData::Element { name, .. } => name.local.to_string(),
        _ => String::from("#document"),
    };
    parser.session.append_input(input.into());
    let drive = parser.session.begin_drive(None);
    let mut creations = vec![];
    loop {
        match parser.session.step(drive) {
            Step::Request(request) => {
                if let Operation::CreateElement { name, context, .. } = &request.operation {
                    let parent = match &context.location {
                        InsertionPoint::LastChild(parent) => describe(&parent.id().0),
                        InsertionPoint::BeforeSibling(_) => unreachable!(),
                        InsertionPoint::TableFosterParenting { element, .. } => {
                            format!("before {}", describe(&element.id().0))
                        },
                    };
                    creations.push((name.local.to_string(), parent, context.fragment));
                }
                perform(&parser.dom, request);
            },
            Step::Script(script) => {
                assert!(parser.session.acknowledge_script(drive, script.id()));
            },
            Step::NeedInput => return creations,
            _ => panic!("unexpected step"),
        }
    }
}

#[test]
fn elements_are_created_for_the_place_they_are_inserted_at() {
    let mut parser = Parser::document(ParseOpts::default());
    let creations = creations(
        &mut parser,
        "<script></script><template><u></u></template><svg></svg><table><i></i>",
    );
    let expected = [
        ("html", "#document"),
        ("head", "html"),
        ("script", "head"),
        ("template", "head"),
        ("u", "#document"),
        ("body", "html"),
        ("svg", "body"),
        ("table", "body"),
        ("i", "before table"),
    ];
    let expected = expected.map(|(tag, parent)| (tag.to_owned(), parent.to_owned(), false));
    assert_eq!(creations, expected);
}

#[test]
fn fragment_is_parsed_into_its_target() {
    let context = QualName::new(None, ns!(html), local_name!("div"));
    let mut parser = Parser::fragment(context, vec![], ParseOpts::default());
    let creations = creations(
        &mut parser,
        "a<p>b</p><!-- c --><table>d<tr><td>e</table><!-- f -->",
    );
    assert_eq!(creations[0], ("html".into(), "#document".into(), true));
    assert_eq!(creations[1], ("p".into(), "#document".into(), true));
    finish(&mut parser);
    assert_eq!(
        html(&parser.root),
        "a<p>b</p><!-- c -->d<table><tbody><tr><td>e</td></tr></tbody></table><!-- f -->"
    );
    // The root element stays empty.
    assert_eq!(html(&parser.dom.document), "<html></html>");
}

#[test]
fn fragment_uses_its_context_element() {
    let parse = |ns, tag: &str, attrs, scripting_enabled, input: &str| {
        let context = QualName::new(None, ns, tag.into());
        let mut opts = ParseOpts::default();
        opts.tree_builder.scripting_enabled = scripting_enabled;
        let mut parser = Parser::fragment(context, attrs, opts);
        feed(&mut parser, input);
        finish(&mut parser);
        html(&parser.root)
    };
    assert_eq!(
        parse(ns!(html), "tbody", vec![], true, "<tr><td>a"),
        "<tr><td>a</td></tr>"
    );
    assert_eq!(
        parse(ns!(html), "template", vec![], true, "<tr><td>a"),
        "<tr><td>a</td></tr>"
    );
    assert_eq!(
        parse(ns!(html), "title", vec![], true, "<b>a"),
        "&lt;b&gt;a"
    );
    assert_eq!(
        parse(ns!(html), "noscript", vec![], false, "<b>a"),
        "<b>a</b>"
    );
    assert_eq!(
        parse(ns!(html), "noscript", vec![], true, "<b>a"),
        "&lt;b&gt;a"
    );
    // An integration point parses its content as HTML.
    let encoding = vec![attribute("encoding", "text/html")];
    for (attrs, is_html) in [(encoding, true), (vec![], false)] {
        let context = QualName::new(None, ns!(mathml), "annotation-xml".into());
        let mut parser = Parser::fragment(context, attrs, ParseOpts::default());
        feed(&mut parser, "<x-a>");
        let children = parser.root.children.borrow();
        let NodeData::Element { name, .. } = &children[0].data else {
            panic!("not an element");
        };
        assert_eq!(name.ns == ns!(html), is_html);
    }
}

#[test]
fn forms_are_not_associated_in_fragments() {
    let input = "<table><form><tr><td><input></table>";
    for (is_fragment, count) in [(true, 0), (false, 1)] {
        let mut parser = if is_fragment {
            let context = QualName::new(None, ns!(html), local_name!("div"));
            Parser::fragment(context, vec![], ParseOpts::default())
        } else {
            Parser::document(ParseOpts::default())
        };
        parser.session.append_input(input.into());
        let drive = parser.session.begin_drive(None);
        let mut associations = 0;
        loop {
            match parser.session.step(drive) {
                Step::Request(request) => {
                    if let Operation::AssociateForm { node, form, .. } = &request.operation {
                        assert!(is_element(&node.id().0, "input"));
                        assert!(is_element(&form.id().0, "form"));
                        associations += 1;
                    }
                    perform(&parser.dom, request);
                },
                Step::NeedInput => break,
                _ => panic!("unexpected step"),
            }
        }
        assert_eq!(associations, count);
    }
}

#[test]
fn template_without_a_shadow_root_is_created_once() {
    let mut parser = Parser::document(ParseOpts::default());
    let creations = creations(
        &mut parser,
        "<div><template shadowrootmode=open><b></b></template>",
    );
    let templates = creations.iter().filter(|(tag, ..)| tag == "template");
    assert_eq!(templates.count(), 1);
    assert_eq!(
        body(&parser),
        "<div><template shadowrootmode=\"open\"></template></div>"
    );
}

/// Parse `input`, and run a script when `x-a` is popped. The script is queued while the
/// caller performs the operation, or the caller runs it right away as a reaction.
fn write_when_popped(input: &str, written: &str, queue: bool) -> Parser {
    let mut parser = Parser::document(ParseOpts::default());
    parser.session.append_input(input.into());
    let drive = parser.session.begin_drive(None);
    loop {
        match parser.session.step(drive) {
            Step::Request(request) => {
                let popped = match &request.operation {
                    Operation::Pop(node) => is_element(&node.id().0, "x-a"),
                    _ => false,
                };
                if !popped {
                    perform(&parser.dom, request);
                } else if queue {
                    let script = QualName::new(None, ns!(html), local_name!("script"));
                    let script = html5ever::interface::create_element(&parser.dom, script, vec![]);
                    let session = &mut parser.session;
                    assert!(session.queue_script_after_operation(drive, Id(script)));
                    perform(&parser.dom, request);
                } else {
                    write(&mut parser, written);
                    perform(&parser.dom, request);
                }
            },
            Step::Script(script) => {
                let scope = parser.session.script_input_scope(drive, script.id());
                let limit = parser.session.write_input(written.into());
                let nested = parser.session.begin_drive(limit);
                assert_eq!(advance(&mut parser, nested).0, Event::NeedInput);
                drop(scope);
                assert!(parser.session.acknowledge_script(drive, script.id()));
            },
            Step::NeedInput => return parser,
            _ => panic!("unexpected step"),
        }
    }
}

/// The parser finishes its own changes before it reports a pop, so any input can be
/// parsed then.
#[test]
fn table_is_closed_while_an_element_is_popped() {
    for queue in [true, false] {
        for input in [
            "<table><tr><td><x-a>a</td><td>b</table>c",
            "<table><tr><td><x-a>a<tr><td>b</table>c",
        ] {
            let mut parser = write_when_popped(input, "</table>", queue);
            finish(&mut parser);
            let body = body(&parser);
            let table = "<table><tbody><tr><td><x-a>a</x-a></td>";
            assert!(body.starts_with(table), "{input}: {body}");
            let text: String = body
                .split('<')
                .filter_map(|part| Some(part.split_once('>')?.1))
                .collect();
            assert_eq!(text, "abc", "{input}: {body}");
        }
    }
}

/// The pop of a script comes before the script itself, and a pop comes before the next
/// operation.
#[test]
fn pops_keep_their_place() {
    let mut parser = Parser::document(ParseOpts::default());
    feed(&mut parser, "<body>");
    let input = "<p><b>x<p><script></script><option></option>";
    parser.session.append_input(input.into());
    let drive = parser.session.begin_drive(None);
    let name = |node: &Handle| match &node.data {
        NodeData::Element { name, .. } => name.local.to_string(),
        _ => panic!("not an element"),
    };
    let mut events = vec![];
    loop {
        match parser.session.step(drive) {
            Step::Request(request) => {
                match &request.operation {
                    Operation::CreateElement { name, .. } => {
                        events.push(format!("create {}", name.local))
                    },
                    Operation::Pop(node) => events.push(format!("pop {}", name(&node.id().0))),
                    Operation::CloneSelectedContent(_) => events.push("clone option".into()),
                    _ => {},
                }
                perform(&parser.dom, request);
            },
            Step::Script(script) => {
                events.push("script".into());
                assert!(parser.session.acknowledge_script(drive, script.id()));
            },
            Step::NeedInput => break,
            _ => panic!("unexpected step"),
        }
    }
    let expected = [
        "create p",
        "create b",
        "pop b",
        "pop p",
        "create p",
        "create script",
        "pop script",
        "script",
        "create b",
        "create option",
        "pop option",
        "clone option",
    ];
    assert_eq!(events, expected);
}

/// Parse `input` and return the text of each operation that inserts text. Scripts do nothing.
fn inserted_texts(parser: &mut Parser, input: &str) -> Vec<String> {
    parser.session.append_input(input.into());
    let drive = parser.session.begin_drive(None);
    let mut texts = vec![];
    loop {
        match parser.session.step(drive) {
            Step::Request(request) => {
                if let Operation::Append { child, .. }
                | Operation::AppendBefore { child, .. }
                | Operation::Foster { child, .. } = &request.operation
                {
                    if let NodeOrText::AppendText(text) = child {
                        texts.push(text.to_string());
                    }
                }
                perform(&parser.dom, request);
            },
            Step::Script(script) => {
                assert!(parser.session.acknowledge_script(drive, script.id()));
            },
            Step::NeedInput => return texts,
            _ => panic!("unexpected step"),
        }
    }
}

/// The "pending text" of the specification. The expected operations are the mutation records of
/// html/syntax/parsing/parser-text-node-coalescing-and-mutations.html in web-platform-tests,
/// and those of Chromium 153.
#[test]
fn text_is_one_operation_up_to_the_next_token_of_another_kind() {
    for (input, expected) in [
        ("<p>a&amp;b<1c&lt;d</p>", &["a&b<1c<d"][..]),
        ("<pre>a\r\nb\r\nc</pre>", &["a\nb\nc"]),
        ("<style>a{}\nb{}\n</style>", &["a{}\nb{}\n"]),
        ("<title>a\nb&amp;c</title>", &["a\nb&c"]),
        ("<textarea>\na\n<b>\n</textarea>", &["a\n<b>\n"]),
        ("<script>a\n<!--\nb</script>", &["a\n<!--\nb"]),
        // An ignored null character is a character. Ignored tokens of other kinds are not.
        ("<p>a\0b</p>", &["ab"]),
        ("<p>a</x-a>b<!doctype html>c</p>", &["a", "b", "c"]),
        ("<p>a<!--x-->b</p>", &["a", "b"]),
        (
            "a<table>b&amp;c<tr>d&lt;e</tr>f</table>",
            &["a", "b&c", "d<e", "f"],
        ),
        // White space and other characters of one token go to different places.
        ("a<table><colgroup> x</table>", &["a", " ", "x"]),
        ("<table> \n <tr></table>", &[" \n "]),
        ("<p><b>a&amp;b<p>c&amp;d", &["a&b", "c&d"]),
        ("a</body> \n </html> ", &["a", " \n ", " "]),
        ("<template>a&amp;b&lt;c</template>", &["a&b<c"]),
        ("<template>a&amp;b<!--x-->c&amp;d", &["a&b", "c&d"]),
        ("<template><table>a&amp;b<tr></table></template>", &["a&b"]),
        (
            "<div><template shadowrootmode=open>a&amp;b<p>c&amp;d</p>e&amp;f</template>",
            &["a&b", "c&d", "e&f"],
        ),
    ] {
        let mut parser = Parser::document(ParseOpts::default());
        feed(&mut parser, "<!doctype html><body>");
        assert_eq!(inserted_texts(&mut parser, input), expected, "{input:?}");
    }
}

/// A script or more input finds the text in the tree.
#[test]
fn text_is_inserted_at_the_end_of_a_drive() {
    let mut parser = Parser::document(ParseOpts::default());
    feed(&mut parser, "<!doctype html><body><div>");
    assert_eq!(inserted_texts(&mut parser, "a\n&am"), ["a\n"]);
    assert_eq!(body(&parser), "<div>a\n</div>");
    assert_eq!(inserted_texts(&mut parser, "p;b"), ["&b"]);
    write(&mut parser, "c&lt;d");
    assert_eq!(body(&parser), "<div>a\n&amp;bc&lt;d</div>");

    parser.session.append_input("e<script>".into());
    let drive = parser.session.begin_drive(None);
    assert_eq!(advance(&mut parser, drive).0, Event::NeedInput);
    parser
        .session
        .append_input("f\ng</script>h&amp;i&no".into());
    let drive = parser.session.begin_drive(None);
    let (event, script) = advance(&mut parser, drive);
    assert_eq!(event, Event::Script);
    let script = script.unwrap();
    assert_eq!(html(&script.0), "f\ng");
    assert!(parser.session.acknowledge_script(drive, &script));
    assert_eq!(advance(&mut parser, drive).0, Event::NeedInput);
    assert!(body(&parser).ends_with("</script>h&amp;i</div>"));
    finish(&mut parser);
    assert!(body(&parser).ends_with("</script>h&amp;i&amp;no</div>"));
}

#[test]
fn queued_scripts_run_before_the_drive_goes_on() {
    let mut parser = Parser::document(ParseOpts::default());
    parser.session.append_input("<x-a></x-a><p>tail".into());
    let drive = parser.session.begin_drive(None);
    let script = QualName::new(None, ns!(html), local_name!("script"));
    let script = html5ever::interface::create_element(&parser.dom, script, vec![]);
    let request = loop {
        let Step::Request(request) = parser.session.step(drive) else {
            panic!("unexpected step");
        };
        if let Operation::InsertElement { element, .. } = &request.operation {
            if is_element(&element.id().0, "x-a") {
                break request;
            }
        }
        perform(&parser.dom, request);
    };
    let script = Id(script);
    let session = &mut parser.session;
    assert!(session.queue_script_after_operation(drive, script.clone()));
    perform(&parser.dom, request);
    let (event, yielded) = advance(&mut parser, drive);
    assert_eq!(event, Event::Script);
    assert!(yielded.as_ref() == Some(&script));
    assert_eq!(body(&parser), "<x-a></x-a>");
    assert!(parser.session.acknowledge_script(drive, &script));
    assert_eq!(advance(&mut parser, drive).0, Event::NeedInput);
    assert!(!parser.session.queue_script_after_operation(drive, script));
}

struct Traced(RefCell<Vec<usize>>);

impl Tracer for Traced {
    type Handle = usize;
    fn trace_handle(&self, node: &usize) {
        self.0.borrow_mut().push(*node);
    }
}

fn trace(session: &Session<usize>) -> Vec<usize> {
    let traced = Traced(Default::default());
    session.trace_handles(&traced);
    let mut nodes = traced.0.into_inner();
    nodes.sort();
    nodes
}

fn next_request(session: &mut Session<usize>, drive: DriveId) -> Request<usize> {
    match session.step(drive) {
        Step::Request(request) => request,
        _ => panic!("expected a request"),
    }
}

#[test]
fn nodes_are_traced_while_something_refers_to_them() {
    let mut session = Session::document(0, ParseOpts::default());
    session.append_input("<html>".into());
    let drive = session.begin_drive(None);
    // The quirks mode, because there is no doctype.
    next_request(&mut session, drive).complete();
    assert_eq!(trace(&session), [0]);

    let request = next_request(&mut session, drive);
    // The caller refers to a node that the parser does not know yet.
    let lease = request.lease_created_node(1);
    let other = request.lease_node(2);
    assert_eq!(trace(&session), [0, 1, 2]);
    drop(other);
    request.complete_node(1);
    drop(lease);
    // Only the reply refers to the node.
    assert_eq!(trace(&session), [0, 1]);

    let request = next_request(&mut session, drive);
    assert!(matches!(request.operation, Operation::InsertElement { .. }));
    assert_eq!(trace(&session), [0, 1]);
    request.complete();
    assert!(matches!(session.step(drive), Step::NeedInput));
    // The stack of open elements refers to the node.
    assert_eq!(trace(&session), [0, 1]);
}

/// "Set the insertion point to undefined" comes before the last elements are popped.
#[test]
fn input_is_ignored_while_the_last_elements_are_popped() {
    let mut parser = Parser::document(ParseOpts::default());
    parser.session.append_input("<p>a".into());
    parser.session.request_eof();
    let drive = parser.session.begin_drive(None);
    let mut pops = 0;
    loop {
        match parser.session.step(drive) {
            Step::Request(request) => {
                let is_pop = matches!(request.operation, Operation::Pop(_));
                perform(&parser.dom, request);
                // The first one is the head.
                pops += usize::from(is_pop);
                if is_pop && pops > 1 {
                    write(&mut parser, "<i>b");
                }
            },
            Step::Completed => break,
            _ => panic!("unexpected step"),
        }
    }
    assert_eq!(pops, 4);
    assert_eq!(body(&parser), "<p>a</p>");
}

#[test]
fn waiting_drives_are_dropped_with_the_session() {
    let mut session = Session::document(0, ParseOpts::default());
    session.append_input("<html>".into());
    let scope = session.author_input_scope();
    let drive = session.begin_drive(None);
    let request = next_request(&mut session, drive);
    drop(session);
    request.complete();
    drop(scope);
}

#[test]
fn foreign_script_names_are_expanded() {
    let mut parser = Parser::document(ParseOpts::default());
    parser.session.append_input("<svg><script/>".into());
    let drive = parser.session.begin_drive(None);
    let (event, script) = advance(&mut parser, drive);
    assert_eq!(event, Event::Script);
    let script = script.unwrap().0;
    let NodeData::Element { name, .. } = &script.data else {
        panic!("not an element");
    };
    assert_eq!(name.expanded(), expanded_name!(svg "script"));
}

/// Parse `input`, and write `written` after the `nth` operation (from 1) with reactions
/// that follows the last end tag of `input`. Returns `None` if there are fewer.
fn write_after_operation(input: &str, nth: usize, written: &str) -> Option<Parser> {
    let (before, last) = input.split_at(input.rfind("</").unwrap());
    let mut parser = Parser::document(ParseOpts::default());
    feed(&mut parser, before);
    parser.session.append_input(last.into());
    let mut count = 0;
    parser.drive(None, &mut |parser, has_reactions| {
        count += usize::from(has_reactions);
        if has_reactions && count == nth {
            write(parser, written);
        }
    });
    (count >= nth).then_some(parser)
}

/// Call `check` for every operation of the adoption agency for `input`, with the
/// result of writing `written` after that operation.
fn write_after_each_operation(input: &str, written: &str, check: impl Fn(usize, &mut Parser)) {
    let mut nth = 1;
    while let Some(mut parser) = write_after_operation(input, nth, written) {
        check(nth, &mut parser);
        nth += 1;
    }
    assert!(nth > 5, "only {nth} operations for {input}");
}

const MISNESTED: [&str; 4] = [
    // The furthest block is a child of the formatting element.
    "<section><b><div>x</b>",
    // Formatting elements between them, which are cloned.
    "<section><b><i><u><div>x</b>",
    // Elements between them that are removed from the stack.
    "<section><b><x-a><x-b><div>x</b>",
    "<section><b><i><i class=a><i class=b><i class=c><i class=d><div>x</b>",
];

#[test]
fn adoption_agency_stops_when_its_elements_are_closed() {
    // `</div>` closes the furthest block. `</section>` closes the formatting element too.
    for input in MISNESTED {
        for written in ["</div>", "</section>", "</b></div>", "</div></b><b><div>"] {
            write_after_each_operation(input, written, |nth, parser| {
                // The parser goes on, although the current node can be an element that
                // the algorithm created but did not insert.
                let mut creations = creations(parser, "<x-tail></x-tail>").into_iter();
                assert!(
                    creations.any(|(tag, ..)| tag == "x-tail"),
                    "{input} with {written} after {nth}"
                );
                finish(parser);
            });
        }
    }
}

#[test]
fn adoption_agency_continues_when_its_elements_stay_open() {
    // A complete element and a comment do not change the stack.
    for input in MISNESTED {
        let mut parser = Parser::document(ParseOpts::default());
        feed(&mut parser, input);
        feed(&mut parser, "tail");
        let expected = body(&parser);
        write_after_each_operation(input, "<!--w-->", |nth, parser| {
            feed(parser, "tail");
            let body = body(parser);
            assert!(body.contains("<!--w-->"), "{body}");
            assert_eq!(
                body.replace("<!--w-->", ""),
                expected,
                "{input} after {nth}"
            );
        });
    }
}

/// Elements that are opened by a write stay on the stack, on top of the furthest block.
/// Their clones and positions must not be mixed up with those of the algorithm.
#[test]
fn adoption_agency_finds_its_elements_after_the_stack_changed() {
    for input in MISNESTED {
        write_after_each_operation(input, "<x-w>", |nth, parser| {
            feed(parser, "tail</x-w></div>end");
            finish(parser);
            let body = body(parser);
            let context = format!("{input} after {nth}: {body}");
            assert_eq!(body.matches("<x-w>").count(), 1, "{context}");
            assert_eq!(body.matches("tail").count(), 1, "{context}");
            assert_eq!(body.matches("end").count(), 1, "{context}");
            // The formatting element was closed.
            let (_, end) = body.split_once("end").unwrap();
            assert!(!end.contains("</b>"), "{context}");
        });
    }
}

/// A small deterministic random number generator (xorshift).
struct Random(u32);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as usize % limit
    }

    fn markup(&mut self, pieces: usize) -> String {
        const PIECES: &[&str] = &[
            "<b>",
            "</b>",
            "<i>",
            "</i>",
            "<a>",
            "</a>",
            "<nobr>",
            "<div>",
            "</div>",
            "<p>",
            "</p>",
            "<ul>",
            "<li>",
            "</ul>",
            "<table>",
            "</table>",
            "<tbody>",
            "<tr>",
            "</tr>",
            "<td>",
            "</td>",
            "<caption>",
            "<col>",
            "<select>",
            "<option>",
            "</option>",
            "</select>",
            "<input>",
            "<form>",
            "</form>",
            "<button>",
            "</button>",
            "<h1>",
            "</h2>",
            "<template>",
            "</template>",
            "<template shadowrootmode=open>",
            "<svg>",
            "</svg>",
            "<g>",
            "</g>",
            "<foreignObject>",
            "<math>",
            "<mi>",
            "</math>",
            "<script/>",
            "<script>",
            "</script>",
            "<title>",
            "</title>",
            "<textarea>",
            "</textarea>",
            "<frameset>",
            "</frameset>",
            "<head>",
            "</head>",
            "<body>",
            "</body>",
            "<html lang=x>",
            "</html>",
            "<br>",
            "</br>",
            "<!--c-->",
            "<!-",
            "<",
            "&amp;",
            "&no",
            "&NotEqualTilde;",
            "x",
            " ",
            "\r",
            "\n",
            "\0",
            "<applet>",
            "</applet>",
            "<ruby>",
            "<rt>",
            "<i title='",
        ];
        (0..pieces)
            .map(|_| PIECES[self.below(PIECES.len())])
            .collect()
    }
}

fn drive_with_random_writes(
    parser: &mut Parser,
    limit: Option<InputBoundary>,
    depth: usize,
    random: &mut Random,
) {
    parser.drive(limit, &mut |parser, has_reactions| {
        if !has_reactions || depth == 0 || random.below(4) != 0 {
            return;
        }
        let point = parser.session.insertion_point();
        let markup = random.markup(4);
        let limit = parser.session.insert(point, markup.into()).unwrap();
        drive_with_random_writes(parser, Some(limit), depth - 1, random);
        parser.session.release_boundary(limit);
        parser.session.release_boundary(point);
    });
}

/// Reactions can write anything. The result is often not specified, but the parser has to reach the end of the document.
#[test]
fn random_writes_in_reactions() {
    let mut failures = vec![];
    for seed in 1..=3000 {
        let mut random = Random(u32::wrapping_mul(seed, 2_654_435_769));
        let input = random.markup(12);
        let result = std::panic::catch_unwind(|| {
            let mut random = Random(u32::wrapping_mul(seed, 2_654_435_769));
            let mut opts = ParseOpts::default();
            opts.tree_builder.scripting_enabled = random.below(2) == 0;
            let mut parser = if seed % 4 == 0 {
                let tag = ["div", "select", "template", "table", "tr"][random.below(5)];
                Parser::fragment(QualName::new(None, ns!(html), tag.into()), vec![], opts)
            } else {
                Parser::document(opts)
            };
            parser.session.append_input(input.clone().into());
            parser.session.request_eof();
            drive_with_random_writes(&mut parser, None, 2, &mut random);
            assert!(parser.session.is_complete());
            html(&parser.root);
        });
        if result.is_err() {
            failures.push((seed, input));
        }
    }
    assert!(
        failures.is_empty(),
        "{} failures: {failures:#?}",
        failures.len()
    );
}
