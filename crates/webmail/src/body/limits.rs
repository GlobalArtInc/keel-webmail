use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::io::{self, Read};
use std::rc::Rc;
use std::time::Instant;

use html5ever::interface::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::{Attribute, ExpandedName, ParseOpts, QualName, local_name, ns, parse_fragment};

const NODES_MAX: usize = 20_000;
const DEPTH_MAX: usize = 200;
const ATTRIBUTES_MAX: usize = 4 * 1024 * 1024;
const ATTRIBUTE: usize = 40;
const STEP: usize = 256;
const COPIES_OTHERS: &str = "selectedcontent";

pub(super) fn fits(html: &str, until: Instant) -> bool {
    let is_broken = Rc::new(Cell::new(false));
    let counter = Counter {
        nodes: RefCell::default(),
        root: Node::new(QualName::new(None, ns!(), local_name!("")), false),
        spent: Cell::default(),
        repeated: Cell::default(),
        is_broken: is_broken.clone(),
    };
    let context = QualName::new(None, ns!(html), local_name!("div"));
    let mut parser = parse_fragment(counter, ParseOpts::default(), context, Vec::new(), false);
    let mut rest = html;
    while !rest.is_empty() {
        let (step, after) = rest.split_at(rest.ceil_char_boundary(STEP));
        parser.process(StrTendril::from_slice(step));
        if is_broken.get() || Instant::now() >= until {
            return false;
        }
        rest = after;
    }
    parser.finish()
}

pub(super) struct Timed<'a> {
    pub(super) rest: &'a [u8],
    pub(super) until: Instant,
}

impl Read for Timed<'_> {
    fn read(&mut self, room: &mut [u8]) -> io::Result<usize> {
        if Instant::now() >= self.until {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.rest.read(room)
    }
}

struct Node {
    name: QualName,
    takes_html: bool,
    parent: RefCell<Option<Rc<Node>>>,
}

impl Node {
    fn new(name: QualName, takes_html: bool) -> Rc<Self> {
        Rc::new(Self {
            name,
            takes_html,
            parent: RefCell::default(),
        })
    }

    fn is_too_deep(&self) -> bool {
        let mut above = self.parent.borrow().clone();
        for _ in 0..DEPTH_MAX {
            let Some(node) = above else {
                return false;
            };
            above = node.parent.borrow().clone();
        }
        above.is_some()
    }
}

struct Counter {
    nodes: RefCell<Vec<Rc<Node>>>,
    root: Rc<Node>,
    spent: Cell<usize>,
    repeated: Cell<usize>,
    is_broken: Rc<Cell<bool>>,
}

fn weight(attributes: &[Attribute]) -> usize {
    let own = |one: &Attribute| ATTRIBUTE + one.name.local.len() + one.value.len();
    attributes.iter().map(own).sum()
}

impl Counter {
    fn charge(&self, weight: usize) {
        let spent = self.spent.get().saturating_add(weight);
        self.spent.set(spent);
        if spent > ATTRIBUTES_MAX {
            self.is_broken.set(true);
        }
    }

    fn add(&self, name: QualName, takes_html: bool) -> Rc<Node> {
        if &*name.local == COPIES_OTHERS {
            self.is_broken.set(true);
        }
        let node = Node::new(name, takes_html);
        let mut nodes = self.nodes.borrow_mut();
        nodes.push(node.clone());
        if nodes.len() > NODES_MAX {
            self.is_broken.set(true);
        }
        node
    }

    fn add_unnamed(&self) -> Rc<Node> {
        self.add(QualName::new(None, ns!(), local_name!("")), false)
    }

    fn put(&self, child: NodeOrText<Rc<Node>>, parent: Option<Rc<Node>>) {
        if let NodeOrText::AppendNode(child) = child {
            child.parent.replace(parent);
            if child.is_too_deep() {
                self.is_broken.set(true);
            }
        }
    }
}

impl TreeSink for Counter {
    type Handle = Rc<Node>;
    type Output = bool;
    type ElemName<'a> = ExpandedName<'a>;

    fn finish(self) -> bool {
        let nodes = self.nodes.borrow();
        !self.is_broken.get() && !nodes.iter().any(|node| node.is_too_deep())
    }

