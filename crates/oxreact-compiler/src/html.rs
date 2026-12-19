// SPDX-License-Identifier: MIT
//! html5ever builds the document tree. Keep element order and script text,
//! without copying styles, comments or the rest of the document's text.

use std::borrow::Cow;
use std::cell::{Cell, Ref, RefCell};

use html5ever::interface::tree_builder::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::{Attribute, QualName, parse_document};

use crate::{Action, Kind};

#[derive(Default)]
struct Node {
    name: Option<QualName>,
    attrs: Vec<Attribute>,
    children: Vec<usize>,
    parent: Option<usize>,
    template: Option<usize>,
    math: bool,
    text: String,
    line: usize,
}

impl Node {
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|a| &*a.name.local == name)
            .map(|a| a.value.trim())
    }

    fn tag(&self) -> &str {
        self.name.as_ref().map_or("", |name| &name.local)
    }
}

struct Document {
    nodes: RefCell<Vec<Node>>,
    line: Cell<usize>,
}

impl Document {
    fn push(&self, node: Node) -> usize {
        let mut nodes = self.nodes.borrow_mut();
        nodes.push(node);
        nodes.len() - 1
    }
}

impl TreeSink for Document {
    type Handle = usize;
    type Output = Vec<Node>;
    type ElemName<'a> = Ref<'a, QualName>;

