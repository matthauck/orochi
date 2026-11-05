//! Tiny axum mock of the GitHub API for tests.
#![allow(dead_code)]

use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, Response, StatusCode};
use axum::Router;

#[derive(Clone)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
    pub query_has: Option<String>,
    pub etag: Option<String>,
}

impl Reply {
    pub fn json(body: &str) -> Self {
        Self {
            status: 200,
            headers: vec![
                ("x-ratelimit-limit".into(), "5000".into()),
                ("x-ratelimit-remaining".into(), "4990".into()),
                ("x-ratelimit-reset".into(), "1793700000".into()),
            ],
            body: body.to_string(),
            query_has: None,
            etag: None,
        }
    }
    pub fn status(mut self, s: u16) -> Self {
        self.status = s;
        self
    }
    pub fn header(mut self, k: &str, v: &str) -> Self {
        self.headers.push((k.into(), v.into()));
        self
    }
    pub fn when_query(mut self, q: &str) -> Self {
        self.query_has = Some(q.into());
        self
    }
    pub fn etag(mut self, e: &str) -> Self {
        self.etag = Some(e.into());
        self
    }
}

#[derive(Debug, Clone)]
pub struct Hit {
    pub method: String,
    pub path: String,
    pub query: String,
    pub body: String,
    pub auth: Option<String>,
    pub if_none_match: Option<String>,
}

#[derive(Default)]
struct Inner {
    routes: Vec<(String, String, Reply)>, // method, path, reply
    hits: Vec<Hit>,
}

pub struct Mock {
    inner: Mutex<Inner>,
    pub base: String,
}

impl Mock {
    pub async fn start() -> Arc<Mock> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let mock = Arc::new(Mock {
            inner: Mutex::new(Inner::default()),
            base,
        });
        let app = Router::new().fallback(handle).with_state(mock.clone());
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        mock
    }

    pub fn on(&self, method: &str, path: &str, reply: Reply) {
        let mut i = self.inner.lock().unwrap();
        // Replace an identical (method, path, query filter) route.
        i.routes
            .retain(|(m, p, r)| !(m == method && p == path && r.query_has == reply.query_has));
        i.routes.push((method.into(), path.into(), reply));
    }

    pub fn hits(&self) -> Vec<Hit> {
        self.inner.lock().unwrap().hits.clone()
    }

    pub fn count(&self, method: &str, path: &str) -> usize {
        self.hits()
            .iter()
            .filter(|h| h.method == method && h.path == path)
            .count()
    }
}

async fn handle(State(m): State<Arc<Mock>>, req: Request<Body>) -> Response<Body> {
    let (parts, body) = req.into_parts();
    let bytes = axum::body::to_bytes(body, 1 << 20)
        .await
        .unwrap_or_default();
    let query = parts.uri.query().unwrap_or("").to_string();
    let hit = Hit {
        method: parts.method.to_string(),
        path: parts.uri.path().to_string(),
        query: query.clone(),
        body: String::from_utf8_lossy(&bytes).into_owned(),
        auth: parts
            .headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string),
        if_none_match: parts
            .headers
            .get("if-none-match")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string),
    };
    let reply = {
        let mut i = m.inner.lock().unwrap();
        i.hits.push(hit.clone());
        let mut matching: Vec<&Reply> = i
            .routes
            .iter()
            .filter(|(me, p, _)| *me == hit.method && *p == hit.path)
            .map(|(_, _, r)| r)
            .collect();
        // Prefer filtered replies whose query matches, else the unfiltered one.
        matching.sort_by_key(|r| r.query_has.is_none());
        matching
            .into_iter()
            .find(|r| {
                r.query_has
                    .as_ref()
                    .map_or(true, |q| query.contains(q.as_str()))
            })
            .cloned()
    };
    let Some(reply) = reply else {
        return Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Body::from(r#"{"message":"Not Found"}"#))
            .unwrap();
    };
    let mut b = Response::builder();
    if let (Some(etag), Some(inm)) = (&reply.etag, &hit.if_none_match) {
        if etag == inm {
            b = b.status(304).header("etag", etag.as_str());
            for (k, v) in &reply.headers {
                b = b.header(k.as_str(), v.as_str());
            }
            return b.body(Body::empty()).unwrap();
        }
    }
    b = b
        .status(reply.status)
        .header("content-type", "application/json");
    if let Some(e) = &reply.etag {
        b = b.header("etag", e.as_str());
    }
    for (k, v) in &reply.headers {
        b = b.header(k.as_str(), v.replace("{BASE}", &m.base));
    }
    b.body(Body::from(reply.body.replace("{BASE}", &m.base)))
        .unwrap()
}
