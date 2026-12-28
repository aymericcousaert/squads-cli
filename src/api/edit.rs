//! What an edit sends: the new text, plus everything the old message carried
//! that the new text does not replace.

use std::sync::LazyLock;

use anyhow::{anyhow, bail, Result};
use regex::Regex;
use serde_json::{json, Value};

/// A tag, with any `>` inside a quoted attribute read as part of it.
static TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"<(/?)([A-Za-z][A-Za-z0-9]*)((?:[^>"']|"[^"]*"|'[^']*')*)>"#).unwrap()
});

const QUOTES: [&str; 2] = ["schema.skype.com/Reply", "schema.skype.com/Forward"];
const MENTION: &str = "schema.skype.com/Mention";

/// Properties an edit does not send again: the service's own, and those that
/// describe the old text. Every other one is lost for good if it is left out.
const REPLACED_PROPERTIES: [&str; 9] = [
    "edittime",
    "deletetime",
    "systemdelete",
    "emotions",
    "isread",
    "activity",
    "languageStamp",
    "links",
    "mentions",
];

/// The body of an edit, and who the old text mentioned that the new one does not.
#[derive(Debug)]
pub struct MessageEdit {
    pub body: Value,
    pub dropped_mentions: Vec<String>,
}

/// Build the edit of `original`, the message as the chat service returns it.
///
/// An image the new text does not hold is kept, unless `remove_images` is set.
pub fn message_edit(
    original: &Value,
    my_id: &str,
    html: &str,
    remove_images: bool,
    now_ms: i64,
) -> Result<MessageEdit> {
    let message_id = original["id"]
        .as_str()
        .ok_or_else(|| anyhow!("Message not found"))?;
    check_editable(original, my_id)?;
    if is_blank(html) {
        bail!("Message cannot be empty");
    }

    let old_html = original["content"].as_str().unwrap_or_default();
    let old_properties = unescaped(&original["properties"]);
    let (content, mentions, dropped_mentions) =
        keep_mentions(html, &unescaped(&old_properties["mentions"]));

    let mut properties = old_properties.as_object().cloned().unwrap_or_default();
    properties
        .retain(|name, value| !value.is_null() && !REPLACED_PROPERTIES.contains(&name.as_str()));
    properties.insert("edittime".into(), json!(now_ms.to_string()));
    properties.insert("mentions".into(), json!(serde_json::to_string(&mentions)?));

    let mut body = json!({
        "id": message_id,
        "content": keep_quotes_and_images(old_html, &content, remove_images),
        "messagetype": "RichText/Html",
        "contenttype": "text",
        "properties": properties,
    });
    if let Some(references) = original.get("amsreferences").filter(|v| v.is_array()) {
        body["amsreferences"] = references.clone();
    }

    Ok(MessageEdit {
        body,
        dropped_mentions,
    })
}

fn check_editable(original: &Value, my_id: &str) -> Result<()> {
    // Checked first: a deleted message may come back with little else.
    let deleted_at = &unescaped(&original["properties"])["deletetime"];
    if !matches!(deleted_at, Value::Null)
        && !matches!(deleted_at.as_str(), Some("" | "0"))
        && deleted_at != 0
    {
        bail!("Cannot edit a deleted message");
    }

    let from = original["from"].as_str().unwrap_or_default();
    let mine = format!("8:orgid:{my_id}");
    if !crate::types::last_segment(from).eq_ignore_ascii_case(&mine) {
        bail!("Cannot edit a message you did not send");
    }

    let message_type = original["messagetype"].as_str().unwrap_or_default();
    if !matches!(message_type, "RichText/Html" | "Text") {
        bail!("Cannot edit this kind of message ({message_type})");
    }

    // Their markup is not one tag to carry over, so an edit would lose them.
    let content = original["content"].as_str().unwrap_or_default();
    if TAG
        .captures_iter(content)
        .any(|tag| ["video", "audio"].contains(&tag[2].to_ascii_lowercase().as_str()))
    {
        bail!("Cannot edit a message with a video or audio clip: the edit would remove it");
    }
    Ok(())
}

/// Teams sends some objects as JSON inside a string.
fn unescaped(value: &Value) -> Value {
    value
        .as_str()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_else(|| value.clone())
}

/// Nothing to read and nothing to look at.
fn is_blank(html: &str) -> bool {
    let has_picture = TAG
        .captures_iter(html)
        .any(|tag| tag[2].eq_ignore_ascii_case("img"));
    !has_picture && !has_text(html)
}

