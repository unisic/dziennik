//! The blog the admins write in the app: posts in Markdown, a poll under a post, reactions and comments. Whatever a
//! person gives is signed with their name from Librus; the admins see it with the names (`admin_list`) and get a
//! notification. Everyone else sees counts, their own answers, and the comments without names.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::push::{self, Subscription};
use crate::store::{COMMENT_MAX_BYTES, Post, REACTIONS};
use crate::{ApiError, App, RELOGIN, Shared, db_err, sid, watch};

const NO_POST: ApiError = ApiError(StatusCode::NOT_FOUND, "no_post");
const BAD: ApiError = ApiError(StatusCode::BAD_REQUEST, "bad_request");
const BLOG_FULL: ApiError = ApiError(StatusCode::CONFLICT, "blog_full");
const TOO_MANY: ApiError = ApiError(StatusCode::CONFLICT, "too_many_comments");
/// The kind of notification a device can turn off (`watch::GROUPS`).
pub const GROUP: &str = "opinie";

/// The name in Synergia's `Me`: who signed in to the account (`Account`, a parent or a student), else the student
/// (`User`). Fields as szkolny-android reads them (LibrusApiMe.kt), not seen on a live account yet.
fn signature(me: &Value) -> Option<String> {
    let full = |o: &Value| {
        let name = format!("{} {}", o["FirstName"].as_str().unwrap_or(""), o["LastName"].as_str().unwrap_or(""));
        Some(name.trim().to_string()).filter(|n| !n.is_empty())
    };
    full(&me["Me"]["Account"]).or_else(|| full(&me["Me"]["User"]))
}

// shortcut: the first account signs for the person; an e-mail with a parent's and a student's account may sign with
// the other one's name. Let the person pick the account when that comes up.
async fn signer(app: &App, email: &str, sid: Option<&str>) -> Result<String, ApiError> {
    if let Some(name) = app.dummy(email) {
        return Ok(name);
    }
    let t = app.store.tokens(email, sid).ok_or(RELOGIN)?;
    let login = &t.accounts.first().ok_or(ApiError(StatusCode::NOT_FOUND, "no_account"))?.login;
    let res = app.send(email, sid, login, |token| app.http.get(format!("{}/Me", app.api)).bearer_auth(token)).await?;
    if !res.status().is_success() {
        eprintln!("blog: Me answered {}", res.status());
        return Err(ApiError(StatusCode::BAD_GATEWAY, "upstream"));
    }
    let me: Value = res.json().await.map_err(|_| ApiError(StatusCode::BAD_GATEWAY, "upstream"))?;
    signature(&me).ok_or(ApiError(StatusCode::BAD_GATEWAY, "no_name"))
}

fn short(s: &str) -> String {
    match s.char_indices().nth(99) {
        Some((end, _)) => format!("{}…", s[..end].trim_end()),
        None => s.to_string(),
    }
}

/// Tells the admins' devices that want it what someone gave under a post. What an admin gives goes untold.
fn tell_admins(app: &Arc<App>, email: &str, post: &Post, what: String) {
    if app.admins.contains(email) {
        return;
    }
    let message = json!({ "title": post.title, "body": what, "url": format!("/#/cms/{}", post.id), "tag": format!("opinie-{}", post.id) });
    let app = app.clone();
    // shortcut: one message per answer, no throttle; the people are the access list. Batch per post if it gets noisy.
    tokio::spawn(async move {
        let mut devices = Vec::new();
        for admin in &app.admins {
            match app.store.devices(admin) {
                Ok(d) => devices.extend(d),
                Err(e) => eprintln!("db: {e}"),
            }
        }
        let to: Vec<&Subscription> = devices.iter().filter(|d| watch::wants(&d.off, GROUP)).collect();
        watch::notify(&app, &to, &message, push::TTL).await;
    });
}

