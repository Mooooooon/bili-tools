use super::output::{confirm_action, is_json, print_json};
use crate::api::creator::{self, Chapter, Rules, positive};
use crate::api::upload::get_studio_archive_view;
use crate::auth;
use crate::error::{BiliLiveError, Result};
use serde_json::json;
use std::path::Path;

pub fn join(video: &str, season: &str, section: Option<&str>, dry_run: bool) -> Result<()> {
    let c = if dry_run {
        auth::ensure_login()?
    } else {
        auth::ensure_csrf()?
    };
    let dest = creator::resolve_section(&c, season, section)?;
    let view = get_studio_archive_view(&c, video)?;
    let arc = &view["archive"];
    let aid = positive(arc, "aid")?;
    let cid = positive(&view["videos"][0], "cid")?;
    let title = arc["title"].as_str().unwrap_or_default();
    let joined = view["in_season"]
        .as_bool()
        .ok_or_else(|| BiliLiveError::Parse("无法确定稿件是否已在合集".into()))?;
    let status = if joined {
        creator::already_joined(&c, aid, &dest)?;
        "已在目标合集，跳过"
    } else if dry_run {
        "预览，未提交"
    } else if confirm_action(&format!("将《{title}》(av{aid}) 加入 {dest}？"))? {
        creator::add_episode(&c, &dest, aid, cid, title)?;
        "加入成功"
    } else {
        "已取消"
    };
    if is_json() {
        print_json(
            &json!({"aid":aid,"destination":dest,"dry_run":dry_run,"already_joined":joined,"status":status}),
        )?;
    } else {
        println!("{status} · 《{title}》 · {dest}");
    }
    Ok(())
}

fn timestamp(text: &str) -> Option<i64> {
    let fields: Vec<_> = text.split(':').collect();
    let (hours, mins, secs) = match fields.as_slice() {
        [m, s] => ("0", *m, *s),
        [h, m, s] if m.len() == 2 => (*h, *m, *s),
        _ => return None,
    };
    if secs.len() != 2
        || ![hours, mins, secs]
            .iter()
            .all(|s| !s.is_empty() && s.bytes().all(|v| v.is_ascii_digit()))
    {
        return None;
    }
    let (h, m, s) = (
        hours.parse::<i64>().ok()?,
        mins.parse::<i64>().ok()?,
        secs.parse::<i64>().ok()?,
    );
    if s >= 60 || (fields.len() == 3 && m >= 60) {
        return None;
    }
    h.checked_mul(3600)?
        .checked_add(m.checked_mul(60)?)?
        .checked_add(s)
}

fn parse_chapters(text: &str, desc: bool, duration: i64, rules: &Rules) -> Result<Vec<Chapter>> {
    let mut cards: Vec<Chapter> = vec![];
    for (index, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let (stamp, title) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let title = title.trim();
        if desc && !(stamp.starts_with(|c: char| c.is_ascii_digit()) && stamp.contains(':')) {
            continue;
        }
        let n = index + 1;
        let from = timestamp(stamp).ok_or_else(|| {
            BiliLiveError::Input(format!("第 {n} 行时间格式错误，请使用 MM:SS 或 HH:MM:SS"))
        })?;
        if title.is_empty() || title.encode_utf16().count() > 16 {
            return Err(BiliLiveError::Input(format!(
                "第 {n} 行章节标题应为 1 至 16 字"
            )));
        }
        if from >= duration {
            return Err(BiliLiveError::Input(format!(
                "第 {n} 行起点超出分 P 时长 {duration} 秒"
            )));
        }
        if let Some(prev) = cards.last_mut() {
            if from <= prev.from {
                return Err(BiliLiveError::Input(format!("第 {n} 行时间未递增")));
            }
            prev.to = from;
        } else if from != 0 {
            return Err(BiliLiveError::Input("第一章须从 00:00 开始".into()));
        }
        cards.push(Chapter {
            from,
            to: duration,
            content: title.into(),
            state: None,
        });
    }
    if rules.limit == 0 {
        return Err(BiliLiveError::Input(format!(
            "当前分 P 不可添加章节：{}",
            rules.msg
        )));
    }
    if cards.len() < 2 || cards.len() > rules.limit {
        return Err(BiliLiveError::Input(format!(
            "提取到 {} 章，需要 2 至 {} 章",
            cards.len(),
            rules.limit
        )));
    }
    for (idx, chapter) in cards.iter().enumerate() {
        let min = if idx == 0 && rules.first_min_duration > 0 {
            rules.first_min_duration
        } else {
            rules.stay
        };
        if chapter.to - chapter.from < min {
            return Err(BiliLiveError::Input(format!(
                "第 {} 章不足 {min} 秒",
                idx + 1
            )));
        }
    }
    Ok(cards)
}