fn has_text(html: &str) -> bool {
    let text = TAG.replace_all(html, "").replace("&nbsp;", " ");
    !text.trim().is_empty()
}

/// Put the old message's quotes, pictures and attachment markers around the new
/// text, each on the side of the text it was on.
fn keep_quotes_and_images(old: &str, new: &str, remove_images: bool) -> String {
    let new_has_quote = QUOTES.iter().any(|kind| new.contains(kind));
    let mut before = String::new();
    let mut after = String::new();
    let mut seen_text = false;
    let mut cursor = 0;
    // Where an open quote starts, and how many blockquotes are open in it.
    let mut quote: Option<(usize, usize)> = None;

    for tag in TAG.captures_iter(old) {
        let whole = tag.get(0).unwrap();
        let closing = !tag[1].is_empty();
        let name = tag[2].to_ascii_lowercase();
        let attributes = &tag[3];

        let kept = if let Some((start, depth)) = quote {
            if name != "blockquote" {
                continue;
            }
            let depth = if closing { depth - 1 } else { depth + 1 };
            quote = (depth > 0).then_some((start, depth));
            if depth > 0 {
                continue;
            }
            cursor = whole.end();
            if new_has_quote {
                continue;
            }
            old[start..whole.end()].to_string()
        } else {
            seen_text |= has_text(&old[cursor..whole.start()]);
            cursor = whole.end();
            if closing {
                continue;
            }
            match name.as_str() {
                "blockquote" if QUOTES.iter().any(|kind| attributes.contains(kind)) => {
                    quote = Some((whole.start(), 1));
                    continue;
                }
                "img"
                    if !remove_images
                        && !is_emoji(attributes)
                        && !carries_image(new, attributes) =>
                {
                    format!("<p>{}</p>", whole.as_str())
                }
                "attachment" if !new.contains(whole.as_str()) => {
                    format!("{}</attachment>", whole.as_str())
                }
                _ => continue,
            }
        };
        if seen_text {
            after.push_str(&kept);
        } else {
            before.push_str(&kept);
        }
    }

    format!("{before}{new}{after}")
}

/// Teams draws an emoji as a picture, but it is part of the text.
fn is_emoji(attributes: &str) -> bool {
    attributes.contains("schema.skype.com/Emoji")
}

fn carries_image(html: &str, attributes: &str) -> bool {
    attribute(attributes, "src").is_some_and(|src| html.contains(src))
}

fn attribute<'a>(attributes: &'a str, name: &str) -> Option<&'a str> {
    let start = attributes.find(&format!(" {name}=\""))? + name.len() + 3;
    attributes[start..].split('"').next()
}

/// Turn `@Name` back into the mention it was in the old message. Returns the
/// new content, the mentions it holds, and the names it no longer mentions.
fn keep_mentions(html: &str, old: &Value) -> (String, Vec<Value>, Vec<String>) {
    let mut old: Vec<&Value> = old.as_array().into_iter().flatten().collect();
    // Longest first, so "@Ada Fenwick" is not taken for "@Ada".
    old.sort_by_key(|m| std::cmp::Reverse(m["displayName"].as_str().unwrap_or_default().len()));

    let mut content = html.to_string();
    let mut kept: Vec<Value> = Vec::new();
    for mention in &old {
        let name = mention["displayName"].as_str().unwrap_or_default();
        let id = match &mention["id"] {
            Value::String(id) => id.clone(),
            id => id.to_string(),
        };
        let already_there = holds_mention(&content, &id);
        let (linked, found) = link_mention(&content, name, &id);
        if already_there || found {
            content = linked;
            kept.push((*mention).clone());
        }
    }

    // Teams can split one person into two mentions, first name and last name.
    let mut dropped: Vec<String> = Vec::new();
    for mention in &old {
        let name = mention["displayName"].as_str().unwrap_or_default();
        if !kept.iter().any(|k| k["mri"] == mention["mri"]) && !dropped.iter().any(|d| d == name) {
            dropped.push(name.to_string());
        }
    }
    (content, kept, dropped)
}

fn holds_mention(html: &str, id: &str) -> bool {
    TAG.captures_iter(html)
        .any(|tag| tag[3].contains(MENTION) && attribute(&tag[3], "itemid") == Some(id))
}

