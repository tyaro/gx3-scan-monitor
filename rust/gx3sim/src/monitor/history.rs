//! Read-only, generation-local observations sampled by the scan owner at END.
use super::{error, Circuits, Host, Message, Point, View};
use axum::extract::{Path, RawQuery, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use gx3sim_engine::scan_boundary::DeviceRange;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use tokio::sync::oneshot;

type Words = Option<[u16; 2]>;
const SAMPLE_BYTES: usize = 16 * 1024 * 1024;
const MAX_ENDS: usize = 256;

#[derive(Serialize)]
struct Sample {
    cursor: u64,
    end: usize,
    virtual_time_ns: u64,
    #[serde(skip)]
    words: Box<[Words]>,
}

pub(super) struct History {
    extra: Vec<Point>,
    sheets: BTreeMap<String, Vec<usize>>,
    samples: VecDeque<Sample>,
    capacity: usize,
}

impl History {
    pub fn new(pinned: &[Point], circuits: &Circuits, ranges: &mut Vec<DeviceRange>) -> Self {
        let mut names: BTreeMap<_, _> = pinned
            .iter()
            .enumerate()
            .map(|(i, p)| (p.name.clone(), i))
            .collect();
        let mut extra = Vec::new();
        let mut sheets = BTreeMap::new();
        for (sheet, drawing) in &circuits.sheets {
            let mut indices = BTreeSet::new();
            for name in drawing["devices"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .take(super::circuits::SHEET_WATCH_LIMIT)
            {
                let Ok(p) = Point::parse(name) else { continue };
                let next = names.len();
                let index = *names.entry(p.name.clone()).or_insert_with(|| {
                    ranges.push(p.range.clone());
                    extra.push(p);
                    next
                });
                if index >= pinned.len() {
                    indices.insert(index);
                }
            }
            sheets.insert(sheet.clone(), indices.into_iter().collect());
        }
        let size = std::mem::size_of::<Sample>() + ranges.len() * std::mem::size_of::<Words>();
        let capacity = MAX_ENDS.min(SAMPLE_BYTES / size);
        Self {
            extra,
            sheets,
            samples: VecDeque::new(),
            capacity,
        }
    }

    pub fn clear(&mut self) {
        self.samples.clear();
    }

    pub fn push(
        &mut self,
        cursor: u64,
        end: usize,
        virtual_time_ns: u64,
        values: &[Result<Vec<u16>, String>],
    ) {
        if self.capacity == 0 {
            return;
        }
        if self.samples.len() == self.capacity {
            self.samples.pop_front();
        }
        let words = values
            .iter()
            .map(|v| match v.as_deref() {
                Ok([a]) => Some([*a, 0]),
                Ok([a, b]) => Some([*a, *b]),
                _ => None,
            })
            .collect();
        self.samples.push_back(Sample {
            cursor,
            end,
            virtual_time_ns,
            words,
        });
    }

    pub fn read(&self, request: Request, view: &View, pinned: &[Point]) -> Result<Value, String> {
        if request.project_id.is_some() && request.project_id != view.project_id {
            return Err("選択中の原本が変わりました".into());
        }
        if request.generation.is_some_and(|g| g != view.generation) {
            return Err("実行世代が変わりました".into());
        }
        if self.capacity == 0 {
            return Err("監視点数が履歴の容量上限を超えています".into());
        }
        let Some(cursor) = request.cursor else {
            return Ok(
                json!({"project_id":view.project_id,"generation":view.generation,"capacity":self.capacity,"ends":self.samples}),
            );
        };
        let sample = self
            .samples
            .iter()
            .find(|s| s.cursor == cursor)
            .ok_or_else(|| {
                if self.samples.front().is_some_and(|s| cursor < s.cursor) {
                    "指定したENDは履歴の保持範囲を過ぎました"
                } else {
                    "指定したENDはまだ確定していません"
                }
            })?;
        let extra = match &request.sheet_id {
            Some(id) => self
                .sheets
                .get(id)
                .ok_or("選択したシートを取得できません")?
                .as_slice(),
            None => &[],
        };
        let points: Vec<_> = pinned
            .iter()
            .enumerate()
            .chain(extra.iter().map(|&i| (i, &self.extra[i - pinned.len()])))
            .map(|(i, p)| {
                let words = sample.words[i]
                    .map(|w| w[..p.range.points].to_vec())
                    .ok_or_else(|| "このENDで監視点を読み取れません".to_string());
                p.value(words)
            })
            .collect();
        Ok(
            json!({"project_id":view.project_id,"generation":view.generation,"cursor":cursor,"end":sample.end,"virtual_time_ns":sample.virtual_time_ns,"sheet_id":request.sheet_id,"points":points}),
        )
    }
}

#[derive(Default)]
pub(super) struct Request {
    cursor: Option<u64>,
    project_id: Option<u64>,
    generation: Option<u64>,
    sheet_id: Option<String>,
}

impl Request {
    fn parse(cursor: Option<u64>, query: Option<String>) -> Option<Self> {
        // Project, generation and host-generated sheet IDs use only URL-safe ASCII.
        let mut req = Self {
            cursor,
            ..Self::default()
        };
        for pair in query
            .as_deref()
            .unwrap_or("")
            .split('&')
            .filter(|p| !p.is_empty())
        {
            let (key, value) = pair.split_once('=')?;
            match key {
                "project_id" if req.project_id.is_none() => {
                    req.project_id = Some(value.parse().ok()?)
                }
                "generation" if req.generation.is_none() => {
                    req.generation = Some(value.parse().ok()?)
                }
                "sheet_id" if cursor.is_some() && req.sheet_id.is_none() => {
                    req.sheet_id = Some(value.into())
                }
                _ => return None,
            }
        }
        if cursor.is_some() && (req.project_id.is_none() || req.generation.is_none()) {
            return None;
        }
        Some(req)
    }
}

pub(super) async fn index(State(host): State<Host>, RawQuery(query): RawQuery) -> Response {
    respond(host, None, query).await
}

pub(super) async fn detail(
    State(host): State<Host>,
    Path(cursor): Path<u64>,
    RawQuery(query): RawQuery,
) -> Response {
    respond(host, Some(cursor), query).await
}

async fn respond(host: Host, cursor: Option<u64>, query: Option<String>) -> Response {
    let Some(request) = Request::parse(cursor, query) else {
        return error(
            StatusCode::BAD_REQUEST,
            "履歴の原本・世代・シートの指定が不正です",
        );
    };
    let (send, recv) = oneshot::channel();
    if host
        .commands
        .try_send(Message::History(request, send))
        .is_err()
    {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "履歴の取得要求が混み合っています",
        );
    }
    match recv.await {
        Ok(Ok(value)) => Json(value).into_response(),
        Ok(Err(reason)) => error(StatusCode::CONFLICT, &reason),
        Err(_) => error(StatusCode::SERVICE_UNAVAILABLE, "試走を終了しました"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_sheet_uses_its_committed_words_through_eviction_and_reset() {
        let pinned = vec![Point::parse("M0").unwrap()];
        let mut ranges = vec![pinned[0].range.clone()];
        let mut circuits = Circuits::default();
        circuits
            .sheets
            .insert("st".into(), json!({"devices":["M0","D1:D","D2:S"]}));
        circuits
            .sheets
            .insert("ld".into(), json!({"devices":["D2:S","X0"]}));
        let mut history = History::new(&pinned, &circuits, &mut ranges);
        // Build each result in the same order as the ranges passed to the engine.
        let values = |number: u16| {
            ranges
                .iter()
                .map(|r| {
                    Ok(match (r.area.as_str(), r.start, r.points) {
                        ("D", 1, 2) => vec![number, 0xffff],
                        ("D", 2, 1) => vec![0xffff],
                        _ => vec![0],
                    })
                })
                .collect::<Vec<_>>()
        };
        history.capacity = 2;
        let view = View::select(1, 3);
        let read = |h: &History, cursor, generation| {
            h.read(
                Request {
                    project_id: Some(1),
                    generation: Some(generation),
                    sheet_id: Some("st".into()),
                    cursor: Some(cursor),
                },
                &view,
                &pinned,
            )
        };
        history.push(0, 1, 0, &values(1));
        history.push(1, 2, 1000, &values(2));
        let past = read(&history, 0, 3).unwrap();
        let points = past["points"].as_array().unwrap();
        assert_eq!(points.len(), 3);
        assert_eq!(
            points.iter().find(|p| p["name"] == "D1:D").unwrap()["value"],
            -65535
        );
        assert_eq!(
            points.iter().find(|p| p["name"] == "D2:S").unwrap()["value"],
            -1
        );
        assert!(read(&history, 0, 2).unwrap_err().contains("世代"));
        assert!(read(&history, 2, 3).unwrap_err().contains("まだ"));
        history.push(2, 3, 2000, &values(3));
        assert!(read(&history, 0, 3).unwrap_err().contains("保持範囲"));
        history.clear();
        assert!(
            history.read(Request::default(), &view, &pinned).unwrap()["ends"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    }
}
