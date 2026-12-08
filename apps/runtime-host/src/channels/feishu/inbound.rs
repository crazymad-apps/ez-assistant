//! 飞书来信解析：把推送的事件 JSON 转成平台无关的来信描述。
//!
//! 字段形状以 F03 M0 实测为准。账号使用 `union_id`：同一组织的不同应用之间不变，
//! 换用应用后仍能认出同一个人。只有与应用同属一个组织的用户才带账号，机器人和组织外来信由渠道
//! 服务按“没有账号”忽略。平台不提供被引用消息的原文，只给出它的消息 ID。

use serde_json::Value;

use crate::channels::platform::{Incoming, IncomingGroup, Item};

pub(in crate::channels) fn is_group(event: &Value) -> bool {
    event["event"]["message"]["chat_type"] == "group"
}

/// `bot_id` 是机器人在本应用内的标识，只用于群来信。
pub(in crate::channels) fn parse(event: &Value, bot_id: Option<&str>) -> Option<Incoming> {
    if event["header"]["event_type"] != "im.message.receive_v1" {
        return None;
    }
    let (sender, message) = (&event["event"]["sender"], &event["event"]["message"]);
    let content: Value = serde_json::from_str(message["content"].as_str()?).ok()?;
    let mut mentions = mentions(&message["mentions"]);
    // 对本机器人的 @ 只用于触发，不属于正文。
    let bot = mentions
        .iter_mut()
        .find(|mention| bot_id.is_some_and(|id| mention.id == id));
    let mentioned_bot = bot.map(|mention| std::mem::take(&mut mention.text));
    let mut items = items(
        message["message_type"].as_str().unwrap_or_default(),
        &content,
        &mentions,
    )?;
    // 只 @ 了助理而没有其他内容时保留这个 @，使来信不为空。
    if let Some(mention) = &mentioned_bot {
        items.retain(|item| !matches!(item, Item::Text(text) if text.is_empty()));
        if items.is_empty() {
            items.push(Item::Text(mention.clone()));
        }
    }
    let same_tenant =
        sender["tenant_key"].is_string() && sender["tenant_key"] == event["header"]["tenant_key"];
    let group = if message["chat_type"] == "p2p" {
        None
    } else {
        Some(IncomingGroup {
            account: message["chat_id"].as_str()?.to_owned(),
            name: String::new(),
            mentioned: mentioned_bot.is_some(),
        })
    };
    Some(Incoming {
        message_id: message["message_id"].as_str()?.to_owned(),
        group,
        sender_account: (same_tenant && sender["sender_type"] == "user")
            .then(|| sender["sender_id"]["union_id"].as_str().map(str::to_owned))
            .flatten(),
        sender_name: String::new(),
        items,
        quote: message["parent_id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .map(|id| (id.to_owned(), String::new())),
        quoted: None,
    })
}

/// 按消息标识读取到的被引用消息；已撤回或无法解析时返回 `None`。
pub(in crate::channels) fn quoted_items(message: &Value) -> Option<Vec<Item>> {
    if message["deleted"] == true {
        return None;
    }
    let content: Value = serde_json::from_str(message["body"]["content"].as_str()?).ok()?;
    items(
        message["msg_type"].as_str()?,
        &content,
        &mentions(&message["mentions"]),
    )
}

/// 正文中的一个 @：`key` 是占位符，`text` 是替换后的文字。
struct Mention {
    key: String,
    id: String,
    text: String,
}

fn mentions(value: &Value) -> Vec<Mention> {
    let mut mentions: Vec<_> = value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|mention| {
            Some(Mention {
                key: mention["key"].as_str()?.to_owned(),
                id: mention["id"]["open_id"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                text: format!("@{}", mention["name"].as_str().unwrap_or_default()),
            })
        })
        .collect();
    // `@_user_1` 是 `@_user_10` 的前缀，先替换较长的。
    mentions.sort_by_key(|mention| std::cmp::Reverse(mention.key.len()));
    mentions
}

fn items(kind: &str, content: &Value, mentions: &[Mention]) -> Option<Vec<Item>> {
    Some(match kind {
        "text" => {
            let mut text = content["text"].as_str()?.to_owned();
            if !mentions.is_empty() {
                for mention in mentions {
                    text = text.replace(&mention.key, &mention.text);
                }
                text = text.trim().to_owned();
            }
            vec![Item::Text(text)]
        }
        "image" => vec![Item::Image {
            resource: content["image_key"].as_str()?.to_owned(),
        }],
        "file" => vec![Item::File {
            resource: content["file_key"].as_str()?.to_owned(),
            name: content["file_name"].as_str().unwrap_or_default().to_owned(),
        }],
        "post" => post_items(content, mentions),
        other => vec![Item::Unsupported(other.to_owned())],
    })
}

/// 富文本按段落排列：段内文字相连，段落之间换行，图片保持原位置。
fn post_items(content: &Value, mentions: &[Mention]) -> Vec<Item> {
    let mut items = Vec::new();
    let mut text = content["title"].as_str().unwrap_or_default().to_owned();
    let flush = |text: &mut String, items: &mut Vec<Item>| {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            items.push(Item::Text(trimmed.to_owned()));
        }
        text.clear();
    };
    for paragraph in content["content"].as_array().into_iter().flatten() {
        if !text.is_empty() {
            text.push('\n');
        }
        for element in paragraph.as_array().into_iter().flatten() {
            match element["tag"].as_str().unwrap_or_default() {
                "img" => {
                    if let Some(key) = element["image_key"].as_str() {
                        flush(&mut text, &mut items);
                        items.push(Item::Image {
                            resource: key.to_owned(),
                        });
                    }
                }
                "media" => {
                    flush(&mut text, &mut items);
                    items.push(Item::Unsupported("media".to_owned()));
                }
                "a" => {
                    let label = element["text"].as_str().unwrap_or_default();
                    let href = element["href"].as_str().unwrap_or_default();
                    text.push_str(label);
                    if !href.is_empty() && href != label {
                        text.push_str(&format!("（{href}）"));
                    }
                }
                "at" => {
                    let known = mentions.iter().find(|m| element["user_id"] == m.key);
                    match known {
                        Some(mention) => text.push_str(&mention.text),
                        None => {
                            text.push('@');
                            text.push_str(element["user_name"].as_str().unwrap_or_default());
                        }
                    }
                }
                "emotion" => {
                    text.push_str(&format!(
                        "[{}]",
                        element["emoji_type"].as_str().unwrap_or_default()
                    ));
                }
                _ => text.push_str(element["text"].as_str().unwrap_or_default()),
            }
        }
    }
    flush(&mut text, &mut items);
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn event(kind: &str, content: Value) -> Value {
        json!({
            "header": {"event_type": "im.message.receive_v1", "tenant_key": "t1"},
            "event": {
                "sender": {"sender_id": {"open_id": "ou_1", "union_id": "on_1"}, "sender_type": "user", "tenant_key": "t1"},
                "message": {"message_id": "om_1", "chat_type": "p2p", "message_type": kind,
                    "content": content.to_string()},
            },
        })
    }

    #[test]
    fn post_keeps_text_and_image_order() {
        let data = event(
            "post",
            json!({"title": "报价", "content": [
                [{"tag": "text", "text": "见 "}, {"tag": "a", "text": "链接", "href": "https://example.com"}],
                [{"tag": "img", "image_key": "img_1"}],
                [{"tag": "text", "text": "以上"}],
            ]}),
        );
        let incoming = parse(&data, None).unwrap();
        assert_eq!(
            incoming.items,
            [
                Item::Text("报价\n见 链接（https://example.com）".to_owned()),
                Item::Image {
                    resource: "img_1".to_owned()
                },
                Item::Text("以上".to_owned()),
            ]
        );
    }

    #[test]
    fn only_users_of_the_same_tenant_have_an_account() {
        let mut data = event("text", json!({"text": "你好"}));
        data["event"]["message"]["parent_id"] = json!("om_0");
        let incoming = parse(&data, None).unwrap();
        assert_eq!(incoming.sender_account.as_deref(), Some("on_1"));
        assert_eq!(incoming.quote, Some(("om_0".to_owned(), String::new())));

        let mut outsider = data.clone();
        outsider["event"]["sender"]["tenant_key"] = json!("t2");
        assert_eq!(parse(&outsider, None).unwrap().sender_account, None);
        let mut bot = data;
        bot["event"]["sender"]["sender_type"] = json!("bot");
        assert_eq!(parse(&bot, None).unwrap().sender_account, None);
    }

    #[test]
    fn group_text_names_members_and_drops_the_bot_mention() {
        let mut data = event("text", json!({"text": "@_user_1 问下 @_user_10 报价"}));
        data["event"]["message"]["chat_type"] = json!("group");
        data["event"]["message"]["chat_id"] = json!("oc_1");
        data["event"]["message"]["mentions"] = json!([
            {"key": "@_user_1", "id": {"open_id": "ou_bot"}, "name": "采购助理"},
            {"key": "@_user_10", "id": {"open_id": "ou_2"}, "name": "张三"},
        ]);
        let parsed = parse(&data, Some("ou_bot")).unwrap();
        assert!(parsed.group.unwrap().mentioned);
        assert_eq!(parsed.items, [Item::Text("问下 @张三 报价".to_owned())]);

        // 没有 @ 本机器人（包括只 @ 所有人）不触发。
        assert!(
            !parse(&data, Some("ou_other"))
                .unwrap()
                .group
                .unwrap()
                .mentioned
        );
        assert!(!parse(&data, None).unwrap().group.unwrap().mentioned);

        // 只 @ 助理时来信仍有内容。
        data["event"]["message"]["content"] = json!(json!({"text": "@_user_1"}).to_string());
        assert_eq!(
            parse(&data, Some("ou_bot")).unwrap().items,
            [Item::Text("@采购助理".to_owned())]
        );
    }
}
