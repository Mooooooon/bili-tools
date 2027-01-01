//! 创作中心普通合集与进度条章节。
use super::client::{self, DEFAULT_USER_AGENT};
use crate::auth::cookies::Cookies;
use crate::error::{BiliLiveError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fmt;

fn send(c: &Cookies, request: minreq::Request, context: &str) -> Result<Value> {
    let response = request
        .with_header("User-Agent", DEFAULT_USER_AGENT)
        .with_header("Referer", "https://member.bilibili.com/")
        .with_header("Cookie", c.cookie_header())
        .send()?;
    let mut body: Value = client::parse_json_response(&response, context)?;
    if body["code"].as_i64() != Some(0) {
        return Err(BiliLiveError::Api(format!(
            "{context} ({}): {}",
            body["code"],
            body["message"].as_str().unwrap_or("未知错误")
        )));
    }
    Ok(body["data"].take())
}

fn get(c: &Cookies, path: &str, context: &str) -> Result<Value> {
    send(
        c,
        client::get(format!("{}{path}", client::member_api_base_url())),
        context,
    )
}

pub fn positive(value: &Value, key: &str) -> Result<i64> {
    value[key]
        .as_i64()
        .filter(|i| *i > 0)
        .ok_or_else(|| BiliLiveError::Parse(format!("创作中心缺少有效 {key}")))
}

#[derive(Debug, Serialize, Clone)]
pub struct Section {
    pub season_id: i64,
    pub season: String,
    pub section_id: i64,
    pub section: String,
}

impl fmt::Display for Section {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} ({}) → {} ({})",
            self.season, self.season_id, self.section, self.section_id
        )
    }
}

fn parse_sections(item: &Value) -> Result<Vec<Section>> {
    let season = &item["season"];
    if season["is_pay"].as_i64().unwrap_or_default() != 0 {
        return Ok(vec![]);
    }
    let season_id = positive(season, "id")?;
    let mut out = Vec::new();
    if let Some(rows) = item["sections"]["sections"].as_array() {
        for section in rows {
            if section["seasonId"]
                .as_i64()
                .is_some_and(|id| id != season_id)
            {
                return Err(BiliLiveError::Parse("合集与分组 ID 不匹配".into()));
            }
            out.push(Section {
                season_id,
                season: season["title"].as_str().unwrap_or_default().into(),
                section_id: positive(section, "id")?,
                section: section["title"].as_str().unwrap_or_default().into(),
            });
        }
    }
    Ok(out)
}

pub fn sections(c: &Cookies) -> Result<Vec<Section>> {
    let mut out = Vec::new();
    for page in 1.. {
        let data = get(
            c,
            &format!("/x2/creative/web/seasons?pn={page}&ps=30&order=desc&sort=mtime&filter=1"),
            "查询合集失败",
        )?;
        let total = data["total"]
            .as_u64()
            .ok_or_else(|| BiliLiveError::Parse("缺少合集总数".into()))?;
        if total == 0 {
            break;
        }
        let rows = data["seasons"]
            .as_array()
            .filter(|a| !a.is_empty())
            .ok_or_else(|| BiliLiveError::Parse("缺少合集列表".into()))?;
        for row in rows {
            out.extend(parse_sections(row)?);
        }
        if page * 30 >= total {
            break;
        }
    }
    Ok(out)
}

fn matches(name: &str, id: i64, input: &str) -> bool {
    let input = input.trim();
    !input.is_empty() && (input == name || input == id.to_string())
}

pub fn resolve_section(c: &Cookies, season: &str, section: Option<&str>) -> Result<Section> {
    let candidates: Vec<_> = sections(c)?
        .into_iter()
        .filter(|s| {
            matches(&s.season, s.season_id, season)
                && section.is_none_or(|v| matches(&s.section, s.section_id, v))
        })
        .collect();
    if candidates.len() != 1 {
        return Err(BiliLiveError::Input(format!(
            "匹配到 {} 个普通合集分组，请用 video studio seasons 查看并指定唯一的 --season 和 --section ID",
            candidates.len()
        )));
    }
    Ok(candidates.into_iter().next().unwrap())
}

