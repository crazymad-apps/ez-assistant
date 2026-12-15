//! 钉钉机器人来信解析：把平台推送的 `data` JSON 转成平台无关的来信描述。
//!
//! 字段形状以 F01 M0 实测为准：单聊 `conversationType` 为 `"1"`；`picture` 与 `file` 的媒体在
//! `content.downloadCode`；`richText` 是按序排列的文字项与图片项；回复某条消息时 `text` 带
//! `isReplyMsg` 与 `repliedMsg`。解析只读取需要的字段，未知字段忽略。

use serde_json::Value;

use crate::channels::platform::{Incoming, IncomingGroup, Item};

pub(crate) fn parse(data: &str) -> Option<Incoming> {
    let value: Value = serde_json::from_str(data).ok()?;
    let message_id = value["msgId"].as_str()?.to_owned();
    let msgtype = value["msgtype"].as_str().unwrap_or_default();
    let in_group = value["conversationType"] != "1";
    let text = &value["text"];
    let mut quote = None;
    let mut quoted = None;
    if msgtype == "text" && text["isReplyMsg"].as_bool() == Some(true) {
        let replied = &text["repliedMsg"];
        let kind = replied["msgType"].as_str().unwrap_or_default();
        if let Some(id) = replied["msgId"].as_str() {
            // 群里的引用连同附件一起读取，不再另给文字。
            let summary = if in_group {
                quoted = items(kind, &replied["content"]["text"], &replied["content"]);
                String::new()
            } else {
                quote_text(kind, &replied["content"])
            };
            quote = Some((id.to_owned(), summary));
        }
    }
    let mut items = items(msgtype, &text["content"], &value["content"])
        .unwrap_or_else(|| vec![Item::Unsupported(msgtype.to_owned())]);
    let group = if in_group {
        drop_bot_mention(&mut items, &value["atUsers"]);
        Some(IncomingGroup {
            account: value["conversationId"].as_str()?.to_owned(),
            name: value["conversationTitle"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            mentioned: value["chatbotUserId"].as_str().is_some_and(|bot| {
                value["atUsers"]
                    .as_array()
                    .is_some_and(|users| users.iter().any(|user| user["dingtalkId"] == bot))
            }),
        })
    } else {
        None
    };
    // 群里可能有其他组织的成员，只有本组织成员才有账号。
    let outsider = in_group && value["senderCorpId"] != value["chatbotCorpId"];
    Some(Incoming {
        message_id,
        group,
        sender_account: value["senderStaffId"]
            .as_str()
            .filter(|account| !outsider && !account.is_empty())
            .map(str::to_owned),
        sender_name: value["senderNick"].as_str().unwrap_or_default().to_owned(),
        items,
        quote,
        quoted,
    })
}

/// 单聊引用没有本地记录时显示的文字。
fn quote_text(kind: &str, content: &Value) -> String {
    match (content["text"].as_str(), kind) {
        (Some(text), _) => text.to_owned(),
        (None, "picture") => "[图片]".to_owned(),
        (None, "file") => "[文件]".to_owned(),
        _ => String::new(),
    }
}

/// 来信与被引用的消息共用；二者只有文字所在的字段不同。内容不完整时返回 `None`。
fn items(kind: &str, text: &Value, content: &Value) -> Option<Vec<Item>> {
    Some(match kind {
        "text" => vec![Item::Text(text.as_str()?.to_owned())],
        "picture" => vec![Item::Image {
            resource: content["downloadCode"].as_str()?.to_owned(),
        }],
        "file" => vec![Item::File {
            resource: content["downloadCode"].as_str()?.to_owned(),
            name: content["fileName"]
                .as_str()
                .unwrap_or("钉钉文件")
                .to_owned(),
        }],
        "richText" => content["richText"]
            .as_array()?
            .iter()
            .filter_map(
                |item| match (item["type"].as_str(), item["text"].as_str()) {
                    (Some("picture"), _) => item["downloadCode"].as_str().map(|code| Item::Image {
                        resource: code.to_owned(),
                    }),
                    (_, Some(text)) => Some(Item::Text(text.to_owned())),
                    _ => None,
                },
            )
            .collect(),
        other => vec![Item::Unsupported(other.to_owned())],
    })
}

/// 去掉群来信中对本机器人的 @。平台已从纯文字中去掉，只留下空格；富文本中仍是单独一项
/// “@机器人名”。来信不带机器人名，因此只在没有 @ 其他人时去掉，避免误删对别人的 @。
fn drop_bot_mention(items: &mut Vec<Item>, at_users: &Value) {
    let only_bot = at_users.as_array().is_some_and(|users| users.len() == 1);
    let mention = items.iter().position(
        |item| matches!(item, Item::Text(text) if text.starts_with('@') && !text.trim().contains(char::is_whitespace)),
    );
    if let (true, true, Some(index)) = (only_bot, items.len() > 1, mention) {
        items.remove(index);
    }
    for item in items.iter_mut() {
        if let Item::Text(text) = item {
            *text = text.trim().to_owned();
        }
    }
    items.retain(|item| !matches!(item, Item::Text(text) if text.is_empty()));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn base(msgtype: &str, body: Value) -> String {
        let mut value = json!({
            "msgId": "msg-1", "conversationType": "1", "senderStaffId": "staff-1",
            "senderNick": "主人", "msgtype": msgtype,
        });
        for (key, item) in body.as_object().unwrap() {
            value[key] = item.clone();
        }
        value.to_string()
    }

    #[test]
    fn text_and_reply_keep_quote_from_platform() {
        let parsed = parse(&base(
            "text",
            json!({"text": {"content": "测试回复", "isReplyMsg": true,
                "repliedMsg": {"msgId": "msg-0", "msgType": "text", "content": {"text": "你好"}}}}),
        ))
        .unwrap();
        assert_eq!(parsed.items, vec![Item::Text("测试回复".into())]);
        assert_eq!(parsed.quote, Some(("msg-0".into(), "你好".into())));
        assert_eq!(
            parsed.plain_text(),
            None,
            "quoted text is not a pairing code"
        );
        assert_eq!(parsed.group, None);
        assert_eq!(parsed.sender_account.as_deref(), Some("staff-1"));
    }

    #[test]
    fn media_and_rich_text_keep_platform_order() {
        let picture = parse(&base(
            "picture",
            json!({"content": {"downloadCode": "d1", "pictureDownloadCode": "p1"}}),
        ))
        .unwrap();
        assert_eq!(
            picture.items,
            vec![Item::Image {
                resource: "d1".into()
            }]
        );
        let file = parse(&base(
            "file",
            json!({"content": {"downloadCode": "d2", "fileName": "报价.xlsx"}}),
        ))
        .unwrap();
        assert_eq!(
            file.items,
            vec![Item::File {
                resource: "d2".into(),
                name: "报价.xlsx".into()
            }]
        );
        let rich = parse(&base(
            "richText",
            json!({"content": {"richText": [
                {"type": "picture", "downloadCode": "d3", "pictureDownloadCode": "p3"},
                {"text": "\n"}, {"text": "图文发送测试"}]}}),
        ))
        .unwrap();
        assert_eq!(
            rich.items,
            vec![
                Item::Image {
                    resource: "d3".into()
                },
                Item::Text("\n".into()),
                Item::Text("图文发送测试".into()),
            ]
        );
    }

    fn group(msgtype: &str, body: Value) -> Value {
        let mut value: Value = serde_json::from_str(&base(msgtype, body)).unwrap();
        value["conversationType"] = json!("2");
        value["conversationId"] = json!("cid-1");
        value["conversationTitle"] = json!("采购群");
        value["chatbotUserId"] = json!("bot");
        value["atUsers"] = json!([{"dingtalkId": "bot"}]);
        value
    }

    #[test]
    fn group_messages_need_a_mention_from_the_same_organization() {
        let mut value = group("text", json!({"text": {"content": " 你好"}}));
        let parsed = parse(&value.to_string()).unwrap();
        assert_eq!(
            parsed.group,
            Some(IncomingGroup {
                account: "cid-1".into(),
                name: "采购群".into(),
                mentioned: true
            })
        );
        assert_eq!(parsed.items, [Item::Text("你好".into())]);

        value["atUsers"] = json!([{"dingtalkId": "someone"}]);
        assert!(!parse(&value.to_string()).unwrap().group.unwrap().mentioned);
        value["senderCorpId"] = json!("other-corp");
        assert_eq!(parse(&value.to_string()).unwrap().sender_account, None);
    }

    #[test]
    fn group_rich_text_drops_only_the_bot_mention() {
        let body = json!({"content": {"richText": [
            {"text": "@助理"}, {"text": "\n"}, {"type": "picture", "downloadCode": "d1"}]}});
        let mut value = group("richText", body);
        let image = Item::Image {
            resource: "d1".into(),
        };
        assert_eq!(parse(&value.to_string()).unwrap().items, [image]);
        value["atUsers"] = json!([{"dingtalkId": "bot"}, {"dingtalkId": "someone"}]);
        assert_eq!(parse(&value.to_string()).unwrap().items.len(), 2);

        let empty = group("text", json!({"text": {"content": " "}}));
        assert_eq!(parse(&empty.to_string()).unwrap().items, []);
    }

    #[test]
    fn group_quotes_carry_the_original_content() {
        let reply = |kind: &str, content: Value| {
            let value = group(
                "text",
                json!({"text": {"content": " 看下", "isReplyMsg": true,
                    "repliedMsg": {"msgId": "msg-0", "msgType": kind, "content": content}}}),
            );
            parse(&value.to_string()).unwrap()
        };
        let parsed = reply("picture", json!({"downloadCode": "d1"}));
        assert_eq!(parsed.quote, Some(("msg-0".into(), String::new())));
        assert_eq!(
            parsed.quoted,
            Some(vec![Item::Image {
                resource: "d1".into()
            }])
        );
        assert_eq!(
            reply("text", json!({"text": "原文"})).quoted,
            Some(vec![Item::Text("原文".into())])
        );
        assert_eq!(reply("file", json!({})).quoted, None);
    }

    #[test]
    fn unknown_types_are_recognized() {
        let parsed = parse(&base("audio", json!({}))).unwrap();
        assert_eq!(parsed.items, vec![Item::Unsupported("audio".into())]);
        assert!(parse("{}").is_none());
    }
}
