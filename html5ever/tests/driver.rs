use html5ever::interface::{ElementFlags, NodeOrText, QuirksMode};
use html5ever::tendril::TendrilSink;
use html5ever::{
    driver, expanded_name, local_name, ns, tree_builder::TreeSink, Attribute, ExpandedName,
    ParseOpts, QualName, TokenizerResult,
};
use markup5ever::tendril::StrTendril;
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;

#[derive(Default)]
struct Sink {
    next_id: Cell<usize>,
    names: RefCell<HashMap<usize, &'static QualName>>,
}

impl Sink {
    fn get_id(&self) -> usize {
        let id = self.next_id.get();
        self.next_id.set(id + 2);
        id
    }
}

impl TreeSink for Sink {
    type Handle = usize;
    type Output = Self;
    type ElemName<'a> = ExpandedName<'a>;
    fn finish(self) -> Self {
        self
    }

    fn get_document(&self) -> usize {
        0
    }

    fn get_template_contents(&self, target: &usize) -> usize {
        if let Some(expanded_name!(html "template")) =
            self.names.borrow().get(target).map(|n| n.expanded())
        {
            target + 1
        } else {
            panic!("not a template element")
        }
    }

    fn same_node(&self, x: &usize, y: &usize) -> bool {
        x == y
    }

    fn elem_name(&self, target: &usize) -> ExpandedName<'_> {
        self.names
            .borrow()
            .get(target)
            .expect("not an element")
            .expanded()
    }

    fn create_element(&self, name: QualName, _: Vec<Attribute>, _: ElementFlags) -> usize {
        let id = self.get_id();
        // N.B. We intentionally leak memory here to minimize the implementation complexity
        //      of this example code. A real implementation would either want to use a real
        //      real DOM tree implentation, or else use an arena as the backing store for
        //      memory used by the parser.
        self.names
            .borrow_mut()
            .insert(id, Box::leak(Box::new(name)));
        id
    }

    fn create_comment(&self, _text: StrTendril) -> usize {
        self.get_id()
    }

    #[allow(unused_variables)]
    fn create_pi(&self, target: StrTendril, value: StrTendril) -> usize {
        unimplemented!()
    }

    fn append_before_sibling(&self, _sibling: &usize, _new_node: NodeOrText<usize>) {}

    fn append_based_on_parent_node(
        &self,
        _element: &usize,
        _prev_element: &usize,
        _new_node: NodeOrText<usize>,
    ) {
    }

    fn parse_error(&self, _msg: Cow<'static, str>) {}
    fn set_quirks_mode(&self, _mode: QuirksMode) {}
    fn append(&self, _parent: &usize, _child: NodeOrText<usize>) {}

    fn append_doctype_to_document(&self, _: StrTendril, _: StrTendril, _: StrTendril) {}
    fn add_attrs_if_missing(&self, target: &usize, _attrs: Vec<Attribute>) {
        assert!(self.names.borrow().contains_key(target), "not an element");
    }
    fn remove_from_parent(&self, _target: &usize) {}
    fn reparent_children(&self, _node: &usize, _new_parent: &usize) {}
    fn mark_script_already_started(&self, _node: &usize) {}
}

#[test]
fn test_driver_interrupted_by_non_script() {
    // https://github.com/servo/html5ever/issues/716
    let test_case = "<meta charset=\"UTF-8\" /><meta charset=\"UTF-8\" /> other stuff";
    let mut parser = driver::parse_document(Sink::default(), ParseOpts::default());
    parser.process(test_case.into());
    parser.finish();
}

/// Feed `html` and return the names of the scripts that interrupted the tokenizer.
fn interrupting_scripts(html: &str) -> Vec<&'static QualName> {
    let parser = driver::parse_document(Sink::default(), ParseOpts::default());
    parser.input_buffer.push_back(html.into());
    let mut scripts = vec![];
    while let TokenizerResult::Script(node) = parser.tokenizer.feed(&parser.input_buffer) {
        scripts.push(parser.tokenizer.sink.sink.names.borrow()[&node]);
    }
    scripts
}

#[test]
fn svg_script_end_tag_interrupts_before_the_following_input() {
    let parser = driver::parse_document(Sink::default(), ParseOpts::default());
    parser
        .input_buffer
        .push_back("<svg><g><script>one()".into());
    assert!(matches!(
        parser.tokenizer.feed(&parser.input_buffer),
        TokenizerResult::Done
    ));
    parser
        .input_buffer
        .push_back("</script><circle/></g></svg>".into());
    let TokenizerResult::Script(node) = parser.tokenizer.feed(&parser.input_buffer) else {
        panic!("the end tag of an SVG script must interrupt the tokenizer");
    };
    assert_eq!(
        parser.tokenizer.sink.sink.elem_name(&node),
        expanded_name!(svg "script")
    );
    assert!(!parser.input_buffer.is_empty());
}

#[test]
fn only_svg_scripts_in_foreign_content_interrupt() {
    for (html, count) in [
        ("<svg><script href='a.js'/><circle/>", 1),
        ("<svg><script></script><script/><script></script>", 3),
        ("<math><script>x</script><script/></math>", 0),
        // `</script>` when the current node is not the script.
        ("<svg><script><g></script>", 0),
    ] {
        let scripts = interrupting_scripts(html);
        assert_eq!(scripts.len(), count, "{html}");
        assert!(scripts
            .iter()
            .all(|name| name.expanded() == expanded_name!(svg "script")));
    }
}

/// The nesting limit does not change which element the end tag closes.
#[test]
fn svg_script_beyond_the_nesting_limit() {
    for (depth, inner, count) in [(507, "", 1), (508, "<g>", 0), (600, "", 1)] {
        let html = format!("<svg>{}<script>{inner}</script>", "<g>".repeat(depth));
        let scripts = interrupting_scripts(&html);
        assert_eq!(scripts.len(), count, "{depth} {inner}");
        assert!(scripts
            .iter()
            .all(|name| name.expanded() == expanded_name!(svg "script")));
    }
}