/// Replace `@name` with a mention, in the text only, never inside a tag.
fn link_mention(html: &str, name: &str, id: &str) -> (String, bool) {
    if name.is_empty() {
        return (html.to_string(), false);
    }
    // The name as Markdown leaves it, and as plain text is escaped.
    let escaped = name
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let quoted = escaped.replace('"', "&quot;").replace('\'', "&#39;");
    let pattern = Regex::new(&format!(
        r"(^|[^\w@.])@({}|{})($|[^\w])",
        regex::escape(&escaped),
        regex::escape(&quoted)
    ))
    .unwrap();
    let mention = format!(
        r#"${{1}}<span itemtype="http://{MENTION}" itemscope="" itemid="{id}">${{2}}</span>${{3}}"#
    );

    let mut out = String::with_capacity(html.len());
    let mut found = false;
    let mut cursor = 0;
    let mut link = |text: &str, out: &mut String| {
        found |= pattern.is_match(text);
        out.push_str(&pattern.replace_all(text, mention.as_str()));
    };
    for tag in TAG.find_iter(html) {
        link(&html[cursor..tag.start()], &mut out);
        out.push_str(tag.as_str());
        cursor = tag.end();
    }
    link(&html[cursor..], &mut out);
    (out, found)
}

#[cfg(test)]
mod tests {
    use super::*;

    const REPLY: &str = r#"<blockquote itemscope itemtype="http://schema.skype.com/Reply" itemid="1"><strong itemprop="mri">Ada</strong><p itemprop="preview">see you</p></blockquote>"#;

    fn mine(content: &str) -> Value {
        json!({
            "id": "1700000000000",
            "from": "https://teams.microsoft.com/api/chatsvc/emea/v1/users/ME/contacts/8:orgid:me",
            "messagetype": "RichText/Html",
            "content": content,
            "properties": {},
        })
    }

    fn edited(original: &Value, html: &str) -> MessageEdit {
        message_edit(original, "me", html, false, 1_700_000_000_005).expect("should be editable")
    }

    fn refusal(original: &Value, html: &str) -> String {
        message_edit(original, "me", html, false, 1)
            .unwrap_err()
            .to_string()
    }

    #[test]
    fn a_plain_edit_replaces_the_text() {
        assert_eq!(
            edited(&mine("<p>old</p>"), "<p>new</p>").body,
            json!({
                "id": "1700000000000",
                "content": "<p>new</p>",
                "messagetype": "RichText/Html",
                "contenttype": "text",
                "properties": { "edittime": "1700000000005", "mentions": "[]" },
            })
        );
    }

    #[test]
    fn files_subject_and_image_references_are_sent_again() {
        let files = r#"[{"fileName":"report.pdf"}]"#;
        let mut original = mine("<p>old</p>");
        original["properties"] = json!({ "files": files, "subject": "Release", "title": null, "deletetime": "0", "emotions": [], "links": "[]" });
        original["amsreferences"] = json!(["img-1"]);

        let body = edited(&original, "<p>new</p>").body;
        assert_eq!(body["properties"]["files"], files);
        assert_eq!(body["properties"]["subject"], "Release");
        for gone in ["title", "deletetime", "emotions", "links"] {
            assert!(body["properties"].get(gone).is_none(), "{gone}");
        }
        assert_eq!(body["amsreferences"], json!(["img-1"]));
    }

    #[test]
    fn a_reply_keeps_its_quote() {
        let original = mine(&format!("{REPLY}<p>old</p>"));
        let body = edited(&original, "<p>new</p>").body;
        assert_eq!(body["content"], format!("{REPLY}<p>new</p>"));
    }

    #[test]
    fn a_quote_in_the_new_html_replaces_the_old_one() {
        let original = mine(&format!("{REPLY}<p>old</p>"));
        let new = format!("{}<p>new</p>", REPLY.replace("see you", "bye"));
        assert_eq!(edited(&original, &new).body["content"], new);
    }

    /// A forward can quote a message that is itself a quote.
    #[test]
    fn a_nested_quote_is_kept_whole() {
        let forward = r#"<blockquote itemtype="http://schema.skype.com/Forward"><blockquote>a</blockquote><img src="x">b</blockquote>"#;
        let original = mine(&format!("<p>old</p>{forward}"));
        assert_eq!(
            edited(&original, "<p>new</p>").body["content"],
            format!("<p>new</p>{forward}")
        );
    }

    /// A blockquote someone typed is text, not a reply.
    #[test]
    fn a_plain_blockquote_is_replaced() {
        let original = mine("<blockquote><p>old</p></blockquote>");
        assert_eq!(
            edited(&original, "<p>new</p>").body["content"],
            "<p>new</p>"
        );
    }

