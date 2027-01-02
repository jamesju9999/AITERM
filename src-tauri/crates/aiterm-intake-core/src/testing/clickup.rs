//! ClickUp 的 API 呼叫。只管送出去與看懂錯誤；要送什麼由 `tracker` 決定。
use super::now;
use reqwest::{Method, RequestBuilder};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

pub const API_BASE: &str = "https://api.clickup.com/api/v2";
/// token 在祕密庫的名稱。
pub const TOKEN_ID: &str = "clickup_token";

#[derive(Debug, Clone, PartialEq)]
pub enum ApiError {
    /// 401：token 失效，或這個 token 看不到那個 List。
    Auth(String),
    NotFound,
    /// 內容被拒絕，重送也一樣。
    Rejected(String),
    /// 暫時的問題。`sent`＝可能已經送到，只是沒收到回應。
    Later { msg: String, sent: bool },
    /// 超過次數限制，到這個時間再送。
    Limited(i64),
    /// 這一輪送夠多了，下一輪再繼續。
    Paced,
}

impl ApiError {
    pub fn text(&self) -> String {
        match self {
            Self::Auth(m) => format!("ClickUp 不接受這組 token，或它看不到這個 List（{m}）"),
            Self::NotFound => "ClickUp 上找不到".into(),
            Self::Rejected(m) => format!("ClickUp 不接受：{m}"),
            Self::Later { msg, .. } => format!("連不到 ClickUp：{msg}"),
            Self::Limited(_) | Self::Paced => "ClickUp 的次數用完了，請一分鐘後再試".into(),
        }
    }
}

