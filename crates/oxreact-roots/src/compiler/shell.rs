// SPDX-License-Identifier: MIT
//! Recognize a small static app shell. Never infer the absence of executable
//! HTML from substring checks. Check the parsed input before removing a
//! script and the emitted shell again afterwards.
use html5ever::tokenizer::{
    BufferQueue, StartTag, Token, TokenSink, TokenSinkResult, Tokenizer, states::RawKind,
};
use std::cell::RefCell;

struct Shell<'a> {
    container: &'a str,
    entry: Option<&'a str>,
    state: RefCell<State>,
}

#[derive(Default)]
struct State {
    tags: Vec<String>,
    root: bool,
    script: bool,
    invalid: bool,
}

impl TokenSink for Shell<'_> {
    type Handle = ();

    fn process_token(&self, token: Token, _: u64) -> TokenSinkResult<()> {
        let mut state = self.state.borrow_mut();
        let parent = state.tags.last().cloned().unwrap_or_default();
        match token {
            Token::TagToken(tag) if tag.kind == StartTag => {
                let attr = |key: &str| {
                    tag.attrs
                        .iter()
                        .find(|a| &*a.name.local == key)
                        .map(|a| &*a.value)
                };
                let name = &*tag.name;
                let count = tag.attrs.len();
                let allowed = match name {
                    "html" => {
                        parent.is_empty() && (count == 0 || count == 1 && attr("lang").is_some())
                    }
                    "head" | "body" => (parent.is_empty() || parent == "html") && count == 0,
                    "meta" => {
                        parent == "head"
                            && count == 1
                            && attr("charset").is_some_and(|v| v.eq_ignore_ascii_case("utf-8"))
                    }
                    "title" => parent == "head" && count == 0,
                    "div" => {
                        let unique = !state.root;
                        state.root = true;
                        unique
                            && (parent == "body" || parent.is_empty())
                            && count == 1
                            && attr("id") == Some(self.container)
                    }
                    "script" => {
                        let unique = !state.script;
                        state.script = true;
                        unique
                            && matches!(parent.as_str(), "" | "head" | "body")
                            && count == 2
                            && attr("type") == Some("module")
                            && attr("src").is_some_and(|src| {
                                let path = src
                                    .strip_prefix("./")
                                    .or_else(|| src.strip_prefix('/'))
                                    .unwrap_or(src);
                                Some(path) == self.entry
                            })
                    }
                    // Only generated stylesheet links are allowed.
                    "link" => {
                        self.entry.is_none()
                            && count == 2
                            && attr("rel") == Some("stylesheet")
                            && attr("href").is_some_and(|v| {
                                v.starts_with('/') && !v.starts_with("//") && v.ends_with(".css")
                            })
                    }
                    _ => false,
                };
                state.invalid |= !allowed;
                if !matches!(name, "meta" | "link") {
                    state.invalid |= tag.self_closing;
                    state.tags.push(name.into());
                }
                match name {
                    "script" => return TokenSinkResult::RawData(RawKind::ScriptData),
                    "title" => return TokenSinkResult::RawData(RawKind::Rcdata),
                    _ => {}
                }
            }
            Token::TagToken(tag) => {
                state.invalid |= state.tags.pop().as_deref() != Some(&*tag.name);
            }
            Token::CharacterTokens(text) => {
                state.invalid |= parent != "title" && !text.trim().is_empty()
            }
            Token::CommentToken(_) | Token::DoctypeToken(_) | Token::EOFToken => {}
            _ => state.invalid = true,
        }
        TokenSinkResult::Continue
    }
}

pub(super) fn accepts(html: &str, container: &str, entry: Option<&str>) -> bool {
    let queue = BufferQueue::default();
    queue.push_back(html.into());
    let tokenizer = Tokenizer::new(
        Shell {
            container,
            entry,
            state: RefCell::default(),
        },
        Default::default(),
    );
    let _ = tokenizer.feed(&queue);
    tokenizer.end();
    let state = tokenizer.sink.state.into_inner();
    !state.invalid && state.tags.is_empty() && state.root && state.script == entry.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ambiguity_keeps_the_original_document_on_react() {
        let html = r#"<div id="root"></div><script src="./main.tsx" type="module"></script>"#;
        let check = |input: &str| accepts(input, "root", Some("main.tsx"));
        assert!(check(html));
        assert!(!accepts(html, "root", None));
        for input in [
            html.replace("div id", "div\nonclick = 'run()' id"),
            html.replace("root", "elsewhere"),
            html.replace("./main.tsx", "//main.tsx"),
            html.replace("./main.tsx", "main.tsx\" integrity=\"abc"),
            html.replace("<script", "<!--<script") + "-->",
            format!("<base href='/scripts/'>{html}"),
            format!("{html}<iframe></iframe>"),
            format!("{html}{html}"),
        ] {
            assert!(!check(&input), "{input}");
        }
    }
}