pub fn chapters(
    video: &str,
    file: Option<&Path>,
    part: u32,
    dry_run: bool,
    replace: bool,
) -> Result<()> {
    let source = file.map(std::fs::read_to_string).transpose()?;
    let c = if dry_run {
        auth::ensure_login()?
    } else {
        auth::ensure_csrf()?
    };
    let view = get_studio_archive_view(&c, video)?;
    let arc = &view["archive"];
    let aid = positive(arc, "aid")?;
    let p = view["videos"]
        .get((part - 1) as usize)
        .ok_or_else(|| BiliLiveError::Input(format!("稿件没有 P{part}")))?;
    let cid = positive(p, "cid")?;
    let duration = positive(p, "duration")?;
    let ready =
        arc["state"].as_i64() == Some(0) && arc["chapter"]["can_edit"].as_bool() != Some(false);
    let state = arc["state_desc"].as_str().unwrap_or("未知状态");
    if !dry_run && !ready {
        return Err(BiliLiveError::Input(format!(
            "稿件{state}，发布成功且允许编辑后才能提交章节。{} 可用 --dry-run 预览",
            arc["chapter"]["can_edit_msg"].as_str().unwrap_or("")
        )));
    }
    let rules = creator::chapter_rules(&c, aid, cid)?;
    let text = source
        .as_deref()
        .unwrap_or_else(|| arc["desc"].as_str().unwrap_or_default());
    let cards = parse_chapters(text, file.is_none(), duration, &rules)?;
    let (existing, permanent) = creator::existing_chapters(&c, aid, cid)?;
    // 播放器与后台对末秒可能分别向下和向上取整。
    let unchanged = existing.len() == cards.len()
        && existing.iter().zip(&cards).all(|(a, b)| {
            a.from == b.from
                && a.content == b.content
                && (a.to == b.to || (b.to == duration && a.to.abs_diff(b.to) == 1))
        });
    let title = p["title"].as_str().unwrap_or_default();
    if !is_json() {
        println!(
            "av{aid} · P{part} {title} · {state} · 已有 {} 章",
            existing.len()
        );
        for card in &cards {
            println!(
                "{:02}:{:02}:{:02}  {}",
                card.from / 3600,
                card.from / 60 % 60,
                card.from % 60,
                card.content
            );
        }
    }
    let status = if unchanged {
        "与已有章节一致，跳过"
    } else if dry_run && !existing.is_empty() {
        "已有不同的章节，替换需 --replace，预览未提交"
    } else if dry_run {
        "预览，未提交"
    } else if !existing.is_empty() && !replace {
        return Err(BiliLiveError::Input(
            "此分 P 已有章节，确认替换时请指定 --replace".into(),
        ));
    } else if confirm_action(&format!(
        "确认将 av{aid} P{part}《{title}》的章节设为以上 {} 章？",
        cards.len()
    ))? {
        creator::submit_chapters(&c, aid, cid, &cards, permanent)?;
        "章节已提交"
    } else {
        "已取消"
    };
    if is_json() {
        print_json(
            &json!({"aid":aid,"cid":cid,"part":part,"title":title,"duration":duration,"state":state,"ready":ready,"existing":existing.len(),"existing_states":existing.iter().map(|c|c.state).collect::<Vec<_>>(),"unchanged":unchanged,"dry_run":dry_run,"cards":cards,"status":status}),
        )?;
    } else {
        println!("{status} · {} 章", cards.len());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parse(s: &str, desc: bool) -> Result<Vec<Chapter>> {
        parse_chapters(
            s,
            desc,
            4000,
            &Rules {
                limit: 3,
                stay: 5,
                first_min_duration: 1,
                msg: String::new(),
            },
        )
    }
    #[test]
    fn timestamps_and_desc() {
        let cards = parse(
            "\u{feff}简介\r\n00:00 开始\r\n01:00:01 结束\n其他说明",
            true,
        )
        .unwrap();
        assert_eq!(cards[0].to, 3601);
        assert_eq!(cards[1].to, 4000);
        assert_eq!(timestamp("60:01"), Some(3601));
        assert_eq!(timestamp("01:60:01"), None);
        assert_eq!(timestamp("9223372036854775807:00"), None);
    }
    #[test]
    fn rejects_bad_chapters() {
        for s in [
            "",
            "00:00 A",
            "00:00 A\n缺少时间\n00:10 B",
            "00:00 A\n00:60 B",
            "00:01 A\n00:12 B",
            "00:00 A\n00:00 B",
            "00:00 A\n00:10 B\n00:08 C",
            "00:00 A\n00:08 B\n00:11 C",
            "00:00 A\n66:38 B",
            "00:00 A\n67:00 B",
            "00:00 A\n00:08 B\n00:20 C\n00:30 D",
            "00:00 A\n00:12 12345678901234567",
            "00:00 A\n00:12  ",
        ] {
            assert!(parse(s, false).is_err(), "{s}");
        }
    }
}