pub type ApiResult<T> = Result<T, ApiError>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Status {
    #[serde(rename(deserialize = "status"))]
    pub name: String,
    /// open｜custom｜done｜closed
    #[serde(rename = "type", default)]
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct List {
    pub id: String,
    pub name: String,
    pub statuses: Vec<Status>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Task {
    pub id: String,
    pub url: String,
}

/// Task 現在的樣子；只取同步要用的。
#[derive(Debug, Clone, PartialEq)]
pub struct Remote {
    pub id: String,
    pub status: String,
    pub list: String,
    /// 最後更新的時間（毫秒）。
    pub updated: i64,
    /// 指派給誰。
    pub who: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    pub id: String,
    pub date: String,
    pub text: String,
}

pub struct Client {
    http: reqwest::Client,
    base: String,
    token: String,
    left: AtomicI64,
}

fn seg(v: &Value) -> String {
    v.as_str().map(str::to_string).or_else(|| v.as_i64().map(|n| n.to_string())).unwrap_or_default()
}

fn task(v: &Value) -> Option<Task> {
    let (id, url) = (seg(&v["id"]), seg(&v["url"]));
    // 編號會放進網址，畫面會打開 url：只收正常的。
    (!id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')).then(|| Task { id, url: if url.starts_with("https://") { url } else { String::new() } })
}

fn remote(v: &Value) -> Option<Remote> {
    let who = v["assignees"].as_array().into_iter().flatten().map(|a| seg(&a["username"])).filter(|n| !n.is_empty()).collect();
    let status = seg(&v["status"]["status"]);
    (!status.is_empty()).then(|| Remote { id: seg(&v["id"]), status, list: seg(&v["list"]["id"]), updated: seg(&v["date_updated"]).parse().unwrap_or(0), who })
}

/// 翻頁用的值會放進網址：只收數字。
fn digits(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())
}

impl Client {
    /// `budget`＝最多送幾個請求。
    pub fn new(base: &str, token: &str, budget: i64) -> Self {
        // 不跟著轉址：token 只給 ClickUp。
        let http = reqwest::Client::builder().timeout(Duration::from_secs(30)).redirect(reqwest::redirect::Policy::none()).build().unwrap_or_default();
        Self { http, base: base.trim_end_matches('/').into(), token: token.trim().into(), left: AtomicI64::new(budget) }
    }

    fn req(&self, m: Method, path: &str) -> RequestBuilder {
        self.http.request(m, format!("{}{path}", self.base)).header("Authorization", &self.token)
    }

    async fn send(&self, r: RequestBuilder) -> ApiResult<Value> {
        if self.left.fetch_sub(1, Ordering::Relaxed) <= 0 {
            return Err(ApiError::Paced);
        }
        let later = |e: reqwest::Error, sent: bool| ApiError::Later { msg: if e.is_timeout() { "等太久沒有回應".into() } else { e.without_url().to_string() }, sent };
        let res = r.send().await.map_err(|e| {
            let sent = !e.is_connect() && !e.is_builder();
            later(e, sent)
        })?;
        let status = res.status().as_u16();
        let reset = res.headers().get("X-RateLimit-Reset").and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<i64>().ok());
        if (200..300).contains(&status) {
            return res.json().await.map_err(|e| later(e, true));
        }
        let body: Value = res.json().await.unwrap_or_default();
        let msg = crate::integration::cut(&format!("{} {}", status, body["err"].as_str().unwrap_or("")), 200).trim().to_string();
        Err(match status {
            401 | 403 => ApiError::Auth(msg),
            404 => ApiError::NotFound,
            // 時間不合理就等一分鐘。
            429 => ApiError::Limited(reset.filter(|t| (now()..now() + 3600).contains(t)).unwrap_or(now() + 60)),
            500.. => ApiError::Later { msg, sent: true },
            _ => ApiError::Rejected(msg),
        })
    }

    /// token 是誰的。
    pub async fn user(&self) -> ApiResult<String> {
        Ok(seg(&self.send(self.req(Method::GET, "/user")).await?["user"]["username"]))
    }

    pub async fn list(&self, id: &str) -> ApiResult<List> {
        let v = self.send(self.req(Method::GET, &format!("/list/{id}"))).await?;
        let statuses = serde_json::from_value(v["statuses"].clone()).unwrap_or_default();
        Ok(List { id: id.into(), name: seg(&v["name"]), statuses })
    }

    pub async fn create(&self, list: &str, body: &Value) -> ApiResult<Task> {
        let v = self.send(self.req(Method::POST, &format!("/list/{list}/task")).json(body)).await?;
        task(&v).ok_or(ApiError::Later { msg: "看不懂 ClickUp 的回應".into(), sent: true })
    }

    /// 找剛才建立、但沒收到回應的 Task。`since` 是秒。
    pub async fn find(&self, list: &str, since: i64, mark: &str, name: &str) -> ApiResult<Option<Task>> {
        for page in 0..20 {
            let v = self.send(self.req(Method::GET, &format!("/list/{list}/task?include_closed=true&subtasks=true&page={page}&date_updated_gt={}", since * 1000))).await?;
            let tasks = v["tasks"].as_array().cloned().unwrap_or_default();
            let hit = tasks.iter().find(|t| t["name"] == name || ["description", "text_content"].iter().any(|k| t[k].as_str().is_some_and(|d| d.contains(mark))));
            if let Some(t) = hit.and_then(task) {
                return Ok(Some(t));
            }
            if tasks.is_empty() || v["last_page"] == true {
                break;
            }
        }
        Ok(None)
    }

    pub async fn task(&self, id: &str) -> ApiResult<Remote> {
        let v = self.send(self.req(Method::GET, &format!("/task/{id}"))).await?;
        remote(&v).ok_or(ApiError::Later { msg: "看不懂 ClickUp 的回應".into(), sent: false })
    }

    /// 這個時間（毫秒）之後更新過的 Task，含已完成的。第二個值＝這是最後一頁。
    pub async fn changed(&self, list: &str, since: i64, page: i64) -> ApiResult<(Vec<Remote>, bool)> {
        let v = self.send(self.req(Method::GET, &format!("/list/{list}/task?include_closed=true&subtasks=true&page={page}&date_updated_gt={since}"))).await?;
        let tasks = v["tasks"].as_array().cloned().unwrap_or_default();
        Ok((tasks.iter().filter_map(remote).collect(), tasks.is_empty() || v["last_page"] == true))
    }

    /// 留言，新的在前，一頁 25 則。`before`＝上一頁的最後一則。
    pub async fn notes(&self, id: &str, before: Option<&Note>) -> ApiResult<Vec<Note>> {
        let more = before.map(|n| format!("?start={}&start_id={}", n.date, n.id)).unwrap_or_default();
        let v = self.send(self.req(Method::GET, &format!("/task/{id}/comment{more}"))).await?;
        Ok(v["comments"].as_array().into_iter().flatten().map(|c| Note { id: seg(&c["id"]), date: seg(&c["date"]), text: seg(&c["comment_text"]) }).filter(|n| digits(&n.id) && digits(&n.date)).collect())
    }

    pub async fn update(&self, id: &str, body: &Value) -> ApiResult<()> {
        self.send(self.req(Method::PUT, &format!("/task/{id}")).json(body)).await.map(|_| ())
    }

    pub async fn comment(&self, id: &str, text: &str) -> ApiResult<()> {
        self.send(self.req(Method::POST, &format!("/task/{id}/comment")).json(&json!({"comment_text": text, "notify_all": false}))).await.map(|_| ())
    }

    pub async fn attach(&self, id: &str, name: &str, mime: &str, bytes: Vec<u8>) -> ApiResult<()> {
        let part = reqwest::multipart::Part::bytes(bytes).file_name(name.to_string()).mime_str(mime).map_err(|e| ApiError::Rejected(e.to_string()))?;
        let form = reqwest::multipart::Form::new().part("attachment", part);
        self.send(self.req(Method::POST, &format!("/task/{id}/attachment")).timeout(Duration::from_secs(120)).multipart(form)).await.map(|_| ())
    }
}
