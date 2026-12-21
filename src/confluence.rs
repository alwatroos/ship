//! Confluence pages through `twg confluence …`, on the `[confluence]`
//! templates of the config. Reads go through `twg::run_json`, writes are
//! `.mutating()`.

use crate::config::{expand, require, Config};
use crate::model::{NewPage, Page, PageEdit, PageItem};
use crate::output::{fail, hinted, Kind, Outcome};
use crate::twg;
use anyhow::Result;
use regex::Regex;
use serde_json::{json, Value};
use std::path::Path;

/// The page id in a bare id or a `…/pages/<id>/…` URL.
pub fn parse_id(input: &str) -> Result<String> {
    let input = input.trim();
    if !input.is_empty() && input.chars().all(|c| c.is_ascii_digit()) {
        return Ok(input.to_string());
    }
    let re = Regex::new(r"/pages/(\d+)").expect("static regex");
    match re.captures(input) {
        Some(c) => Ok(c[1].to_string()),
        None => Err(hinted(
            fail(
                Kind::InvalidInput,
                format!("`{input}` is not a Confluence page id or link"),
            ),
            "pass the numeric id or a `…/wiki/spaces/KEY/pages/<id>/…` URL; find it with `ship confluence search --cql \"title ~ 'name'\"`",
        )),
    }
}

fn s(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
}

