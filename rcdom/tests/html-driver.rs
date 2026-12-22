use html5ever::driver;
use html5ever::serialize;
use html5ever::tendril::TendrilSink;
use markup5ever_rcdom::{Handle, NodeData, RcDom, SerializableHandle};

#[test]
fn from_utf8() {
    let dom = driver::parse_document(RcDom::default(), Default::default())
        .from_utf8()
        .one("<title>Test".as_bytes());
    let mut serialized = Vec::new();
    let document: SerializableHandle = dom.document.clone().into();
    serialize::serialize(&mut serialized, &document, Default::default()).unwrap();
    assert_eq!(
        String::from_utf8(serialized).unwrap().replace(' ', ""),
        "<html><head><title>Test</title></head><body></body></html>"
    );
}

#[test]
fn many_templates() {
    let mut body = String::new();
    for _ in 1..10000 {
        body.push_str("<template>");
    }
    let _ = driver::parse_document(RcDom::default(), Default::default())
        .from_utf8()
        .one(body.as_bytes());
}

/// `<html>`, `<body>` and 510 `<div>` elements are 512 open elements, the nesting limit.
const DIVS_UP_TO_LIMIT: usize = 510;

/// Parse `source` below many `<div>` elements, just under, at and past the nesting limit.
/// Returns the documents.
fn check_around_nesting_limit(source: &str, expected: &str) -> Vec<Handle> {
    let mut documents = vec![];
    for depth in [1, 508, 509, 510, 511, 512, 600] {
        let dom = driver::parse_document(RcDom::default(), Default::default())
            .one("<div>".repeat(depth) + source);
        let mut serialized = Vec::new();
        let document: SerializableHandle = dom.document.clone().into();
        serialize::serialize(&mut serialized, &document, Default::default()).unwrap();

        let nested = depth.min(DIVS_UP_TO_LIMIT);
        let expected = format!(
            "<html><head></head><body>{}{}{expected}{}</body></html>",
            "<div>".repeat(nested),
            "<div></div>".repeat(depth - nested),
            "</div>".repeat(nested),
        );
        assert_eq!(String::from_utf8(serialized).unwrap(), expected, "{depth}");
        documents.push(dom.document);
    }
    documents
}

#[test]
fn raw_text_past_nesting_limit() {
    let source = "<script>a < b</script><style>c > d</style><textarea>e</textarea>\
                  <title>f</title><iframe>g</iframe><xmp>h</xmp>i";
    check_around_nesting_limit(source, source);
}

#[test]
fn template_text_past_nesting_limit() {
    fn template_text(node: &Handle) -> Option<String> {
        if let NodeData::Element {
            template_contents, ..
        } = &node.data
        {
            if let Some(contents) = &*template_contents.borrow() {
                let children = contents.children.borrow();
                let text = children.iter().map(|child| match &child.data {
                    NodeData::Text { contents } => contents.borrow().to_string(),
                    _ => panic!("not a text node"),
                });
                return Some(text.collect());
            }
        }
        node.children.borrow().iter().find_map(template_text)
    }

    // The serializer leaves out the contents of the template.
    let expected = "<template></template>b";
    for document in check_around_nesting_limit("<template>a</template>b", expected) {
        assert_eq!(template_text(&document).as_deref(), Some("a"));
    }
}
