//! Scheduled messages: sends messages queued for a future time, through the Librus API or the Synergia website for
//! accounts without Mobilne Dodatki.

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use regex::Regex;
use reqwest::StatusCode;
use serde_json::json;

use crate::store::Scheduled;
use crate::{ApiError, App, breaks, web};

static FORM_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?is)<form\b[^>]*\bid\s*=\s*["']?formWiadomosci["']?[^>]*>(.*?)</form>"#).expect("static regex"));
static INPUT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?is)<input\b[^>]*>"#).expect("static regex"));
static ATTR_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?is)\b([a-zA-Z_:][-a-zA-Z0-9_:.]*)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+))"#).expect("static regex"));

fn attr(tag: &str, wanted: &str) -> Option<String> {
    for cap in ATTR_RE.captures_iter(tag) {
        if cap[1].eq_ignore_ascii_case(wanted) {
            let raw = cap.get(2).or_else(|| cap.get(3)).or_else(|| cap.get(4)).map_or("", |m| m.as_str());
            return Some(
                raw.replace("&quot;", "\"")
                    .replace("&#39;", "'")
                    .replace("&lt;", "<")
                    .replace("&gt;", ">")
                    .replace("&amp;", "&"),
            );
        }
    }
    None
}

/// Hidden `<input>` fields inside `#formWiadomosci`, in order.
fn hidden_fields(html: &str) -> Option<Vec<(String, String)>> {
    let inner = FORM_RE.captures(html)?.get(1)?.as_str();
    let mut fields = Vec::new();
    for m in INPUT_RE.find_iter(inner) {
        let tag = m.as_str();
        if attr(tag, "type").is_some_and(|t| t.eq_ignore_ascii_case("hidden"))
            && let Some(name) = attr(tag, "name").filter(|n| !n.is_empty())
        {
            fields.push((name, attr(tag, "value").unwrap_or_default()));
        }
    }
    Some(fields)
}

/// Recipient ids from a `getRecipients` HTML fragment (`DoKogo[]` checkboxes).
fn recipient_ids(html: &str) -> Vec<String> {
    INPUT_RE
        .find_iter(html)
        .filter_map(|m| {
            let tag = m.as_str();
            let name = attr(tag, "name")?;
            (name == "DoKogo[]").then(|| attr(tag, "value")).flatten()
        })
        .collect()
}

fn api_err_code(e: ApiError) -> &'static str {
    e.1
}

async fn deliver_api(app: &App, msg: &Scheduled) -> Result<(), &'static str> {
    let body = match &msg.payload.reply_id {
        Some(reply_id) => json!({
            "subject": msg.payload.subject,
            "body": msg.payload.body,
            "originalMessageId": reply_id,
        }),
        None => json!({
            "subject": msg.payload.subject,
            "body": msg.payload.body,
            "receivers": msg.payload.receivers,
        }),
    };
    let url = format!("{}/Messages", app.api);
    let res = app
        .send(&msg.email, None, &msg.login, |tok| app.http.post(&url).bearer_auth(tok).json(&body))
        .await
        .map_err(api_err_code)?;
    match res.status() {
        s if s.is_success() => Ok(()),
        StatusCode::UNAUTHORIZED => Err("relogin"),
        s if s.is_client_error() => Err("rejected"),
        _ => Err("upstream"),
    }
}