    fn finish(self) -> Vec<Node> {
        self.nodes.into_inner()
    }
    fn get_document(&self) -> usize {
        0
    }
    fn parse_error(&self, _: Cow<'static, str>) {}
    fn set_quirks_mode(&self, _: QuirksMode) {}
    fn set_current_line(&self, line: u64) {
        self.line.set(line as usize);
    }
    fn append_doctype_to_document(&self, _: StrTendril, _: StrTendril, _: StrTendril) {}
    fn create_comment(&self, _: StrTendril) -> usize {
        self.push(Node::default())
    }
    fn create_pi(&self, _: StrTendril, _: StrTendril) -> usize {
        self.push(Node::default())
    }
    fn same_node(&self, a: &usize, b: &usize) -> bool {
        a == b
    }

    fn elem_name<'a>(&'a self, id: &'a usize) -> Ref<'a, QualName> {
        Ref::map(self.nodes.borrow(), |nodes| {
            nodes[*id].name.as_ref().expect("element")
        })
    }

    fn create_element(&self, name: QualName, attrs: Vec<Attribute>, flags: ElementFlags) -> usize {
        self.push(Node {
            name: Some(name),
            attrs,
            line: self.line.get(),
            template: flags.template.then(|| self.push(Node::default())),
            math: flags.mathml_annotation_xml_integration_point,
            ..Node::default()
        })
    }

    fn is_mathml_annotation_xml_integration_point(&self, id: &usize) -> bool {
        self.nodes.borrow()[*id].math
    }

    fn get_template_contents(&self, id: &usize) -> usize {
        self.nodes.borrow()[*id].template.expect("template")
    }

    fn append(&self, parent: &usize, child: NodeOrText<usize>) {
        match child {
            NodeOrText::AppendNode(id) => {
                self.remove_from_parent(&id);
                let mut nodes = self.nodes.borrow_mut();
                nodes[id].parent = Some(*parent);
                nodes[*parent].children.push(id);
            }
            NodeOrText::AppendText(text) => {
                let mut nodes = self.nodes.borrow_mut();
                if nodes[*parent].tag() == "script" {
                    nodes[*parent].text.push_str(&text);
                }
            }
        }
    }

    fn append_based_on_parent_node(
        &self,
        element: &usize,
        previous: &usize,
        child: NodeOrText<usize>,
    ) {
        if self.nodes.borrow()[*element].parent.is_some() {
            self.append_before_sibling(element, child);
        } else {
            self.append(previous, child);
        }
    }

    fn append_before_sibling(&self, sibling: &usize, child: NodeOrText<usize>) {
        if let NodeOrText::AppendNode(id) = child {
            self.remove_from_parent(&id);
            let mut nodes = self.nodes.borrow_mut();
            if let Some(parent) = nodes[*sibling].parent {
                nodes[id].parent = Some(parent);
                let children = &mut nodes[parent].children;
                let pos = children.iter().position(|n| n == sibling).expect("sibling");
                children.insert(pos, id);
            }
        }
    }

    fn add_attrs_if_missing(&self, id: &usize, attrs: Vec<Attribute>) {
        let mut nodes = self.nodes.borrow_mut();
        let existing = &mut nodes[*id].attrs;
        for attr in attrs {
            if !existing.iter().any(|a| a.name == attr.name) {
                existing.push(attr);
            }
        }
    }

    fn remove_from_parent(&self, id: &usize) {
        let mut nodes = self.nodes.borrow_mut();
        if let Some(parent) = nodes[*id].parent.take() {
            nodes[parent].children.retain(|child| child != id);
        }
    }

    fn reparent_children(&self, id: &usize, new: &usize) {
        let mut nodes = self.nodes.borrow_mut();
        let children = std::mem::take(&mut nodes[*id].children);
        for child in &children {
            nodes[*child].parent = Some(*new);
        }
        nodes[*new].children.extend(children);
    }
}

fn script(node: &Node) -> Option<Action> {
    let ty = node.attr("type").unwrap_or("").to_ascii_lowercase();
    let kind = match ty.as_str() {
        "module" => Kind::Module,
        "importmap" => return Some(Action::Issue("unsupported import map")),
        ""
        | "application/ecmascript"
        | "application/javascript"
        | "application/x-ecmascript"
        | "application/x-javascript"
        | "text/ecmascript"
        | "text/javascript"
        | "text/javascript1.0"
        | "text/javascript1.1"
        | "text/javascript1.2"
        | "text/javascript1.3"
        | "text/javascript1.4"
        | "text/javascript1.5"
        | "text/jscript"
        | "text/livescript"
        | "text/x-ecmascript"
        | "text/x-javascript" => Kind::Classic,
        _ => return None,
    };
    // HTML ignores href on a script. Following it could conceal inline code.
    let url = if node
        .name
        .as_ref()
        .is_some_and(|n| n.ns == html5ever::ns!(svg))
    {
        node.attr("href")
    } else {
        node.attr("src")
    };
    match url {
        Some("") => None,
        Some(src) => Some(Action::Link(kind, src.to_owned())),
        None if node.text.trim().is_empty() => None,
        None => Some(Action::Inline(kind, node.text.clone())),
    }
}

// TreeSink normalizes newlines. Recover the original extent so JS offsets
// still address the original file, including CRLF bytes in inline modules.
fn body_bytes(raw: &str, parsed: &str) -> Option<usize> {
    if raw.starts_with(parsed) {
        return Some(parsed.len());
    }
    let mut bytes = raw.bytes().peekable();
    let mut length = 0;
    for expected in parsed.bytes() {
        let byte = bytes.next()?;
        length += 1;
        if byte == b'\r' && expected == b'\n' {
            length += usize::from(bytes.next_if_eq(&b'\n').is_some());
        } else if byte != expected {
            return None;
        }
    }
    Some(length)
}

pub(super) fn scan(source: &str) -> Vec<(usize, Action)> {
    let sink = Document {
        nodes: RefCell::new(vec![Node::default()]),
        line: Cell::new(1),
    };
    let nodes = parse_document(sink, Default::default()).one(source);
    let mut stack = vec![0];
    let mut facts = Vec::new();
    let mut base = false;
    let mut starts = vec![0];
    starts.extend(source.match_indices('\n').map(|(offset, _)| offset + 1));
    let mut cursor = 0;
    while let Some(id) = stack.pop() {
        let node = &nodes[id];
        // Template contents are separate fragments, not active children.
        stack.extend(node.children.iter().rev().copied());
        let tag = node.tag();
        let handler = node.attrs.iter().any(|a| {
            a.name.local.starts_with("on")
                || (matches!(&*a.name.local, "href" | "src" | "action")
                    && a.value
                        .trim()
                        .get(..11)
                        .is_some_and(|s| s.eq_ignore_ascii_case("javascript:")))
        });
        let mut action = match tag {
            "base" if !base => node.attr("href").map(|href| {
                base = true;
                Action::Base(href.to_owned())
            }),
            "script" => script(node),
            "iframe" if let Some(doc) = node.attr("srcdoc") => Some(Action::Srcdoc(doc.to_owned())),
            "iframe" | "frame" => Some(Action::Link(
                Kind::Frame,
                node.attr("src").unwrap_or_default().to_owned(),
            )),
            "link" => node.attr("href").and_then(|href| {
                let rel = node.attr("rel")?;
                let has = |name| {
                    rel.split_ascii_whitespace()
                        .any(|token| token.eq_ignore_ascii_case(name))
                };
                let kind = if has("modulepreload") {
                    Kind::Preload
                } else if has("preload") && node.attr("as")?.eq_ignore_ascii_case("script") {
                    Kind::ScriptPreload
                } else {
                    return None;
                };
                Some(Action::Link(kind, href.to_owned()))
            }),
            "canvas" => Some(Action::Use("canvas", "HTML canvas")),
            _ => None,
        };
        if !handler && action.is_none() && tag != "script" {
            continue;
        }
        let line = starts
            .get(node.line.saturating_sub(1))
            .copied()
            .unwrap_or(0);
        let at = line.max(cursor);
        // TreeSink supplies the opening tag's last line. Only refine the
        // location here. The tree has already determined what is executable.
        let offset = source[at..]
            .match_indices('<')
            .take_while(|(i, _)| at + i < starts.get(node.line).copied().unwrap_or(source.len()))
            .find(|(i, _)| {
                source
                    .get(at + i + 1..at + i + 1 + tag.len())
                    .is_some_and(|n| n.eq_ignore_ascii_case(tag))
            })
            .map_or(at, |(i, _)| at + i);
        if tag == "iframe" && node.attr("sandbox").is_some() {
            facts.push((offset, Action::Use("frames", "sandboxed browsing context")));
        }
        if handler {
            facts.push((offset, Action::Issue("inline HTML event or script URL")));
        }
        let mut position = offset;
        cursor = offset + usize::from(source.as_bytes().get(offset) == Some(&b'<'));
        if tag == "script"
            && !node.text.is_empty()
            && let Some((start, len)) = source[offset..].match_indices('>').find_map(|(i, _)| {
                let start = offset + i + 1;
                body_bytes(&source[start..], &node.text).map(|len| (start, len))
            })
        {
            cursor = start + len;
            if let Some(Action::Inline(_, text)) = &mut action {
                position = start;
                *text = source[start..cursor].to_owned();
            }
        }
        if let Some(action) = action {
            facts.push((position, action));
        }
    }
    facts
}
