//! Turns the model's Markdown into safe HTML. Raw HTML in the answer is
//! shown as text, so a model cannot put its own markup into the window.

use std::sync::LazyLock;

use pulldown_cmark::{html, CodeBlockKind, CowStr, Event, Options, Parser, Tag, TagEnd};
use syntect::html::{ClassStyle, ClassedHTMLGenerator};
use syntect::parsing::SyntaxSet;
use syntect::util::LinesWithEndings;

const MAX_HIGHLIGHTED_BYTES: usize = 60_000;
static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(SyntaxSet::load_defaults_newlines);

/// `highlight` is off while an answer is still arriving, to keep that fast.
pub fn markdown(text: &str, highlight: bool) -> String {
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut events = Vec::new();
    let mut code: Option<(String, String)> = None;
    for event in Parser::new_ext(text, options) {
        match event {
            Event::Start(Tag::CodeBlock(kind)) => {
                let language = match kind {
                    CodeBlockKind::Fenced(info) => info.split([' ', ',']).next().unwrap_or_default().to_string(),
                    CodeBlockKind::Indented => String::new(),
                };
                code = Some((language, String::new()));
            }
            Event::End(TagEnd::CodeBlock) => {
                if let Some((language, body)) = code.take() {
                    events.push(Event::Html(code_block(&language, &body, highlight).into()));
                }
            }
            Event::Text(part) if code.is_some() => {
                if let Some((_, body)) = &mut code {
                    body.push_str(&part);
                }
            }
            Event::Html(raw) | Event::InlineHtml(raw) => events.push(Event::Text(raw)),
            Event::Start(Tag::Link { link_type, dest_url, title, id }) => {
                let dest_url = if is_web_link(&dest_url) { dest_url } else { CowStr::Borrowed("") };
                events.push(Event::Start(Tag::Link { link_type, dest_url, title, id }));
            }
            // The alternative text stays; the picture itself is not loaded.
            Event::Start(Tag::Image { .. }) | Event::End(TagEnd::Image) => {}
            other => events.push(other),
        }
    }
    let mut output = String::new();
    html::push_html(&mut output, events.into_iter());
    output
}

pub fn is_web_link(url: &str) -> bool {
    let url = url.to_ascii_lowercase();
    url.starts_with("https://") || url.starts_with("http://")
}

fn code_block(language: &str, body: &str, highlight: bool) -> String {
    let colored = if highlight { colorize(language, body) } else { None };
    let inner = colored.unwrap_or_else(|| escape(body));
    format!("<div class=\"code\"><div class=\"code-head\"><span>{}</span><button type=\"button\" data-copy>Copy</button></div><pre><code>{inner}</code></pre></div>\n", escape(language))
}

fn colorize(language: &str, body: &str) -> Option<String> {
    if language.is_empty() || body.len() > MAX_HIGHLIGHTED_BYTES {
        return None;
    }
    let syntax = SYNTAXES.find_syntax_by_token(language)?;
    let mut generator = ClassedHTMLGenerator::new_with_class_style(syntax, &SYNTAXES, ClassStyle::SpacedPrefixed { prefix: "s-" });
    for line in LinesWithEndings::from(body) {
        generator.parse_html_for_line_which_includes_newline(line).ok()?;
    }
    Some(generator.finalize())
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_html_and_scripts_stay_text() {
        for bad in ["<script>alert(1)</script>", "hi <img src=x onerror=alert(1)>", "```\"><script>\nx\n```", "```\n</code><script>\n```"] {
            for highlight in [true, false] {
                let html = markdown(bad, highlight);
                assert!(!html.contains("<script") && !html.contains("<img"), "{html}");
            }
        }
    }

    #[test]
    fn only_web_links_are_kept() {
        assert!(markdown("[a](https://example.com)", true).contains("href=\"https://example.com\""));
        assert!(!markdown("[a](javascript:alert(1))", true).contains("javascript"));
        assert!(!markdown("![a](https://example.com/x.png)", true).contains("<img"));
    }

    #[test]
    fn code_is_highlighted_once_complete() {
        let source = "```rust\nfn main() {}\n```";
        assert!(markdown(source, true).contains("s-keyword") || markdown(source, true).contains("s-storage"));
        assert!(!markdown(source, false).contains("s-storage"));
    }
}