async fn deliver_web(app: &App, msg: &Scheduled) -> Result<(), &'static str> {
    let (path, mut fields) = if let Some(reply_id) = &msg.payload.reply_id {
        let orig = reply_id.split('-').nth(1).unwrap_or(reply_id);
        let html = web::read(app, &msg.email, None, &msg.login, &format!("wiadomosci/3/5/{orig}"), false)
            .await
            .map_err(api_err_code)?;
        let fields = hidden_fields(&html).ok_or("upstream")?;
        ("wiadomosci", fields)
    } else {
        let kind = msg.payload.receivers.first().and_then(|r| r.split('/').next()).ok_or("rejected")?;
        if msg.payload.receivers.iter().any(|r| r.split('/').next() != Some(kind)) {
            return Err("one_group");
        }
        let html = web::read(app, &msg.email, None, &msg.login, "wiadomosci/2/5", false).await.map_err(api_err_code)?;
        let mut fields = hidden_fields(&html).ok_or("upstream")?;
        let req_fields = vec![
            ("typAdresata".into(), kind.into()),
            ("poprzednia".into(), "5".into()),
            ("tabZaznaczonych".into(), String::new()),
            ("czyWirtualneKlasy".into(), "false".into()),
            ("idGrupy".into(), "0".into()),
        ];
        let rec_html = web::post(app, &msg.email, None, &msg.login, "getRecipients", req_fields, false)
            .await
            .map_err(api_err_code)?;
        let listed = recipient_ids(&rec_html);
        fields.push(("adresat".into(), kind.into()));
        for r in &msg.payload.receivers {
            let id = r.split('/').nth(1).ok_or("rejected")?;
            fields.push(("DoKogo[]".into(), id.into()));
        }
        for id in listed {
            fields.push(("DoKogo_hid[]".into(), id));
        }
        ("wiadomosci/5", fields)
    };
    fields.push(("temat".into(), msg.payload.subject.clone()));
    fields.push(("tresc".into(), msg.payload.body.clone()));
    fields.push(("wyslij".into(), "Wyślij".into()));
    let ans = web::post(app, &msg.email, None, &msg.login, path, fields, true).await.map_err(api_err_code)?;
    // On the Synergia website an accepted form redirects (empty string from `web::post`); a page back means refused.
    if ans.is_empty() { Ok(()) } else { Err("rejected") }
}

/// Sends every pending scheduled message whose `send_at` has arrived.
pub async fn tick(app: &App, now: i64) {
    let due = match app.store.due_scheduled(now) {
        Ok(list) => list,
        Err(e) => {
            eprintln!("db: {e}");
            return;
        }
    };
    let mut sent_any = false;
    for msg in due {
        if !app.is_allowed(&msg.email) {
            continue;
        }
        let outcome = if msg.payload.via_web {
            deliver_web(app, &msg).await
        } else {
            deliver_api(app, &msg).await
        };
        match outcome {
            Ok(()) => {
                sent_any = true;
                if let Err(e) = app.store.complete_scheduled(msg.id) {
                    eprintln!("db: {e}");
                }
            }
            Err(code) => {
                eprintln!("schedule: send failed: {code}");
                if let Err(e) = app.store.fail_scheduled(msg.id, code) {
                    eprintln!("db: {e}");
                }
            }
        }
    }
    if sent_any && let Err(e) = app.store.purge() {
        eprintln!("db: {e}");
    }
}

