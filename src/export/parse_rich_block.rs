//! Native TL page block parsing.
use super::{
    model::{array, boolean, integer, kind, string},
    model_peers::type_is,
    model_rich::*,
    parse_rich_text::*,
};
use serde_json::Value;

fn list_item(item: &Value, ordered: bool, depth: usize) -> RichListItem {
    let mut r = RichListItem {
        task_state: if !boolean(item, "checkbox") {
            RichTaskState::None_
        } else if boolean(item, "checked") {
            RichTaskState::Checked
        } else {
            RichTaskState::Unchecked
        },
        ..Default::default()
    };
    if ordered {
        r.num = item["num"].as_str().map(str::to_owned);
        r.value = item["value"].as_i64();
        r.r#type = item["type"].as_str().map(str::to_owned);
    }
    if type_is(item, "PageListItemBlocks") || type_is(item, "PageListOrderedItemBlocks") {
        r.content = RichListItemContent::Blocks;
        fill_rich_blocks(array(item, "blocks"), depth + 1, &mut r.blocks);
    } else {
        r.text = Some(parse_rich_text_depth(&item["text"], depth + 1));
    }
    r
}
fn table_cell(data: &Value, depth: usize) -> RichTableCell {
    RichTableCell {
        header: boolean(data, "header"),
        alignment: if boolean(data, "align_right") {
            RichTableAlignment::Right
        } else if boolean(data, "align_center") {
            RichTableAlignment::Center
        } else {
            RichTableAlignment::Left
        },
        vertical_alignment: if boolean(data, "valign_bottom") {
            RichTableVerticalAlignment::Bottom
        } else if boolean(data, "valign_middle") {
            RichTableVerticalAlignment::Middle
        } else {
            RichTableVerticalAlignment::Top
        },
        text: if data["text"].is_null() {
            None
        } else {
            Some(parse_rich_text_depth(&data["text"], depth + 1))
        },
        colspan: data["colspan"].as_i64(),
        rowspan: data["rowspan"].as_i64(),
    }
}
fn related_article(data: &Value) -> RichRelatedArticle {
    RichRelatedArticle {
        url: string(data, "url").into(),
        webpage_id: integer(data, "webpage_id"),
        title: data["title"].as_str().map(str::to_owned),
        description: data["description"].as_str().map(str::to_owned),
        author: data["author"].as_str().map(str::to_owned),
        photo_id: data["photo_id"].as_i64(),
        published_date: data["published_date"].as_i64(),
    }
}
fn fill_text_block(kind: RichBlockKind, text: &Value, depth: usize, out: &mut RichBlock) {
    out.kind = kind;
    fill_rich_text(text, depth + 1, &mut out.text);
}
pub fn parse_rich_block(block: &Value) -> RichBlock {
    let mut out = Box::new(RichBlock::default());
    fill_rich_block(block, 0, &mut out);
    *out
}
fn fill_rich_block(block: &Value, depth: usize, out: &mut RichBlock) {
    if depth >= MAX_RICH_DEPTH {
        out.kind = RichBlockKind::Unsupported;
        out.unsupported = true;
        return;
    }
    let raw = kind(block);
    let name = raw
        .trim_start_matches("PageBlock")
        .trim_start_matches("pageBlock");
    let level = match name {
        "Title" | "Heading1" => 1,
        "Subtitle" | "Heading2" => 2,
        "Header" | "Heading3" => 3,
        "Subheader" | "Heading4" => 4,
        "Kicker" | "Heading5" => 5,
        "Heading6" => 6,
        _ => 0,
    };
    if level != 0 {
        out.heading_level = level;
        fill_text_block(RichBlockKind::Heading, &block["text"], depth, out);
        return;
    }
    match name {
        "Paragraph" => fill_text_block(RichBlockKind::Paragraph, &block["text"], depth, out),
        "Footer" => fill_text_block(RichBlockKind::Footer, &block["text"], depth, out),
        "Thinking" => fill_text_block(RichBlockKind::Thinking, &block["text"], depth, out),
        "Unsupported" => {
            out.kind = RichBlockKind::Unsupported;
            out.unsupported = true;
        }
        "AuthorDate" => {
            out.date = integer(block, "published_date");
            fill_text_block(RichBlockKind::AuthorDate, &block["author"], depth, out);
        }
        "Preformatted" => {
            out.language = string(block, "language").into();
            fill_text_block(RichBlockKind::Code, &block["text"], depth, out);
        }
        "Divider" => out.kind = RichBlockKind::Divider,
        "Anchor" => {
            out.kind = RichBlockKind::Anchor;
            out.name = string(block, "name").into();
        }
        "Cover" => {
            out.kind = RichBlockKind::Cover;
            out.blocks.push(RichBlock::default());
            fill_rich_block(&block["cover"], depth + 1, &mut out.blocks[0]);
        }
        "Channel" => {
            out.kind = RichBlockKind::Channel;
            out.channel = parse_rich_channel(&block["channel"]);
        }
        "Math" => {
            out.kind = RichBlockKind::Math;
            out.formula = string(block, "source").into();
        }
        "Photo" => {
            out.kind = RichBlockKind::Photo;
            out.photo_id = integer(block, "photo_id");
            fill_rich_caption(&block["caption"], depth + 1, &mut out.caption);
            out.spoiler = boolean(block, "spoiler");
            out.optional_url = block["url"].as_str().map(str::to_owned);
            out.optional_webpage_id = block["webpage_id"].as_i64();
        }
        "Video" => {
            out.kind = RichBlockKind::Video;
            out.document_id = integer(block, "video_id");
            fill_rich_caption(&block["caption"], depth + 1, &mut out.caption);
            out.autoplay = boolean(block, "autoplay");
            out.r#loop = boolean(block, "loop");
            out.spoiler = boolean(block, "spoiler");
        }
        "Audio" | "Document" => {
            out.kind = if name == "Audio" {
                RichBlockKind::Audio
            } else {
                RichBlockKind::File
            };
            out.document_id = integer(
                block,
                if name == "Audio" {
                    "audio_id"
                } else {
                    "document_id"
                },
            );
            fill_rich_caption(&block["caption"], depth + 1, &mut out.caption);
        }
        "Embed" => {
            out.kind = RichBlockKind::Embed;
            out.full_width = boolean(block, "full_width");
            out.allow_scrolling = boolean(block, "allow_scrolling");
            fill_rich_caption(&block["caption"], depth + 1, &mut out.caption);
            out.optional_url = block["url"].as_str().map(str::to_owned);
            out.html = block["html"].as_str().map(str::to_owned);
            out.poster_photo_id = block["poster_photo_id"].as_i64();
            out.width = block["w"].as_i64();
            out.height = block["h"].as_i64();
        }
        "EmbedPost" => {
            out.kind = RichBlockKind::EmbedPost;
            out.url = string(block, "url").into();
            out.webpage_id = integer(block, "webpage_id");
            out.author_photo_id = integer(block, "author_photo_id");
            out.author = string(block, "author").into();
            out.date = integer(block, "date");
            fill_rich_blocks(array(block, "blocks"), depth + 1, &mut out.blocks);
            fill_rich_caption(&block["caption"], depth + 1, &mut out.caption);
        }
        "Collage" | "Slideshow" => {
            out.kind = if name == "Collage" {
                RichBlockKind::Collage
            } else {
                RichBlockKind::Slideshow
            };
            fill_rich_blocks(array(block, "items"), depth + 1, &mut out.blocks);
            fill_rich_caption(&block["caption"], depth + 1, &mut out.caption);
        }
        "Map" => {
            out.kind = RichBlockKind::Map;
            out.map_point = parse_rich_map_point(&block["geo"]);
            out.zoom = integer(block, "zoom");
            out.map_width = integer(block, "w");
            out.map_height = integer(block, "h");
            fill_rich_caption(&block["caption"], depth + 1, &mut out.caption);
        }
        "List" | "OrderedList" => {
            out.kind = RichBlockKind::List;
            out.list_kind = if name == "List" {
                RichListKind::Bullet
            } else {
                RichListKind::Ordered
            };
            if name != "List" {
                out.ordered_list = RichOrderedList {
                    r#type: block["type"].as_str().map(str::to_owned),
                    start: block["start"].as_i64(),
                    reversed: boolean(block, "reversed"),
                };
            }
            out.list_items = array(block, "items")
                .iter()
                .map(|i| list_item(i, name == "OrderedList", depth))
                .collect();
        }
        "Blockquote" | "Pullquote" => {
            fill_rich_text(&block["caption"], depth + 1, &mut out.quote_caption);
            out.pullquote = name == "Pullquote";
            fill_text_block(RichBlockKind::Quote, &block["text"], depth, out);
        }
        "BlockquoteBlocks" => {
            out.kind = RichBlockKind::Quote;
            out.quote_content = RichQuoteContent::Blocks;
            fill_rich_blocks(array(block, "blocks"), depth + 1, &mut out.blocks);
            fill_rich_text(&block["caption"], depth + 1, &mut out.quote_caption);
        }
        "Table" => {
            out.bordered = boolean(block, "bordered");
            out.striped = boolean(block, "striped");
            out.compact = boolean(block, "compact");
            out.table_rows = array(block, "rows")
                .iter()
                .map(|r| RichTableRow {
                    cells: array(r, "cells")
                        .iter()
                        .map(|c| table_cell(c, depth))
                        .collect(),
                })
                .collect();
            fill_text_block(RichBlockKind::Table, &block["title"], depth, out);
        }
        "Details" => {
            out.open = boolean(block, "open");
            fill_rich_blocks(array(block, "blocks"), depth + 1, &mut out.blocks);
            fill_text_block(RichBlockKind::Details, &block["title"], depth, out);
        }
        "RelatedArticles" => {
            out.kind = RichBlockKind::RelatedArticles;
            fill_rich_text(&block["title"], depth + 1, &mut out.text);
            out.related_articles = array(block, "articles")
                .iter()
                .map(related_article)
                .collect();
        }
        "ButtonRow" => {
            out.kind = RichBlockKind::ButtonRow;
            out.button_alignment = if boolean(block, "align_left") {
                RichButtonAlignment::Left
            } else if boolean(block, "align_center") {
                RichButtonAlignment::Center
            } else if boolean(block, "align_right") {
                RichButtonAlignment::Right
            } else {
                RichButtonAlignment::Stretch
            };
            out.buttons = array(block, "buttons")
                .iter()
                .filter_map(|b| {
                    parse_rich_button_depth(&b["text"], &b["type"], &b["style"], false, depth + 1)
                })
                .collect();
        }
        _ => {
            if type_is(block, "InputPageBlockMap") {
                out.kind = RichBlockKind::InputMap;
                out.map_point = parse_rich_map_point(&block["geo"]);
                out.zoom = integer(block, "zoom");
                out.map_width = integer(block, "w");
                out.map_height = integer(block, "h");
                fill_rich_caption(&block["caption"], depth + 1, &mut out.caption);
            }
        }
    }
}
fn fill_rich_blocks(blocks: &[Value], depth: usize, out: &mut Vec<RichBlock>) {
    if depth >= MAX_RICH_DEPTH {
        return;
    }
    out.reserve(blocks.len());
    for block in blocks {
        let idx = out.len();
        out.push(RichBlock::default());
        fill_rich_block(block, depth, &mut out[idx]);
    }
}
pub fn parse_rich_blocks(blocks: &[Value]) -> Vec<RichBlock> {
    let mut out = Vec::new();
    fill_rich_blocks(blocks, 0, &mut out);
    out
}