    fn parse_error(&self, _: Cow<'static, str>) {}

    fn get_document(&self) -> Rc<Node> {
        self.root.clone()
    }

    fn elem_name<'a>(&'a self, target: &'a Rc<Node>) -> ExpandedName<'a> {
        target.name.expanded()
    }

    fn create_element(
        &self,
        name: QualName,
        attributes: Vec<Attribute>,
        flags: ElementFlags,
    ) -> Rc<Node> {
        self.charge(weight(&attributes));
        self.add(name, flags.mathml_annotation_xml_integration_point)
    }

    fn create_comment(&self, _: StrTendril) -> Rc<Node> {
        self.add_unnamed()
    }

    fn create_pi(&self, _: StrTendril, _: StrTendril) -> Rc<Node> {
        self.add_unnamed()
    }

    fn append(&self, parent: &Rc<Node>, child: NodeOrText<Rc<Node>>) {
        self.put(child, Some(parent.clone()));
    }

    fn append_based_on_parent_node(
        &self,
        element: &Rc<Node>,
        former: &Rc<Node>,
        child: NodeOrText<Rc<Node>>,
    ) {
        let parent = element.parent.borrow().clone();
        self.put(child, parent.or_else(|| Some(former.clone())));
    }

    fn append_doctype_to_document(&self, _: StrTendril, _: StrTendril, _: StrTendril) {}

    fn get_template_contents(&self, target: &Rc<Node>) -> Rc<Node> {
        target.clone()
    }

    fn same_node(&self, one: &Rc<Node>, other: &Rc<Node>) -> bool {
        Rc::ptr_eq(one, other)
    }

    fn set_quirks_mode(&self, _: QuirksMode) {}

    fn append_before_sibling(&self, sibling: &Rc<Node>, child: NodeOrText<Rc<Node>>) {
        let parent = sibling.parent.borrow().clone();
        self.put(child, parent);
    }

    fn add_attrs_if_missing(&self, _: &Rc<Node>, attributes: Vec<Attribute>) {
        let repeated = self.repeated.get() + weight(&attributes);
        self.repeated.set(repeated);
        self.charge(repeated);
    }

    fn is_mathml_annotation_xml_integration_point(&self, target: &Rc<Node>) -> bool {
        target.takes_html
    }

    fn remove_from_parent(&self, target: &Rc<Node>) {
        target.parent.replace(None);
    }

    fn reparent_children(&self, former: &Rc<Node>, parent: &Rc<Node>) {
        for node in &*self.nodes.borrow() {
            let is_child = {
                let own = node.parent.borrow();
                own.as_ref().is_some_and(|own| Rc::ptr_eq(own, former))
            };
            if is_child {
                node.parent.replace(Some(parent.clone()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn is_taken(html: &str) -> bool {
        fits(html, Instant::now() + Duration::from_secs(60))
    }

    #[test]
    fn an_ordinary_letter_fits() {
        let rows = "<tr><td><p><b>One</b> <a href='https://example.org'>two</a></p></td></tr>";
        let table = format!("<table>{}</table>", rows.repeat(1000));
        for html in ["", "plain", "<p>One<br>two", table.as_str()] {
            assert!(is_taken(html));
        }
    }

    #[test]
    fn depth_and_count_have_their_ends() {
        for (html, fitting) in [
            ("<div>".repeat(150), true),
            ("<div>".repeat(250), false),
            ("<br>".repeat(19_000), true),
            ("<br>".repeat(20_100), false),
            ("<!---->".repeat(20_100), false),
        ] {
            assert_eq!(is_taken(&html), fitting, "{}", &html[..5]);
        }
    }

    #[test]
    fn a_short_text_that_grows_into_many_nodes_is_stopped() {
        let fonts: String = (0..150).map(|at| format!("<font size={at}>")).collect();
        let html = format!("<p>{fonts}</p>{}", "<p>x</p>".repeat(10_000));
        assert!(!is_taken(&html));
        let hidden: String = (0..3000)
            .map(|at| format!("<font size={at}><table><td></font></td></table>"))
            .collect();
        assert!(!is_taken(&format!("{hidden}{}", "<p>x</p>".repeat(1000))));
        let copies = "<select><button><selectedcontent></button><option>x</select>";
        assert!(!is_taken(copies));
    }

    #[test]
    fn html_inside_of_a_formula_is_read_as_html() {
        let fonts: String = (0..150).map(|at| format!("<font a{at}>")).collect();
        let rest = "<nav>x</nav>".repeat(19_000);
        for encoding in ["text/html", "application/xhtml+xml"] {
            let open = format!("<math><annotation-xml encoding=\"{encoding}\"><section>{fonts}");
            assert!(!is_taken(&format!("{open}</section>{rest}")), "{encoding}");
        }
    }

    #[test]
    fn attributes_are_counted_where_they_are_kept_and_where_they_are_compared() {
        let whole =
            "<html lang=\"en\" xmlns:v=\"urn:schemas-microsoft-com:vml\"><body>a</body></html>";
        assert!(is_taken(&whole.repeat(20)));
        let repeated: String = (0..80_000).map(|at| format!("<html a{at}>")).collect();
        assert!(!is_taken(&repeated));
        let many: String = (0..3000).map(|at| format!(" a{at}")).collect();
        assert!(!is_taken(&format!(
            "<html{many}>{}",
            "<html>".repeat(10_000)
        )));
        let long = format!("<p><b title=\"{}\"></p>", "a".repeat(100_000));
        assert!(is_taken(&long));
        assert!(!is_taken(&format!("{long}{}", "<p>x</p>".repeat(1000))));
    }

    #[test]
    fn a_letter_that_takes_long_is_left() {
        assert!(!fits(&"<p>x</p>".repeat(100), Instant::now()));
        let attributes: String = (0..200_000).map(|at| format!(" a{at}")).collect();
        let start = Instant::now();
        let until = start + Duration::from_millis(200);
        assert!(!fits(&format!("<p{attributes}>"), until));
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}