/// What a reader sees: the posts, how many gave each answer, their own answers, and the comments: whose is whose only
/// for an admin, for the others which are their own and which an admin's.
pub async fn list(State(app): Shared, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    let email = app.user(&headers)?;
    let admin = app.admins.contains(&email);
    let tally = app.store.tally().map_err(db_err)?;
    let mine = app.store.answers(Some(&email)).map_err(db_err)?;
    let comments = app.store.comments().map_err(db_err)?;
    let posts: Vec<Value> = app
        .store
        .posts()
        .map_err(db_err)?
        .into_iter()
        .map(|p| {
            let count = |kind: &str, value: &str| tally.iter().find(|t| t.0 == p.id && t.1 == kind && t.2 == value).map_or(0, |t| t.3);
            let own = |kind: &str| mine.iter().find(|a| a.post == p.id && a.kind == kind).map(|a| a.value.clone());
            let mut v = json!(p);
            v["votes"] = json!((0..p.options.len()).map(|i| count("vote", &i.to_string())).collect::<Vec<_>>());
            v["reactions"] = REACTIONS.iter().map(|r| (r.to_string(), json!(count("reaction", r)))).collect();
            v["vote"] = json!(own("vote").and_then(|i| i.parse::<usize>().ok()));
            v["reaction"] = json!(own("reaction"));
            v["comments"] = comments
                .iter()
                .filter(|c| c.post == p.id)
                .map(|c| {
                    let mut x = json!({ "id": c.id, "body": c.body, "at": c.at, "own": c.email == email, "admin": app.admins.contains(&c.email) });
                    if admin {
                        x["name"] = json!(c.name);
                    }
                    x
                })
                .collect();
            v
        })
        .collect();
    Ok(Json(json!({ "posts": posts })))
}

/// The admins' view: the posts with every answer and comment, signed.
pub async fn admin_list(State(app): Shared, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    app.admin(&headers)?;
    let answers = app.store.answers(None).map_err(db_err)?;
    let comments = app.store.comments().map_err(db_err)?;
    let posts: Vec<Value> = app
        .store
        .posts()
        .map_err(db_err)?
        .into_iter()
        .map(|p| {
            let mut v = json!(p);
            v["answers"] = answers
                .iter()
                .filter(|a| a.post == p.id)
                .map(|a| json!({ "kind": a.kind, "value": a.value, "name": a.name, "at": a.at }))
                .collect();
            v["comments"] = comments
                .iter()
                .filter(|c| c.post == p.id)
                .map(|c| json!({ "id": c.id, "name": c.name, "body": c.body, "at": c.at }))
                .collect();
            v
        })
        .collect();
    Ok(Json(json!({ "posts": posts })))
}

pub async fn add(State(app): Shared, headers: HeaderMap, Json(p): Json<Post>) -> Result<Json<Value>, ApiError> {
    app.admin(&headers)?;
    if !p.fits() {
        return Err(BAD);
    }
    let id = app.store.add_post(&p).map_err(db_err)?.ok_or(BLOG_FULL)?;
    Ok(Json(json!({ "id": id })))
}

pub async fn edit(State(app): Shared, headers: HeaderMap, Path(id): Path<i64>, Json(p): Json<Post>) -> Result<StatusCode, ApiError> {
    app.admin(&headers)?;
    if !p.fits() {
        return Err(BAD);
    }
    if !app.store.edit_post(id, &p).map_err(db_err)? {
        return Err(NO_POST);
    }
    Ok(StatusCode::NO_CONTENT)
}

pub async fn remove(State(app): Shared, headers: HeaderMap, Path(id): Path<i64>) -> Result<StatusCode, ApiError> {
    app.admin(&headers)?;
    if !app.store.delete_post(id).map_err(db_err)? {
        return Err(NO_POST);
    }
    Ok(StatusCode::NO_CONTENT)
}

/// A vote (`kind` "vote", `value` the option's index) or a reaction ("reaction", one of `REACTIONS`); a null `value`
/// takes it back.
#[derive(Deserialize)]
pub struct AnswerBody {
    kind: String,
    #[serde(default)]
    value: Option<Value>,
}

