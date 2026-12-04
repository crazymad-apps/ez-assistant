//! 飞书来信解析：把推送的事件 JSON 转成平台无关的来信描述。
//!
//! 字段形状以 F03 M0 实测为准。账号使用 `union_id`：同一组织的不同应用之间不变，
//! 换用应用后仍能认出同一个人。只有与应用同属一个组织的用户才带账号，机器人和组织外来信由渠道
//! 服务按“没有账号”忽略。平台不提供被引用消息的原文，只给出它的消息 ID。

use serde_json::Value;

use crate::channels::platform::{Incoming, Item};

pub(in crate::channels) fn parse(data: &str) -> Option<Incoming> {
    let value: Value = serde_json::from_str(data).ok()?;
    if value["header"]["event_type"] != "im.message.receive_v1" {
        return None;
    }
    let (sender, message) = (&value["event"]["sender"], &value["event"]["message"]);
    let content: Value = serde_json::from_str(message["content"].as_str()?).ok()?;
    let items = match message["message_type"].as_str().unwrap_or_default() {
        "text" => vec![Item::Text(content["text"].as_str()?.to_owned())],
        "image" => vec![Item::Image {
            resource: content["image_key"].as_str()?.to_owned(),
        }],
        "file" => vec![Item::File {
            resource: content["file_key"].as_str()?.to_owned(),
            name: content["file_name"].as_str().unwrap_or_default().to_owned(),
        }],
        "post" => post_items(&content),
        other => vec![Item::Unsupported(other.to_owned())],
    };
    let same_tenant =
        sender["tenant_key"].is_string() && sender["tenant_key"] == value["header"]["tenant_key"];
    Some(Incoming {
        message_id: message["message_id"].as_str()?.to_owned(),
        single_chat: message["chat_type"] == "p2p",
        sender_account: (same_tenant && sender["sender_type"] == "user")
            .then(|| sender["sender_id"]["union_id"].as_str().map(str::to_owned))
            .flatten(),
        sender_name: String::new(),
        items,
        quote: message["parent_id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .map(|id| (id.to_owned(), String::new())),
    })
}

/// 富文本按段落排列：段内文字相连，段落之间换行，图片保持原位置。
fn post_items(content: &Value) -> Vec<Item> {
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
                    text.push('@');
                    text.push_str(element["user_name"].as_str().unwrap_or_default());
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
        let incoming = parse(&data.to_string()).unwrap();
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
        let incoming = parse(&data.to_string()).unwrap();
        assert_eq!(incoming.sender_account.as_deref(), Some("on_1"));
        assert_eq!(incoming.quote, Some(("om_0".to_owned(), String::new())));

        let mut outsider = data.clone();
        outsider["event"]["sender"]["tenant_key"] = json!("t2");
        assert_eq!(parse(&outsider.to_string()).unwrap().sender_account, None);
        let mut bot = data;
        bot["event"]["sender"]["sender_type"] = json!("bot");
        assert_eq!(parse(&bot.to_string()).unwrap().sender_account, None);
    }
}
