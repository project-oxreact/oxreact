// SPDX-License-Identifier: MIT
//! Manifest entry hints in document order. document.bin remains authoritative.

use html5ever::tokenizer::{
    BufferQueue, StartTag, Token, TokenSink, TokenSinkResult, Tokenizer, states::RawKind,
};
use std::cell::RefCell;
use url::{Position, Url};

#[derive(Default)]
struct Scripts {
    base: RefCell<Option<String>>,
    src: RefCell<Vec<String>>,
}

impl TokenSink for Scripts {
    type Handle = ();

    fn process_token(&self, token: Token, _: u64) -> TokenSinkResult<()> {
        if let Token::TagToken(tag) = token
            && tag.kind == StartTag
        {
            let attr = |name: &str| {
                tag.attrs
                    .iter()
                    .find(|a| &*a.name.local == name)
                    .map(|a| &*a.value)
            };
            match &*tag.name {
                "base" if self.base.borrow().is_none() => {
                    self.base.replace(attr("href").map(str::to_owned));
                }
                "script" => {
                    if attr("type").is_some_and(|s| s.trim().eq_ignore_ascii_case("module"))
                        && let Some(src) = attr("src")
                    {
                        self.src.borrow_mut().push(src.to_owned());
                    }
                    return TokenSinkResult::RawData(RawKind::ScriptData);
                }
                "style" | "iframe" | "xmp" | "noscript" | "noembed" | "noframes" => {
                    return TokenSinkResult::RawData(RawKind::Rawtext);
                }
                "title" | "textarea" => return TokenSinkResult::RawData(RawKind::Rcdata),
                _ => {}
            }
        }
        TokenSinkResult::Continue
    }
}

pub fn external_modules(entry: &str, html: &str) -> Result<Vec<String>, String> {
    let input = BufferQueue::default();
    input.push_back(html.into());
    let tokenizer = Tokenizer::new(Scripts::default(), Default::default());
    let _ = tokenizer.feed(&input);
    tokenizer.end();
    let root = Url::parse("http://oxreact.invalid/").unwrap();
    let mut base = root.join(entry).map_err(|e| e.to_string())?;
    if let Some(href) = tokenizer.sink.base.into_inner() {
        base = base.join(&href).map_err(|e| e.to_string())?;
    }
    tokenizer
        .sink
        .src
        .into_inner()
        .into_iter()
        .map(|src| {
            let url = base.join(&src).map_err(|e| e.to_string())?;
            if url.origin() != root.origin()
                || !url.username().is_empty()
                || url.password().is_some()
            {
                return Err(format!("module entry outside pack: {src}"));
            }
            Ok(url[Position::BeforePath..].to_owned())
        })
        .collect()
}