    #[test]
    fn images_stay_on_their_side_and_emoji_go_with_the_text() {
        let first = r#"<img alt="a > b" src="https://x/a.png">"#;
        let last = r#"<img src="https://x/b.png">"#;
        let emoji = r#"<img itemtype="http://schema.skype.com/Emoji" src="https://x/e.png">"#;
        let original = mine(&format!("<p>{first}</p><p>old {emoji}</p><p>{last}</p>"));

        assert_eq!(
            edited(&original, "<p>new</p>").body["content"],
            format!("<p>{first}</p><p>new</p><p>{last}</p>")
        );
        // Placed by the caller, so not added a second time.
        let placed = format!("<p>new {last}</p>");
        assert_eq!(
            edited(&original, &placed).body["content"],
            format!("<p>{first}</p>{placed}")
        );
    }

    #[test]
    fn removed_images_go_and_the_quote_and_placed_ones_stay() {
        let first = r#"<img src="https://x/a.png">"#;
        let last = r#"<img src="https://x/b.png">"#;
        let original = mine(&format!("{REPLY}<p>{first}</p><p>old</p><p>{last}</p>"));
        let new = format!("<p>one</p><p>{last}</p><p>two</p>");

        let edit = message_edit(&original, "me", &new, true, 1).unwrap();
        assert_eq!(edit.body["content"], format!("{REPLY}{new}"));
    }

    fn mentioning_ada() -> Value {
        let mut original = mine(
            r#"<p>hi <span itemtype="http://schema.skype.com/Mention" itemid="0">Ada Fenwick</span></p>"#,
        );
        original["properties"]["mentions"] =
            json!(r#"[{"id":0,"mri":"8:orgid:ada","displayName":"Ada Fenwick"}]"#);
        original
    }

    #[test]
    fn a_name_written_again_stays_a_mention() {
        let edit = edited(&mentioning_ada(), "<p>bye @Ada Fenwick, all good</p>");
        assert_eq!(
            edit.body["content"],
            r#"<p>bye <span itemtype="http://schema.skype.com/Mention" itemscope="" itemid="0">Ada Fenwick</span>, all good</p>"#
        );
        assert_eq!(
            edit.body["properties"]["mentions"],
            r#"[{"displayName":"Ada Fenwick","id":0,"mri":"8:orgid:ada"}]"#
        );
        assert!(edit.dropped_mentions.is_empty());
    }

    #[test]
    fn a_mention_already_in_the_html_is_left_as_it_is() {
        let original = mentioning_ada();
        let html = original["content"].as_str().unwrap();
        let edit = edited(&original, html);
        assert_eq!(edit.body["content"], html);
        assert!(edit.dropped_mentions.is_empty());
    }

    #[test]
    fn a_mention_left_out_is_reported() {
        for html in [
            "<p>bye</p>",
            r#"<a href="https://x/@Ada Fenwick">x</a>"#,
            "me@Ada Fenwick",
        ] {
            let edit = edited(&mentioning_ada(), html);
            assert_eq!(edit.body["content"], html);
            assert_eq!(edit.body["properties"]["mentions"], "[]");
            assert_eq!(edit.dropped_mentions, ["Ada Fenwick"]);
        }
    }

    #[test]
    fn what_cannot_be_edited_says_why() {
        let mut theirs = mine("<p>old</p>");
        theirs["from"] = json!("8:orgid:someone-else");
        assert!(refusal(&theirs, "<p>new</p>").contains("you did not send"));

        for deletetime in [json!("1700000000000"), json!(1_700_000_000_000i64)] {
            let mut deleted = mine("");
            deleted["properties"]["deletetime"] = deletetime;
            assert!(refusal(&deleted, "<p>new</p>").contains("deleted message"));
        }

        let mut call = mine("<ended/>");
        call["messagetype"] = json!("Event/Call");
        assert!(refusal(&call, "<p>new</p>").contains("Event/Call"));

        let clip = mine(r#"<p>old</p><video src="https://x/v"></video>"#);
        assert!(refusal(&clip, "<p>new</p>").contains("video or audio"));

        assert!(refusal(&json!({}), "<p>new</p>").contains("not found"));
    }

    #[test]
    fn markup_with_nothing_in_it_is_empty() {
        for html in ["", " ", "<p></p>", "<p>&nbsp;<br></p>"] {
            assert!(refusal(&mine("<p>old</p>"), html).contains("cannot be empty"));
        }
        edited(&mine("<p>old</p>"), r#"<img src="https://x/a.png">"#);
    }
}