/// Runs for the life of the server: wakes just after every minute turns and sends due scheduled messages.
pub async fn run(app: Arc<App>) {
    loop {
        tokio::time::sleep(Duration::from_secs(61 - breaks::unix_now().rem_euclid(60) as u64)).await;
        tick(&app, breaks::unix_now()).await;
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::Mutex;

    use axum::Router;
    use axum::extract::State;
    use axum::http::{HeaderMap, Method, Uri, header};
    use axum::response::{IntoResponse, Response};

    use super::*;
    use crate::push::Vapid;
    use crate::store::{Account, ScheduledPayload, Store, Tokens};

    #[derive(Default)]
    struct Fixture {
        api_sent: Mutex<Vec<serde_json::Value>>,
        web_sent: Mutex<Vec<(String, String)>>,
    }

    async fn mock(State(f): State<Arc<Fixture>>, method: Method, uri: Uri, headers: HeaderMap, body: axum::body::Bytes) -> Response {
        let path = uri.path();
        if path == "/Messages" && method == Method::POST {
            let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
            if v["subject"] == "bad" {
                return (StatusCode::BAD_REQUEST, axum::Json(json!({ "MessagePL": "Nie" }))).into_response();
            }
            f.api_sent.lock().unwrap().push(v);
            return axum::Json(json!({ "Message": { "Id": 42 } })).into_response();
        }
        if path == "/AutoLoginToken" {
            return axum::Json(json!({ "Token": "TOK1" })).into_response();
        }
        if path == "/loguj/token/TOK1/przenies/wiadomosci" {
            return (StatusCode::FOUND, [(header::SET_COOKIE, "DZIENNIKSID=s1; Path=/"), (header::LOCATION, "/wiadomosci")]).into_response();
        }
        let cookie = headers.get(header::COOKIE).and_then(|v| v.to_str().ok()).unwrap_or_default();
        if cookie != "DZIENNIKSID=s1" {
            return StatusCode::FORBIDDEN.into_response();
        }
        match (method, path) {
            (Method::GET, "/wiadomosci/2/5") => {
                r#"<div class="container-message"><FORM ID="formWiadomosci" METHOD="POST"><input type="hidden" name="requestkey" value="K1" /><input type="HIDDEN" name="poprzednia" value="5"></FORM></div>"#
                    .into_response()
            }
            (Method::POST, "/getRecipients") => {
                r#"<input type="checkbox" value="7" name="DoKogo[]" ><input type="checkbox" value="8" name="DoKogo[]" >"#.into_response()
            }
            (Method::POST, "/wiadomosci/5") => {
                let text = String::from_utf8_lossy(&body).into_owned();
                if text.contains("K1") && text.contains("DoKogo[]") && text.contains("DoKogo_hid[]") {
                    f.web_sent.lock().unwrap().push((path.into(), text));
                    return (StatusCode::FOUND, [(header::LOCATION, "/wiadomosci/5")]).into_response();
                }
                "<p>rejected</p>".into_response()
            }
            _ => StatusCode::NOT_FOUND.into_response(),
        }
    }

    #[tokio::test]
    async fn delivers_api_and_web_scheduled_messages() {
        let fixture = Arc::new(Fixture::default());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(axum::serve(listener, Router::new().fallback(mock).with_state(fixture.clone())).into_future());

        let app = App {
            store: Store::open(":memory:", &"ab".repeat(32)).unwrap(),
            http: reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap(),
            admins: HashSet::new(),
            allowed: HashSet::from(["a@x.pl".to_string()]),
            attempts: Default::default(),
            failed: Default::default(),
            refresh_lock: Default::default(),
            api: base.clone(),
            synergia: base,
            web: Default::default(),
            vapid: Vapid::load(&Vapid::generate().unwrap(), "a@x.pl").unwrap(),
            wake: tokio::sync::Notify::new(),
            days: Mutex::default(),
            operator: String::new(),
            build: "official",
            dummy: false,
        };
        let account = Account { login: "1u".into(), access_token: Some("tok".into()), student_name: None, state: None };
        let tokens = Tokens { access: "p".into(), refresh: "r".into(), accounts: vec![account] };
        let sid = app.store.new_session("a@x.pl", Some(&tokens)).unwrap();
        app.store.share_tokens("a@x.pl", &sid).unwrap();

        let api_msg = ScheduledPayload {
            subject: "Hej".into(),
            body: "Treść".into(),
            receivers: vec!["1".into()],
            receiver_names: vec!["Anna Nowak".into()],
            reply_id: None,
            via_web: false,
        };
        let bad_msg = ScheduledPayload { subject: "bad".into(), ..api_msg.clone() };
        let web_msg = ScheduledPayload {
            subject: "Web".into(),
            body: "Przez stronę".into(),
            receivers: vec!["nauczyciel/7".into()],
            receiver_names: vec!["Anna Nowak".into()],
            reply_id: None,
            via_web: true,
        };

        app.store.add_scheduled("a@x.pl", "1u", 1000, &api_msg).unwrap();
        let bad_id = app.store.add_scheduled("a@x.pl", "1u", 1000, &bad_msg).unwrap().unwrap();
        app.store.add_scheduled("a@x.pl", "1u", 1000, &web_msg).unwrap();
        app.store.add_scheduled("a@x.pl", "1u", 2000, &api_msg).unwrap();

        tick(&app, 1000).await;

        assert_eq!(fixture.api_sent.lock().unwrap().len(), 1);
        assert_eq!(fixture.api_sent.lock().unwrap()[0]["subject"], "Hej");
        assert_eq!(fixture.web_sent.lock().unwrap().len(), 1);
        let left = app.store.scheduled("a@x.pl", "1u").unwrap();
        assert_eq!(left.len(), 2, "only the failed one and the future one remain");
        assert_eq!(left.iter().find(|m| m.id == bad_id).unwrap().error, "rejected");

        // Sending the last pending message drops the shared server copy of tokens (no devices).
        tick(&app, 2000).await;
        assert_eq!(fixture.api_sent.lock().unwrap().len(), 2);
        assert!(app.store.tokens("a@x.pl", None).is_none());
    }
}