pub fn already_joined(c: &Cookies, aid: i64, dest: &Section) -> Result<()> {
    let current = get(
        c,
        &format!("/x2/creative/web/season/aid?id={aid}"),
        "查询稿件所属合集失败",
    )?;
    let id = positive(&current, "id")?;
    if id != dest.season_id {
        return Err(BiliLiveError::Input(format!(
            "稿件已在其他合集（{id}），不自动移动"
        )));
    }
    let detail = get(
        c,
        &format!("/x2/creative/web/season?id={id}"),
        "查询已加入的分组失败",
    )?;
    let groups = parse_sections(&detail)?;
    if groups.len() == 1 && groups[0].section_id == dest.section_id {
        return Ok(());
    }
    Err(BiliLiveError::Input(
        "稿件已在该合集，无法确认所在分组，不重复添加。请在创作中心核对".into(),
    ))
}

pub fn add_episode(c: &Cookies, dest: &Section, aid: i64, cid: i64, title: &str) -> Result<()> {
    if aid <= 0 || cid <= 0 || title.trim().is_empty() {
        return Err(BiliLiveError::Input("缺少稿件 ID、首 P CID 或标题".into()));
    }
    let payload = json!({"sectionId":dest.section_id, "episodes":[{"title":title,"aid":aid,"cid":cid,"charging_pay":0}],"csrf":c.bili_jct});
    let url = format!(
        "{}/x2/creative/web/season/section/episodes/add?csrf={}",
        client::member_api_base_url(),
        c.bili_jct
    );
    send(
        c,
        client::post(url)
            .with_header("Content-Type", "application/json; charset=UTF-8")
            .with_body(serde_json::to_vec(&payload)?),
        "加入合集失败",
    )?;
    Ok(())
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct Chapter {
    pub from: i64,
    pub to: i64,
    pub content: String,
    /// 创作中心返回的原始状态，仅用于核对，不随新章节提交。
    #[serde(default, skip_serializing)]
    pub state: Option<i64>,
}

#[derive(Deserialize, Debug)]
pub struct Rules {
    pub limit: usize,
    pub stay: i64,
    pub first_min_duration: i64,
    #[serde(default)]
    pub msg: String,
}

pub fn chapter_rules(c: &Cookies, aid: i64, cid: i64) -> Result<Rules> {
    let mut data = get(
        c,
        &format!("/x/web/viewpoint/rule?aid={aid}&cid={cid}"),
        "查询章节规则失败",
    )?;
    Ok(serde_json::from_value(data["chapters"].take())?)
}

pub fn existing_chapters(c: &Cookies, aid: i64, cid: i64) -> Result<(Vec<Chapter>, bool)> {
    let data = get(
        c,
        &format!("/x/web/allcards?aid={aid}&cid={cid}"),
        "查询原章节失败",
    )?;
    if data.is_null() || data.get("catalog") == Some(&Value::Null) {
        return Ok((vec![], false));
    }
    let catalog = data["catalog"]
        .as_array()
        .ok_or_else(|| BiliLiveError::Parse("无法识别现有卡片列表".into()))?;
    let mut result = (vec![], false);
    for group in catalog {
        match group["type"]
            .as_u64()
            .ok_or_else(|| BiliLiveError::Parse("缺少卡片类型".into()))?
        {
            0 if group["cards"].as_array().is_some_and(|v| !v.is_empty()) => {
                return Err(BiliLiveError::Input(
                    "该分 P 已配置高能看点，请先在创作中心核对".into(),
                ));
            }
            2 => {
                result = (
                    serde_json::from_value(group["cards"].clone())?,
                    group["permanent"].as_bool().unwrap_or(false),
                )
            }
            _ => {}
        }
    }
    Ok(result)
}

pub fn submit_chapters(
    c: &Cookies,
    aid: i64,
    cid: i64,
    cards: &[Chapter],
    permanent: bool,
) -> Result<()> {
    let body = serde_urlencoded::to_string([
        ("aid", aid.to_string()),
        ("cid", cid.to_string()),
        ("type", "2".into()),
        ("cards", serde_json::to_string(cards)?),
        ("permanent", permanent.to_string()),
        ("csrf", c.bili_jct.clone()),
    ])
    .map_err(|e| BiliLiveError::Parse(e.to_string()))?;
    let url = format!("{}/x/web/card/submit", client::member_api_base_url());
    send(
        c,
        client::post(url)
            .with_header("Content-Type", "application/x-www-form-urlencoded")
            .with_body(body),
        "提交章节失败",
    )?;
    Ok(())
}