pub async fn answer(State(app): Shared, headers: HeaderMap, Path(id): Path<i64>, Json(b): Json<AnswerBody>) -> Result<StatusCode, ApiError> {
    let email = app.user(&headers)?;
    let post = app.store.post(id).map_err(db_err)?.ok_or(NO_POST)?;
    let (value, said) = match (b.kind.as_str(), b.value) {
        ("vote" | "reaction", None) => (None, String::new()),
        ("vote", Some(v)) => {
            let i = v.as_u64().filter(|&i| (i as usize) < post.options.len()).ok_or(BAD)?;
            (Some(i.to_string()), format!("głos: {}", post.options[i as usize]))
        }
        ("reaction", Some(Value::String(r))) if REACTIONS.contains(&r.as_str()) => {
            let said = if r == "up" { "podoba mi się" } else { "nie podoba mi się" };
            (Some(r), said.to_string())
        }
        _ => return Err(BAD),
    };
    let name = match value {
        Some(_) => signer(&app, &email, sid(&headers)).await?,
        None => String::new(),
    };
    app.store.answer(id, &email, &b.kind, value.as_deref(), &name).map_err(db_err)?;
    if value.is_some() {
        tell_admins(&app, &email, &post, format!("{name}, {said}"));
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct CommentBody {
    body: String,
}

pub async fn comment(State(app): Shared, headers: HeaderMap, Path(id): Path<i64>, Json(b): Json<CommentBody>) -> Result<Json<Value>, ApiError> {
    let email = app.user(&headers)?;
    let body = b.body.trim();
    if body.is_empty() || body.len() > COMMENT_MAX_BYTES {
        return Err(BAD);
    }
    let post = app.store.post(id).map_err(db_err)?.ok_or(NO_POST)?;
    let name = signer(&app, &email, sid(&headers)).await?;
    let comment = app.store.add_comment(id, &email, &name, body).map_err(db_err)?.ok_or(TOO_MANY)?;
    tell_admins(&app, &email, &post, format!("{name}: {}", short(body)));
    Ok(Json(json!({ "id": comment })))
}

/// Deletes a comment: one's own, or any for an admin.
pub async fn uncomment(State(app): Shared, headers: HeaderMap, Path((id, comment)): Path<(i64, i64)>) -> Result<StatusCode, ApiError> {
    let email = app.user(&headers)?;
    let author = (!app.admins.contains(&email)).then_some(email.as_str());
    if !app.store.delete_comment(id, comment, author).map_err(db_err)? {
        return Err(ApiError(StatusCode::NOT_FOUND, "no_comment"));
    }
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::Mutex;

    use axum::Router;
    use axum::routing::get;
    use reqwest::Method;

    use super::*;
    use crate::push::Vapid;
    use crate::store::{Account, Store, Tokens};

    #[test]
    fn signature_and_short_text() {
        let me = |account: Value| json!({ "Me": { "Account": account, "User": { "FirstName": "Jan", "LastName": "Nowak" } } });
        assert_eq!(signature(&me(json!({ "FirstName": "Anna", "LastName": "Nowak" }))).as_deref(), Some("Anna Nowak"));
        assert_eq!(signature(&me(json!({ "Login": "1u", "FirstName": " " }))).as_deref(), Some("Jan Nowak"));
        assert_eq!(signature(&json!({ "Me": { "Account": { "Login": "1u" } } })), None);
        assert_eq!(short("Krótko"), "Krótko");
        assert_eq!(short(&"ą".repeat(150)), format!("{}…", "ą".repeat(99)));
    }

    /// The routes on the real router, with a Synergia that says who signed in by the token.
    #[tokio::test]
    async fn people_answer_and_the_admins_see_who() {
        let synergia = Router::new().route(
            "/Me",
            get(|h: HeaderMap| async move {
                let anna = h.get("authorization").is_some_and(|v| v == "Bearer tok-user");
                let (first, last) = if anna { ("Anna", "Nowak") } else { ("Adam", "Admin") };
                Json(json!({ "Me": { "Account": { "FirstName": first, "LastName": last } } }))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(axum::serve(listener, synergia).into_future());
        let app = Arc::new(App {
            store: Store::open(":memory:", &"ab".repeat(32)).unwrap(),
            http: reqwest::Client::new(),
            admins: HashSet::from(["admin@x.pl".to_string()]),
            allowed: HashSet::from(["user@x.pl".to_string()]),
            attempts: Mutex::default(),
            failed: Mutex::default(),
            refresh_lock: tokio::sync::Mutex::default(),
            api: api.clone(),
            synergia: api,
            web: Mutex::default(),
            vapid: Vapid::load(&Vapid::generate().unwrap(), "admin@x.pl").unwrap(),
            wake: tokio::sync::Notify::new(),
            days: Mutex::default(),
            operator: String::new(),
            build: "modified",
            dummy: true,
        });
        let sid = |email: &str, token: &str| {
            let account = Account { login: "1u".into(), access_token: Some(token.into()), student_name: Some("Jan Nowak".into()), state: None };
            app.store.new_session(email, Some(&Tokens { access: "p".into(), refresh: "r".into(), accounts: vec![account] })).unwrap()
        };
        let (admin, user) = (sid("admin@x.pl", "tok-admin"), sid("user@x.pl", "tok-user"));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(axum::serve(listener, crate::router(app.clone(), "/nonexistent")).into_future());
        let http = reqwest::Client::new();
        let ask = async |method: Method, path: &str, sid: &str, body: Option<Value>| {
            let mut req = http.request(method, format!("{base}{path}")).header("cookie", format!("sid={sid}"));
            if let Some(body) = body {
                req = req.json(&body);
            }
            let res = req.send().await.unwrap();
            (res.status().as_u16(), res.json::<Value>().await.unwrap_or(Value::Null))
        };
        let post = json!({ "title": "Kalkulator frekwencji", "body": "**Chcecie?**", "question": "Chcesz go?", "options": ["Tak", "Nie"] });

        assert_eq!(ask(Method::GET, "/api/blog", "0000", None).await.0, 401);
        // The blog is written by the admins, who alone see who answered.
        assert_eq!(ask(Method::POST, "/api/admin/blog", &user, Some(post.clone())).await.0, 403);
        assert_eq!(ask(Method::GET, "/api/admin/blog", &user, None).await.0, 403);
        let one_option = json!({ "title": "x", "body": "", "question": "Chcesz?", "options": ["Tak"] });
        assert_eq!(ask(Method::POST, "/api/admin/blog", &admin, Some(one_option)).await.0, 400);
        let (status, created) = ask(Method::POST, "/api/admin/blog", &admin, Some(post)).await;
        assert_eq!(status, 200);
        let id = created["id"].as_i64().unwrap();

        let answer = |kind: &str, value: Value| Some(json!({ "kind": kind, "value": value }));
        for bad in [answer("vote", json!(2)), answer("vote", json!("1")), answer("reaction", json!("meh")), answer("like", json!("up"))] {
            assert_eq!(ask(Method::POST, &format!("/api/blog/{id}/answer"), &user, bad).await.0, 400);
        }
        assert_eq!(ask(Method::POST, &format!("/api/blog/{}/answer", id + 1), &user, answer("vote", json!(0))).await.0, 404);
        assert_eq!(ask(Method::POST, &format!("/api/blog/{id}/answer"), &user, answer("vote", json!(1))).await.0, 204);
        assert_eq!(ask(Method::POST, &format!("/api/blog/{id}/answer"), &user, answer("reaction", json!("up"))).await.0, 204);
        assert_eq!(ask(Method::POST, &format!("/api/blog/{id}/comments"), &user, Some(json!({ "body": "  " }))).await.0, 400);
        let (status, comment) = ask(Method::POST, &format!("/api/blog/{id}/comments"), &user, Some(json!({ "body": " Chcę! " }))).await;
        assert_eq!(status, 200);
        let comment = comment["id"].as_i64().unwrap();
        ask(Method::POST, &format!("/api/blog/{id}/comments"), &admin, Some(json!({ "body": "Dzięki" }))).await;

        // A reader gets counts, their own answers, and everyone's comments without a name.
        let (_, seen) = ask(Method::GET, "/api/blog", &user, None).await;
        let p = &seen["posts"][0];
        assert_eq!((&p["votes"], &p["reactions"], &p["vote"], &p["reaction"]), (&json!([0, 1]), &json!({ "up": 1, "down": 0 }), &json!(1), &json!("up")));
        let at = |i: usize| p["comments"][i]["at"].clone();
        assert_eq!(
            p["comments"],
            json!([
                { "id": comment, "body": "Chcę!", "at": at(0), "own": true, "admin": false },
                { "id": comment + 1, "body": "Dzięki", "at": at(1), "own": false, "admin": true },
            ])
        );
        let (_, seen) = ask(Method::GET, "/api/blog", &admin, None).await;
        assert_eq!(seen["posts"][0]["comments"][0]["name"], "Anna Nowak");
        // The admins see everything, signed with the name Librus gives.
        let (_, all) = ask(Method::GET, "/api/admin/blog", &admin, None).await;
        let names = |what: &str| all["posts"][0][what].as_array().unwrap().iter().map(|x| x["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!((names("answers"), names("comments")), (vec!["Anna Nowak".to_string(); 2], vec!["Anna Nowak".to_string(), "Adam Admin".to_string()]));

        // A comment goes by its author or an admin.
        assert_eq!(ask(Method::DELETE, &format!("/api/blog/{id}/comments/{}", comment + 1), &user, None).await.0, 404);
        assert_eq!(ask(Method::DELETE, &format!("/api/blog/{id}/comments/{comment}"), &user, None).await.0, 204);
        assert_eq!(ask(Method::DELETE, &format!("/api/blog/{id}/comments/{}", comment + 1), &admin, None).await.0, 204);
        assert_eq!(ask(Method::POST, &format!("/api/blog/{id}/answer"), &user, answer("vote", Value::Null)).await.0, 204);
        let (_, seen) = ask(Method::GET, "/api/blog", &user, None).await;
        assert_eq!((&seen["posts"][0]["votes"], &seen["posts"][0]["vote"]), (&json!([0, 0]), &Value::Null));

        // A test account (DUMMY_ACCOUNTS=1) signs in without Librus, has no student and signs with its address.
        let login = |email: &str| http.post(format!("{base}/api/login")).json(&json!({ "email": email, "password": "x" })).send();
        for refused in ["..@dummy", "a@b@dummy", "ewa@dummy.pl"] {
            assert_eq!(login(refused).await.unwrap().status(), 403, "{refused}");
        }
        let res = login("Ewa.Zajac@dummy").await.unwrap();
        assert_eq!(res.status(), 200);
        let cookie = res.headers()["set-cookie"].to_str().unwrap().to_string();
        let dummy = cookie.split(';').next().unwrap().trim_start_matches("sid=").to_string();
        let me: Value = res.json().await.unwrap();
        assert_eq!((&me["email"], &me["accounts"], &me["admin"]), (&json!("ewa.zajac@dummy"), &json!([]), &json!(false)));
        let (status, said) = ask(Method::POST, &format!("/api/blog/{id}/comments"), &dummy, Some(json!({ "body": "Test" }))).await;
        assert_eq!(status, 200);
        let signed = ask(Method::GET, "/api/admin/blog", &admin, None).await.1["posts"][0]["comments"].clone();
        assert_eq!(signed.as_array().unwrap().iter().find(|c| c["id"] == said["id"]).unwrap()["name"], "Ewa Zajac");
        assert_eq!(ask(Method::DELETE, &format!("/api/blog/{id}/comments/{}", said["id"]), &dummy, None).await.0, 204);

        let edited = json!({ "title": "Kalkulator", "body": "", "question": "", "options": [] });
        assert_eq!(ask(Method::PUT, &format!("/api/admin/blog/{}", id + 1), &admin, Some(edited.clone())).await.0, 404);
        assert_eq!(ask(Method::PUT, &format!("/api/admin/blog/{id}"), &user, Some(edited.clone())).await.0, 403);
        assert_eq!(ask(Method::PUT, &format!("/api/admin/blog/{id}"), &admin, Some(edited)).await.0, 204);
        assert_eq!(ask(Method::DELETE, &format!("/api/admin/blog/{id}"), &user, None).await.0, 403);
        assert_eq!(ask(Method::DELETE, &format!("/api/admin/blog/{id}"), &admin, None).await.0, 204);
        assert_eq!(ask(Method::GET, "/api/blog", &user, None).await.1, json!({ "posts": [] }));
    }
}