fn id_of(v: &Value) -> Option<String> {
    match v.get("id")? {
        Value::String(t) if !t.is_empty() => Some(t.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// `v:3` as 3.
fn token_version(token: &str) -> Option<u64> {
    token.rsplit(':').next()?.parse().ok()
}

fn version_of(v: &Value) -> Option<u64> {
    v.pointer("/metadata/version/number")
        .or_else(|| v.pointer("/version/number"))
        .and_then(Value::as_u64)
        .or_else(|| s(v, "snapshotToken").and_then(|t| token_version(&t)))
}

fn url_of(v: &Value) -> Option<String> {
    s(v, "url").or_else(|| s(v, "webUrl")).or_else(|| {
        v.pointer("/_links/webui")
            .and_then(Value::as_str)
            .map(str::to_string)
    })
}

/// One page from `confluence content get`.
pub fn page_from(data: &Value) -> Result<Page> {
    let page = match data {
        Value::Array(l) => l.first().cloned().unwrap_or(Value::Null),
        other => other.clone(),
    };
    let Some(id) = id_of(&page) else {
        return Err(hinted(
            fail(Kind::NotFound, "twg returned no Confluence page"),
            "find the page with `ship confluence search --cql \"title ~ 'name'\"`",
        ));
    };
    let body = page.get("body");
    Ok(Page {
        id,
        title: s(&page, "title").unwrap_or_default(),
        space: page
            .pointer("/space/key")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| s(&page, "spaceId")),
        version: version_of(&page),
        url: url_of(&page),
        parent_id: s(&page, "parentId"),
        body: body
            .and_then(|b| b.get("value").or(Some(b)))
            .and_then(Value::as_str)
            .map(str::to_string),
        body_format: body.and_then(|b| s(b, "format")),
        raw: page.clone(),
    })
}

fn item_from(v: &Value) -> Option<PageItem> {
    let content = v.get("content").unwrap_or(v);
    let space = v
        .pointer("/resultGlobalContainer/displayUrl")
        .and_then(Value::as_str)
        .and_then(|u| u.rsplit('/').next())
        .filter(|k| !k.is_empty())
        .map(str::to_string)
        .or_else(|| s(content, "spaceId"));
    Some(PageItem {
        id: id_of(content)?,
        title: s(v, "title")
            .or_else(|| s(content, "title"))
            .unwrap_or_default(),
        space,
        url: url_of(v).or_else(|| url_of(content)),
        kind: s(content, "type").unwrap_or_else(|| "page".into()),
    })
}

pub fn get(cfg: &Config, id: &str, format: Option<&str>) -> Result<Outcome> {
    let id = parse_id(id)?;
    let page = read_page(cfg, &id, format)?;
    let mut text = format!("Id: {}\nTitle: {}\n", page.id, page.title);
    if let Some(space) = &page.space {
        text.push_str(&format!("Space: {space}\n"));
    }
    if let Some(v) = page.version {
        text.push_str(&format!("Version: {v}\n"));
    }
    if let Some(u) = &page.url {
        text.push_str(&format!("URL: {u}\n"));
    }
    if let Some(b) = &page.body {
        text.push_str(&format!(
            "Body ({}):\n{b}\n",
            page.body_format.clone().unwrap_or_default()
        ));
    }
    Ok(Outcome::new(
        "ship/confluence.get@1",
        "OK",
        serde_json::to_value(&page)?,
        text,
    ))
}

fn read_page(cfg: &Config, id: &str, format: Option<&str>) -> Result<Page> {
    let mut argv = expand(
        require(&cfg.confluence.get, "confluence.get")?,
        &[("id", id)],
    )?;
    if let Some(f) = format {
        argv.extend(expand(&cfg.confluence.body_format_args, &[("format", f)])?);
    }
    page_from(&twg::run_json(argv, "read the Confluence page")?)
}

pub fn search(cfg: &Config, cql: &str, limit: usize) -> Result<Outcome> {
    let mut argv = expand(
        require(&cfg.confluence.search, "confluence.search")?,
        &[("cql", cql)],
    )?;
    argv.extend(expand(
        &cfg.confluence.search_limit_args,
        &[("limit", &limit.to_string())],
    )?);
    let data = twg::run_json(argv, "search Confluence")?;
    let (list, truncated) = twg::items(&data);
    let results: Vec<PageItem> = list.iter().filter_map(item_from).collect();
    let verdict = if results.is_empty() { "EMPTY" } else { "OK" };
    let mut text = format!("Count: {}\nTruncated: {truncated}\n", results.len());
    for r in &results {
        text.push_str(&format!(
            "  - {} [{}] {}\n",
            r.id,
            r.space.clone().unwrap_or_default(),
            r.title
        ));
    }
    Ok(Outcome::new(
        "ship/confluence.search@1",
        verdict,
        json!({"results": results, "truncated": truncated}),
        text,
    ))
}

fn written(data: &Value) -> (Option<String>, Option<String>, Option<u64>) {
    let data = match data {
        Value::Array(l) => l.first().cloned().unwrap_or(Value::Null),
        other => other.clone(),
    };
    (id_of(&data), url_of(&data), version_of(&data))
}

fn write_outcome(
    schema: &'static str,
    verdict: &str,
    data: &Value,
    fallback_id: Option<&str>,
) -> Outcome {
    let (id, url, version) = written(data);
    let id = id.or_else(|| fallback_id.map(str::to_string));
    let text = format!(
        "Id: {}\nURL: {}\nVersion: {}\n",
        id.clone().unwrap_or_default(),
        url.clone().unwrap_or_default(),
        version.map(|v| v.to_string()).unwrap_or_default()
    );
    Outcome::new(
        schema,
        verdict,
        json!({"id": id, "url": url, "version": version}),
        text,
    )
}

pub fn create(cfg: &Config, page: &NewPage) -> Result<Outcome> {
    // twg takes the space key where it asks for an id.
    let body_file = page.body_file.to_string_lossy().into_owned();
    let mut argv = expand(
        require(&cfg.confluence.create, "confluence.create")?,
        &[
            ("space_id", &page.space),
            ("title", &page.title),
            ("body_file", &body_file),
            ("format", &page.format),
        ],
    )?;
    if let Some(p) = &page.parent {
        argv.extend(expand(
            &cfg.confluence.parent_args,
            &[("parent", &parse_id(p)?)],
        )?);
    }
    let data = twg::run_json_mut(argv, "create the Confluence page")?;
    Ok(write_outcome(
        "ship/confluence.create@1",
        "CREATED",
        &data,
        None,
    ))
}

pub fn update(cfg: &Config, id: &str, edit: &PageEdit) -> Result<Outcome> {
    let id = parse_id(id)?;
    // twg wants the version the edit starts from: read it unless given.
    let version = match edit.version {
        Some(v) => v,
        None => read_page(cfg, &id, None)?.version.ok_or_else(|| {
            hinted(
                fail(
                    Kind::BadOutput,
                    format!("twg did not report the version of page {id}"),
                ),
                "pass the version you read: `ship confluence update ID … --version N`",
            )
        })?,
    };
    let body_file = edit.body_file.to_string_lossy().into_owned();
    let mut argv = expand(
        require(&cfg.confluence.update, "confluence.update")?,
        &[
            ("id", &id),
            ("title", &edit.title),
            ("body_file", &body_file),
            ("format", &edit.format),
        ],
    )?;
    argv.extend(expand(
        &cfg.confluence.version_args,
        &[("version", &version.to_string())],
    )?);
    let data = twg::run_json_mut(argv, "update the Confluence page")?;
    Ok(write_outcome(
        "ship/confluence.update@1",
        "UPDATED",
        &data,
        Some(&id),
    ))
}

/// Add a footer comment to a page.
pub fn comment(cfg: &Config, id: &str, body_file: &Path, format: &str) -> Result<Outcome> {
    let id = parse_id(id)?;
    let body_file = body_file.to_string_lossy().into_owned();
    let argv = expand(
        require(&cfg.confluence.comment, "confluence.comment")?,
        &[("id", &id), ("body_file", &body_file), ("format", format)],
    )?;
    let data = twg::run_json_mut(argv, "comment on the Confluence page")?;
    let (comment, url, _) = written(&data);
    let text = format!(
        "Page: {id}\nComment: {}\nURL: {}\n",
        comment.clone().unwrap_or_default(),
        url.clone().unwrap_or_default()
    );
    Ok(Outcome::new(
        "ship/confluence.comment@1",
        "POSTED",
        json!({"page": id, "id": comment, "url": url}),
        text,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(name: &str) -> Value {
        let path = format!(
            "{}/tests/fixtures/twg/confluence/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        let raw = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        twg::unwrap_envelope(raw).unwrap()
    }

    #[test]
    fn ids_come_from_urls_and_bare_ids() {
        assert_eq!(parse_id("1001").unwrap(), "1001");
        assert_eq!(
            parse_id("https://team.atlassian.net/wiki/spaces/ENG/pages/1001/Title").unwrap(),
            "1001"
        );
        assert!(parse_id("Title").is_err());
    }

    #[test]
    fn page_maps_from_the_live_shape() {
        let page = page_from(&data("get.json")).unwrap();
        assert_eq!(page.id, "1001");
        assert_eq!(page.title, "Example title");
        assert_eq!(page.version, Some(2));
        assert_eq!(page.body.as_deref(), Some("Example body"));
        assert_eq!(page.body_format.as_deref(), Some("markdown"));
        assert_eq!(page.space.as_deref(), Some("2001"));
        assert!(page.raw.get("snapshotToken").is_some());
    }

    #[test]
    fn search_results_map() {
        let (list, _) = twg::items(&data("search.json"));
        let items: Vec<PageItem> = list.iter().filter_map(item_from).collect();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].id, "1001");
        assert_eq!(items[0].space.as_deref(), Some("ENG"));
        assert_eq!(items[0].kind, "page");
    }
}
