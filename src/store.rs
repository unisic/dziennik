use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use aes_gcm::Aes256Gcm;
use aes_gcm::aead::{Aead, KeyInit, Nonce, Payload};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::push::Subscription;

pub const SESSION_TTL_SECS: i64 = 30 * 24 * 3600;
const MAX_SESSIONS_PER_USER: i64 = 10;
/// "22:00-07:00": all a device's quiet hours take.
const QUIET_MAX_BYTES: usize = 11;
/// Devices one user can receive notifications on; the oldest subscription goes first.
const MAX_DEVICES_PER_USER: i64 = 5;
/// Entries of the activity list kept for one student; older ones go.
const MAX_ACTIVITY: i64 = 300;
/// What one activity entry keeps of the entry it is about: a few parts of at most a remark's length.
const DETAIL_MAX_BYTES: usize = 4000;
/// Cap on the admin-managed access list; it also bounds the login rate-limit map.
const MAX_ALLOWED: i64 = 500;
/// Scheduled messages waiting to be sent per user.
pub const MAX_SCHEDULED_PER_USER: i64 = 50;

/// An activity entry: (time, resource type, Add|Edit|Delete, resource id, detail).
pub type Activity = (i64, String, String, String, String);

/// The blog (`blog.rs`): posts kept at once, and the size of a post's parts in bytes.
const MAX_POSTS: i64 = 100;
const TITLE_MAX_BYTES: usize = 200;
const POST_MAX_BYTES: usize = 50_000;
const QUESTION_MAX_BYTES: usize = 300;
const OPTION_MAX_BYTES: usize = 100;
const MAX_OPTIONS: usize = 10;
/// What one person writes under the posts: a comment's size, the comments kept for them across the blog, and the
/// size of the name they sign with. Votes and reactions are one of each per person and post.
pub const COMMENT_MAX_BYTES: usize = 2000;
const MAX_COMMENTS_PER_USER: i64 = 200;
const NAME_MAX_BYTES: usize = 100;
/// The reactions to a post.
pub const REACTIONS: &[&str] = &["up", "down"];

#[derive(Serialize, Deserialize, Clone)]
pub struct Account {
    pub login: String,
    #[serde(rename = "accessToken")]
    pub access_token: Option<String>,
    #[serde(rename = "studentName")]
    pub student_name: Option<String>,
    pub state: Option<String>,
}

/// A blog post, with its poll when `question` is set: one answer of `options` per person.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Post {
    #[serde(default)]
    pub id: i64,
    pub title: String,
    /// Markdown, rendered by the app (`web/src/markdown.js`).
    pub body: String,
    #[serde(default)]
    pub question: String,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    pub created: i64,
    #[serde(default)]
    pub updated: i64,
}

impl Post {
    /// Sizes within the limits, a title, and a poll with a question and two options or more, or no poll at all.
    pub fn fits(&self) -> bool {
        let poll = if self.question.trim().is_empty() {
            self.options.is_empty()
        } else {
            (2..=MAX_OPTIONS).contains(&self.options.len())
                && self.options.iter().all(|o| !o.trim().is_empty() && o.len() <= OPTION_MAX_BYTES)
        };
        poll && !self.title.trim().is_empty()
            && self.title.len() <= TITLE_MAX_BYTES
            && self.body.len() <= POST_MAX_BYTES
            && self.question.len() <= QUESTION_MAX_BYTES
    }
}

/// A vote (`kind` "vote", `value` the option's index) or a reaction ("reaction", one of `REACTIONS`), signed.
pub struct Answer {
    pub post: i64,
    pub kind: String,
    pub value: String,
    pub name: String,
    pub at: i64,
}

pub struct Comment {
    pub id: i64,
    pub post: i64,
    pub email: String,
    pub name: String,
    pub body: String,
    pub at: i64,
}

/// `s` cut to at most `max` bytes, on a character boundary.
fn cut(s: &str, max: usize) -> &str {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn options_json(p: &Post) -> String {
    serde_json::to_string(&p.options.iter().map(|o| o.trim()).collect::<Vec<_>>()).expect("options serialize")
}

fn post_row(r: &rusqlite::Row) -> rusqlite::Result<Post> {
    let options: String = r.get(4)?;
    Ok(Post {
        id: r.get(0)?,
        title: r.get(1)?,
        body: r.get(2)?,
        question: r.get(3)?,
        options: serde_json::from_str(&options).unwrap_or_default(),
        created: r.get(5)?,
        updated: r.get(6)?,
    })
}

#[derive(Serialize, Deserialize)]
pub struct Tokens {
    pub access: String,
    pub refresh: String,
    pub accounts: Vec<Account>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ScheduledPayload {
    pub subject: String,
    pub body: String,
    #[serde(default)]
    pub receivers: Vec<String>,
    #[serde(default)]
    pub receiver_names: Vec<String>,
    #[serde(default)]
    pub reply_id: Option<String>,
    #[serde(default)]
    pub via_web: bool,
}

#[derive(Clone, Debug)]
pub struct Scheduled {
    pub id: i64,
    pub email: String,
    pub login: String,
    pub send_at: i64,
    pub payload: ScheduledPayload,
    pub error: String,
}

// ponytail: one connection behind a std Mutex, queries are sub-millisecond and never
// held across .await; switch to a pool if the group grows past a few dozen users.
pub struct Store {
    db: Mutex<Connection>,
    cipher: Aes256Gcm,
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

fn sid_hash(sid: &str) -> Vec<u8> {
    Sha256::digest(sid.as_bytes()).to_vec()
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).expect("OS RNG unavailable");
    b
}

fn seal(cipher: &Aes256Gcm, aad: &str, plain: &[u8]) -> Vec<u8> {
    let nonce_bytes = random::<12>();
    let nonce = Nonce::<Aes256Gcm>::from(nonce_bytes);
    let ct = cipher.encrypt(&nonce, Payload { msg: plain, aad: aad.as_bytes() }).expect("AES-GCM encrypt");
    let mut blob = nonce_bytes.to_vec();
    blob.extend_from_slice(&ct);
    blob
}

fn unseal(cipher: &Aes256Gcm, aad: &str, blob: &[u8]) -> Option<Vec<u8>> {
    let (n, ct) = blob.split_at_checked(12)?;
    let nonce = Nonce::<Aes256Gcm>::try_from(n).ok()?;
    cipher.decrypt(&nonce, Payload { msg: ct, aad: aad.as_bytes() }).ok()
}

/// The key of a session's own copy of the tokens. It comes from the session cookie, which the database holds only as
/// a hash of other input, so the copy opens only while that browser is making a request.
fn session_cipher(sid: &str) -> Aes256Gcm {
    Aes256Gcm::new_from_slice(&Sha256::digest(format!("tokens/{sid}").as_bytes())[..]).expect("32-byte key")
}

/// Drops what nobody may use any more: sessions that ran out, users with neither a session, a device nor a pending
/// scheduled message, and, once neither a device nor a pending scheduled message needs it, the copy of the tokens
/// the server keeps with SECRET_KEY.
fn purge(db: &Connection) -> rusqlite::Result<()> {
    db.execute("DELETE FROM sessions WHERE expires <= ?1", [now()])?;
    db.execute(
        "DELETE FROM users WHERE NOT EXISTS(SELECT 1 FROM sessions WHERE sessions.email = users.email)
         AND NOT EXISTS(SELECT 1 FROM devices WHERE devices.email = users.email)
         AND NOT EXISTS(SELECT 1 FROM scheduled WHERE scheduled.email = users.email AND scheduled.error = '')",
        [],
    )?;
    db.execute(
        "UPDATE users SET tokens = x'' WHERE length(tokens) > 0
         AND NOT EXISTS(SELECT 1 FROM devices WHERE devices.email = users.email)
         AND NOT EXISTS(SELECT 1 FROM scheduled WHERE scheduled.email = users.email AND scheduled.error = '')",
        [],
    )?;
    db.execute("DELETE FROM feeds WHERE NOT EXISTS(SELECT 1 FROM devices WHERE devices.email = feeds.email)", [])?;
    db.execute("DELETE FROM activity WHERE NOT EXISTS(SELECT 1 FROM devices WHERE devices.email = activity.email)", [])?;
    Ok(())
}

impl Store {
    pub fn open(path: &str, key_hex: &str) -> Result<Self, String> {
        let key = hex_decode(key_hex)
            .filter(|k| k.len() == 32)
            .ok_or("SECRET_KEY must be 64 hex characters")?;
        let cipher = Aes256Gcm::new_from_slice(&key).map_err(|e| e.to_string())?;
        let db = Connection::open(path).map_err(|e| e.to_string())?;
        db.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA foreign_keys=ON;
             CREATE TABLE IF NOT EXISTS users(
                 email TEXT PRIMARY KEY,
                 tokens BLOB NOT NULL,
                 updated INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS sessions(
                 sid_hash BLOB PRIMARY KEY,
                 email TEXT NOT NULL REFERENCES users(email) ON DELETE CASCADE,
                 expires INTEGER NOT NULL);
             CREATE INDEX IF NOT EXISTS sessions_email ON sessions(email);
             CREATE TABLE IF NOT EXISTS allowed(
                 email TEXT PRIMARY KEY,
                 added INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS secrets(
                 name TEXT PRIMARY KEY,
                 value BLOB NOT NULL);
             CREATE TABLE IF NOT EXISTS devices(
                 endpoint TEXT PRIMARY KEY,
                 email TEXT NOT NULL REFERENCES users(email) ON DELETE CASCADE,
                 p256dh BLOB NOT NULL,
                 auth BLOB NOT NULL,
                 added INTEGER NOT NULL);
             CREATE INDEX IF NOT EXISTS devices_email ON devices(email);
             CREATE TABLE IF NOT EXISTS feeds(
                 email TEXT NOT NULL REFERENCES users(email) ON DELETE CASCADE,
                 login TEXT NOT NULL,
                 register TEXT NOT NULL,
                 checked INTEGER NOT NULL,
                 error TEXT NOT NULL,
                 PRIMARY KEY(email, login));
             CREATE TABLE IF NOT EXISTS activity(
                 id INTEGER PRIMARY KEY,
                 email TEXT NOT NULL REFERENCES users(email) ON DELETE CASCADE,
                 login TEXT NOT NULL,
                 at INTEGER NOT NULL,
                 kind TEXT NOT NULL,
                 change TEXT NOT NULL,
                 resource TEXT NOT NULL);
             CREATE INDEX IF NOT EXISTS activity_student ON activity(email, login, id);
             CREATE TABLE IF NOT EXISTS scheduled(
                 id INTEGER PRIMARY KEY,
                 email TEXT NOT NULL REFERENCES users(email) ON DELETE CASCADE,
                 login TEXT NOT NULL,
                 send_at INTEGER NOT NULL,
                 payload BLOB NOT NULL,
                 error TEXT NOT NULL DEFAULT '');
             CREATE INDEX IF NOT EXISTS scheduled_due ON scheduled(send_at);
             CREATE INDEX IF NOT EXISTS scheduled_owner ON scheduled(email, login, send_at);
             CREATE TABLE IF NOT EXISTS posts(
                 id INTEGER PRIMARY KEY,
                 title TEXT NOT NULL,
                 body TEXT NOT NULL,
                 question TEXT NOT NULL,
                 options TEXT NOT NULL,
                 created INTEGER NOT NULL,
                 updated INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS answers(
                 post INTEGER NOT NULL REFERENCES posts(id) ON DELETE CASCADE,
                 email TEXT NOT NULL REFERENCES users(email) ON DELETE CASCADE,
                 kind TEXT NOT NULL,
                 value TEXT NOT NULL,
                 name TEXT NOT NULL,
                 at INTEGER NOT NULL,
                 PRIMARY KEY(post, email, kind));
             CREATE INDEX IF NOT EXISTS answers_email ON answers(email);
             CREATE TABLE IF NOT EXISTS comments(
                 id INTEGER PRIMARY KEY,
                 post INTEGER NOT NULL REFERENCES posts(id) ON DELETE CASCADE,
                 email TEXT NOT NULL REFERENCES users(email) ON DELETE CASCADE,
                 name TEXT NOT NULL,
                 body TEXT NOT NULL,
                 at INTEGER NOT NULL);
             CREATE INDEX IF NOT EXISTS comments_post ON comments(post, id);
             CREATE INDEX IF NOT EXISTS comments_email ON comments(email);",
        )
        .map_err(|e| e.to_string())?;
        // Added later: the session's own copy of the tokens, sealed with `session_cipher`, NULL when the session uses
        // the copy kept for notifications; what a device turned off (`Subscription::off`), at first the breaks: a
        // message every lesson is for those who ask for it; the hours a device gets nothing (`Subscription::quiet`);
        // and what an activity entry was, sealed with SECRET_KEY (`add_activity`).
        for column in [
            "sessions ADD COLUMN tokens BLOB",
            "devices ADD COLUMN off TEXT NOT NULL DEFAULT 'przerwy'",
            "devices ADD COLUMN quiet TEXT NOT NULL DEFAULT ''",
            "activity ADD COLUMN detail BLOB",
        ] {
            if let Err(e) = db.execute(&format!("ALTER TABLE {column}"), [])
                && !e.to_string().contains("duplicate column")
            {
                return Err(e.to_string());
            }
        }
        // Users from before that change, and nobody with notifications on: they sign in again, into their own copy.
        purge(&db).map_err(|e| e.to_string())?;
        Ok(Self { db: Mutex::new(db), cipher })
    }

    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn seal(&self, aad: &str, plain: &[u8]) -> Vec<u8> {
        seal(&self.cipher, aad, plain)
    }

    fn unseal(&self, aad: &str, blob: &[u8]) -> Option<Vec<u8>> {
        unseal(&self.cipher, aad, blob)
    }

    fn seal_tokens(&self, email: &str, t: &Tokens) -> Vec<u8> {
        self.seal(email, &serde_json::to_vec(t).expect("Tokens serialize"))
    }

    /// Keeps the copy of the tokens the server opens on its own, with SECRET_KEY: only for a user with notifications
    /// on, who has to be told about changes while the app is closed.
    pub fn put_tokens(&self, email: &str, t: &Tokens) -> rusqlite::Result<()> {
        self.conn().execute(
            "INSERT INTO users(email, tokens, updated) VALUES (?1, ?2, ?3)
             ON CONFLICT(email) DO UPDATE SET tokens = excluded.tokens, updated = excluded.updated",
            params![email, self.seal_tokens(email, t), now()],
        )?;
        Ok(())
    }

    /// Writes refreshed tokens back where `tokens` read them. Update only: never resurrects a user or a session that
    /// signed out mid-refresh.
    pub fn update_tokens(&self, email: &str, sid: Option<&str>, t: &Tokens) -> rusqlite::Result<()> {
        let plain = serde_json::to_vec(t).expect("Tokens serialize");
        let db = self.conn();
        if let Some(sid) = sid
            && db.execute(
                "UPDATE sessions SET tokens = ?2 WHERE sid_hash = ?1 AND tokens IS NOT NULL",
                params![sid_hash(sid), seal(&session_cipher(sid), email, &plain)],
            )? > 0
        {
            return Ok(());
        }
        db.execute(
            "UPDATE users SET tokens = ?2, updated = ?3 WHERE email = ?1 AND length(tokens) > 0",
            params![email, self.seal(email, &plain), now()],
        )?;
        Ok(())
    }

    /// The tokens a request works with: its session's own copy, else the copy kept for notifications. The watcher,
    /// with no session, gets only the latter.
    pub fn tokens(&self, email: &str, sid: Option<&str>) -> Option<Tokens> {
        let db = self.conn();
        if let Some(sid) = sid {
            let own: Option<Vec<u8>> = db
                .query_row("SELECT tokens FROM sessions WHERE sid_hash = ?1 AND email = ?2", params![sid_hash(sid), email], |r| r.get(0))
                .optional()
                .ok()?
                .flatten();
            if let Some(blob) = own {
                return serde_json::from_slice(&unseal(&session_cipher(sid), email, &blob)?).ok();
            }
        }
        let blob: Vec<u8> = db
            .query_row("SELECT tokens FROM users WHERE email = ?1", [email], |r| r.get(0))
            .optional()
            .ok()??;
        serde_json::from_slice(&self.unseal(email, &blob)?).ok()
    }

    /// A new session, with its own sealed copy of `own`; without one it uses the copy kept for notifications.
    pub fn new_session(&self, email: &str, own: Option<&Tokens>) -> rusqlite::Result<String> {
        let sid: String = random::<32>().iter().map(|b| format!("{b:02x}")).collect();
        let own = own.map(|t| seal(&session_cipher(&sid), email, &serde_json::to_vec(t).expect("Tokens serialize")));
        let db = self.conn();
        db.execute("INSERT OR IGNORE INTO users(email, tokens, updated) VALUES (?1, x'', ?2)", params![email, now()])?;
        db.execute(
            "INSERT INTO sessions(sid_hash, email, expires, tokens) VALUES (?1, ?2, ?3, ?4)",
            params![sid_hash(&sid), email, now() + SESSION_TTL_SECS, own],
        )?;
        db.execute(
            "DELETE FROM sessions WHERE email = ?1 AND sid_hash NOT IN
             (SELECT sid_hash FROM sessions WHERE email = ?1 ORDER BY expires DESC LIMIT ?2)",
            params![email, MAX_SESSIONS_PER_USER],
        )?;
        // After the insert above, so that the user signing in right now is not among them.
        purge(&db)?;
        Ok(sid)
    }

    pub fn purge(&self) -> rusqlite::Result<()> {
        purge(&self.conn())
    }

    /// Hands the session's own copy of the tokens to the server, which needs it to look for changes while the app is
    /// closed. Call after the device is stored, so that `purge` does not take the copy straight back.
    pub fn share_tokens(&self, email: &str, sid: &str) -> rusqlite::Result<()> {
        let mut db = self.conn();
        let tx = db.transaction()?;
        let own: Option<Vec<u8>> = tx
            .query_row("SELECT tokens FROM sessions WHERE sid_hash = ?1 AND email = ?2", params![sid_hash(sid), email], |r| r.get(0))
            .optional()?
            .flatten();
        if let Some(plain) = own.and_then(|b| unseal(&session_cipher(sid), email, &b)) {
            tx.execute("UPDATE users SET tokens = ?2, updated = ?3 WHERE email = ?1", params![email, self.seal(email, &plain), now()])?;
            tx.execute("UPDATE sessions SET tokens = NULL WHERE sid_hash = ?1", [sid_hash(sid)])?;
        }
        tx.commit()
    }

    /// Takes the server's copy back into the session as its own and drops the history written with it: the last
    /// device is going. Other sessions that used the server's copy have to sign in again.
    pub fn unshare_tokens(&self, email: &str, sid: &str) -> rusqlite::Result<()> {
        let mut db = self.conn();
        let tx = db.transaction()?;
        let shared: Option<Vec<u8>> = tx.query_row("SELECT tokens FROM users WHERE email = ?1", [email], |r| r.get(0)).optional()?;
        if let Some(plain) = shared.and_then(|b| self.unseal(email, &b)) {
            tx.execute(
                "UPDATE sessions SET tokens = ?3 WHERE sid_hash = ?1 AND email = ?2 AND tokens IS NULL",
                params![sid_hash(sid), email, seal(&session_cipher(sid), email, &plain)],
            )?;
        }
        tx.execute("UPDATE users SET tokens = x'' WHERE email = ?1", [email])?;
        tx.execute("DELETE FROM activity WHERE email = ?1", [email])?;
        tx.commit()
    }

    /// Everything kept for `email`: sessions, tokens, devices, feeds and history go by cascade. The access list,
    /// which belongs to the administrators, stays.
    pub fn forget(&self, email: &str) -> rusqlite::Result<()> {
        self.conn().execute("DELETE FROM users WHERE email = ?1", [email])?;
        Ok(())
    }

    pub fn session_email(&self, sid: &str) -> Option<String> {
        self.conn()
            .query_row(
                "SELECT email FROM sessions WHERE sid_hash = ?1 AND expires > ?2",
                params![sid_hash(sid), now()],
                |r| r.get(0),
            )
            .optional()
            .ok()?
    }

    /// Starts the session's time again once half of it has passed. True when it did, for the caller to renew the
    /// cookie as well: a device in use stays signed in, one left alone for the whole period does not.
    pub fn renew_session(&self, sid: &str) -> rusqlite::Result<bool> {
        let changed = self.conn().execute(
            "UPDATE sessions SET expires = ?2 WHERE sid_hash = ?1 AND expires > ?3 AND expires < ?4",
            params![sid_hash(sid), now() + SESSION_TTL_SECS, now(), now() + SESSION_TTL_SECS / 2],
        )?;
        Ok(changed > 0)
    }

    /// Drops the session; the user's Librus tokens go with their last session.
    pub fn end_session(&self, sid: &str) -> rusqlite::Result<()> {
        let db = self.conn();
        let email: Option<String> = db
            .query_row("SELECT email FROM sessions WHERE sid_hash = ?1", [sid_hash(sid)], |r| r.get(0))
            .optional()?;
        db.execute("DELETE FROM sessions WHERE sid_hash = ?1", [sid_hash(sid)])?;
        if let Some(e) = email {
            db.execute(
                "DELETE FROM users WHERE email = ?1 AND NOT EXISTS (SELECT 1 FROM sessions WHERE email = ?1)",
                [e],
            )?;
        }
        Ok(())
    }

    pub fn is_allowed(&self, email: &str) -> bool {
        self.conn()
            .query_row("SELECT 1 FROM allowed WHERE email = ?1", [email], |_| Ok(()))
            .optional()
            .is_ok_and(|r| r.is_some())
    }

    /// Adds `email` to the access list; adding it twice is fine. False when the list is full.
    pub fn allow(&self, email: &str) -> rusqlite::Result<bool> {
        let db = self.conn();
        db.execute(
            "INSERT OR IGNORE INTO allowed(email, added)
             SELECT ?1, ?2 WHERE (SELECT COUNT(*) FROM allowed) < ?3",
            params![email, now(), MAX_ALLOWED],
        )?;
        db.query_row("SELECT EXISTS(SELECT 1 FROM allowed WHERE email = ?1)", [email], |r| r.get(0))
    }

    /// Removes `email` from the access list. `forget` also drops its Librus tokens and, by cascade, its sessions.
    pub fn revoke(&self, email: &str, forget: bool) -> rusqlite::Result<()> {
        let mut db = self.conn();
        let tx = db.transaction()?;
        tx.execute("DELETE FROM allowed WHERE email = ?1", [email])?;
        if forget {
            tx.execute("DELETE FROM users WHERE email = ?1", [email])?;
        }
        tx.commit()
    }

    /// The access list, newest first: (email, added, has signed in).
    pub fn allowed(&self) -> rusqlite::Result<Vec<(String, i64, bool)>> {
        self.conn()
            .prepare(
                "SELECT email, added, EXISTS(SELECT 1 FROM users WHERE users.email = allowed.email)
                 FROM allowed ORDER BY added DESC, email",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect()
    }

    /// A server secret kept encrypted like the tokens. None when absent or sealed under another SECRET_KEY.
    pub fn secret(&self, name: &str) -> Option<Vec<u8>> {
        let blob: Vec<u8> = self
            .conn()
            .query_row("SELECT value FROM secrets WHERE name = ?1", [name], |r| r.get(0))
            .optional()
            .ok()??;
        self.unseal(name, &blob)
    }

    pub fn set_secret(&self, name: &str, value: &[u8]) -> rusqlite::Result<()> {
        self.conn().execute(
            "INSERT INTO secrets(name, value) VALUES (?1, ?2) ON CONFLICT(name) DO UPDATE SET value = excluded.value",
            params![name, self.seal(name, value)],
        )?;
        Ok(())
    }

    /// Registers a device for `email`, or marks a known one as just used. A browser has one subscription, so on a
    /// shared device the last user wins.
    pub fn add_device(&self, email: &str, s: &Subscription) -> rusqlite::Result<()> {
        let db = self.conn();
        db.execute(
            "INSERT INTO devices(endpoint, email, p256dh, auth, added) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(endpoint) DO UPDATE SET
                 email = excluded.email, p256dh = excluded.p256dh, auth = excluded.auth, added = excluded.added,
                 off = CASE WHEN devices.email = excluded.email THEN devices.off ELSE excluded.off END,
                 quiet = CASE WHEN devices.email = excluded.email THEN devices.quiet ELSE excluded.quiet END",
            params![s.endpoint, email, s.p256dh, s.auth, now()],
        )?;
        db.execute(
            "DELETE FROM devices WHERE email = ?1 AND endpoint NOT IN
             (SELECT endpoint FROM devices WHERE email = ?1 ORDER BY added DESC, rowid DESC LIMIT ?2)",
            params![email, MAX_DEVICES_PER_USER],
        )?;
        Ok(())
    }

    /// Sets what `email`'s own device at `endpoint` does not want, as `Subscription::off`. False: no such device.
    pub fn set_off(&self, email: &str, endpoint: &str, off: &str) -> rusqlite::Result<bool> {
        let n = self.conn().execute("UPDATE devices SET off = ?3 WHERE endpoint = ?1 AND email = ?2", params![endpoint, email, off])?;
        Ok(n > 0)
    }

    /// Sets the hours `email`'s own device at `endpoint` gets nothing, as `Subscription::quiet`: what the caller has
    /// checked with `watch::quiet_hours`, or none. Never more than its 11 bytes. False: no such device.
    pub fn set_quiet(&self, email: &str, endpoint: &str, quiet: &str) -> rusqlite::Result<bool> {
        let quiet = if quiet.len() <= QUIET_MAX_BYTES { quiet } else { "" };
        let n = self.conn().execute("UPDATE devices SET quiet = ?3 WHERE endpoint = ?1 AND email = ?2", params![endpoint, email, quiet])?;
        Ok(n > 0)
    }

    /// `email` limits the removal to the caller's own device; the sender passes None for a dead subscription.
    pub fn remove_device(&self, endpoint: &str, email: Option<&str>) -> rusqlite::Result<()> {
        self.conn().execute(
            "DELETE FROM devices WHERE endpoint = ?1 AND (?2 IS NULL OR email = ?2)",
            params![endpoint, email],
        )?;
        Ok(())
    }

    pub fn devices(&self, email: &str) -> rusqlite::Result<Vec<Subscription>> {
        self.conn()
            .prepare("SELECT endpoint, p256dh, auth, off, quiet FROM devices WHERE email = ?1")?
            .query_map([email], |r| Ok(Subscription { endpoint: r.get(0)?, p256dh: r.get(1)?, auth: r.get(2)?, off: r.get(3)?, quiet: r.get(4)? }))?
            .collect()
    }

    /// The users whose change feeds are read: anyone with a device to notify or a session to show activity to.
    pub fn watched(&self) -> rusqlite::Result<Vec<String>> {
        self.conn()
            .prepare(
                "SELECT email FROM users WHERE EXISTS(SELECT 1 FROM devices WHERE devices.email = users.email)
                 OR EXISTS(SELECT 1 FROM sessions WHERE sessions.email = users.email AND expires > ?1) ORDER BY email",
            )?
            .query_map([now()], |r| r.get(0))?
            .collect()
    }

    /// Appends what changed for one student, as (resource type, Add|Edit|Delete, resource id, what the entry is now:
    /// `watch::Detail` parts as JSON, empty when unknown), and trims the list. The detail is diary content (a grade,
    /// a remark), so it is sealed with SECRET_KEY like the tokens kept for notifications, and cut at `DETAIL_MAX_BYTES`.
    pub fn add_activity(&self, email: &str, login: &str, entries: &[(&str, &str, &str, String)]) -> rusqlite::Result<()> {
        let mut db = self.conn();
        let tx = db.transaction()?;
        for (kind, change, resource, detail) in entries {
            let detail = (!detail.is_empty() && detail.len() <= DETAIL_MAX_BYTES).then(|| self.seal(email, detail.as_bytes()));
            tx.execute(
                "INSERT INTO activity(email, login, at, kind, change, resource, detail) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![email, login, now(), kind, change, resource, detail],
            )?;
        }
        tx.execute(
            "DELETE FROM activity WHERE email = ?1 AND login = ?2 AND id NOT IN
             (SELECT id FROM activity WHERE email = ?1 AND login = ?2 ORDER BY id DESC LIMIT ?3)",
            params![email, login, MAX_ACTIVITY],
        )?;
        tx.commit()
    }

    /// One student's activity, newest first: (time, resource type, change, resource id, detail as `add_activity`
    /// took it, empty when unknown).
    pub fn activity(&self, email: &str, login: &str) -> rusqlite::Result<Vec<Activity>> {
        self.conn()
            .prepare("SELECT at, kind, change, resource, detail FROM activity WHERE email = ?1 AND login = ?2 ORDER BY id DESC")?
            .query_map([email, login], |r| {
                let detail: Option<Vec<u8>> = r.get(4)?;
                let detail = detail.and_then(|b| self.unseal(email, &b)).and_then(|p| String::from_utf8(p).ok()).unwrap_or_default();
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, detail))
            })?
            .collect()
    }

    /// Change feeds of `email`, one per student: (login, Librus register id, last check, last error).
    pub fn feeds(&self, email: &str) -> rusqlite::Result<Vec<(String, String, i64, String)>> {
        self.conn()
            .prepare("SELECT login, register, checked, error FROM feeds WHERE email = ?1 ORDER BY login")?
            .query_map([email], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect()
    }

    /// Records the outcome of a check. An empty `register` means the feed has to be registered again.
    pub fn set_feed(&self, email: &str, login: &str, register: &str, error: &str) -> rusqlite::Result<()> {
        self.conn().execute(
            "INSERT INTO feeds(email, login, register, checked, error) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(email, login) DO UPDATE SET register = excluded.register, checked = excluded.checked, error = excluded.error",
            params![email, login, register, now(), error],
        )?;
        Ok(())
    }

    pub fn clear_feeds(&self, email: &str) -> rusqlite::Result<()> {
        self.conn().execute("DELETE FROM feeds WHERE email = ?1", [email])?;
        Ok(())
    }

    fn scheduled_aad(email: &str, login: &str) -> String {
        format!("scheduled/{email}/{login}")
    }

    fn decode_scheduled(&self, row: (i64, String, String, i64, Vec<u8>, String)) -> Option<Scheduled> {
        let (id, email, login, send_at, blob, error) = row;
        let plain = self.unseal(&Self::scheduled_aad(&email, &login), &blob)?;
        let payload = serde_json::from_slice(&plain).ok()?;
        Some(Scheduled { id, email, login, send_at, payload, error })
    }

    /// Stores a scheduled message encrypted under SECRET_KEY. None when the user hit `MAX_SCHEDULED_PER_USER`.
    pub fn add_scheduled(&self, email: &str, login: &str, send_at: i64, payload: &ScheduledPayload) -> rusqlite::Result<Option<i64>> {
        let blob = self.seal(&Self::scheduled_aad(email, login), &serde_json::to_vec(payload).expect("ScheduledPayload serialize"));
        let db = self.conn();
        let count: i64 = db.query_row("SELECT COUNT(*) FROM scheduled WHERE email = ?1", [email], |r| r.get(0))?;
        if count >= MAX_SCHEDULED_PER_USER {
            return Ok(None);
        }
        db.execute(
            "INSERT INTO scheduled(email, login, send_at, payload, error) VALUES (?1, ?2, ?3, ?4, '')",
            params![email, login, send_at, blob],
        )?;
        Ok(Some(db.last_insert_rowid()))
    }

    /// All scheduled messages of one student, earliest first.
    pub fn scheduled(&self, email: &str, login: &str) -> rusqlite::Result<Vec<Scheduled>> {
        let rows: Vec<_> = self
            .conn()
            .prepare("SELECT id, email, login, send_at, payload, error FROM scheduled WHERE email = ?1 AND login = ?2 ORDER BY send_at ASC, id ASC")?
            .query_map([email, login], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows.into_iter().filter_map(|r| self.decode_scheduled(r)).collect())
    }

    /// Whether `email` has at least one scheduled message still waiting to be sent.
    pub fn has_pending_scheduled(&self, email: &str) -> rusqlite::Result<bool> {
        self.conn().query_row(
            "SELECT EXISTS(SELECT 1 FROM scheduled WHERE email = ?1 AND error = '')",
            [email],
            |r| r.get(0),
        )
    }

    /// Reschedules one message and clears any previous send error. False when no such message belongs to the caller.
    pub fn update_scheduled(&self, email: &str, login: &str, id: i64, send_at: i64) -> rusqlite::Result<bool> {
        let n = self.conn().execute(
            "UPDATE scheduled SET send_at = ?4, error = '' WHERE id = ?1 AND email = ?2 AND login = ?3",
            params![id, email, login, send_at],
        )?;
        Ok(n > 0)
    }

    /// Cancels one scheduled message belonging to `(email, login)`. False when absent.
    pub fn remove_scheduled(&self, email: &str, login: &str, id: i64) -> rusqlite::Result<bool> {
        let n = self.conn().execute(
            "DELETE FROM scheduled WHERE id = ?1 AND email = ?2 AND login = ?3",
            params![id, email, login],
        )?;
        Ok(n > 0)
    }

    /// Pending scheduled messages whose send time has arrived, earliest first.
    pub fn due_scheduled(&self, up_to: i64) -> rusqlite::Result<Vec<Scheduled>> {
        let rows: Vec<_> = self
            .conn()
            .prepare("SELECT id, email, login, send_at, payload, error FROM scheduled WHERE send_at <= ?1 AND error = '' ORDER BY send_at ASC, id ASC")?
            .query_map([up_to], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows.into_iter().filter_map(|r| self.decode_scheduled(r)).collect())
    }

    /// Removes a scheduled message once Librus accepted it.
    pub fn complete_scheduled(&self, id: i64) -> rusqlite::Result<()> {
        self.conn().execute("DELETE FROM scheduled WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Records a technical error code when a scheduled send fails so it is not retried automatically.
    pub fn fail_scheduled(&self, id: i64, error: &str) -> rusqlite::Result<()> {
        let code: String = error.chars().take(64).collect();
        self.conn().execute("UPDATE scheduled SET error = ?2 WHERE id = ?1", params![id, code])?;
        Ok(())
    }

    /// The blog, newest first.
    pub fn posts(&self) -> rusqlite::Result<Vec<Post>> {
        let db = self.conn();
        let mut q = db.prepare("SELECT id, title, body, question, options, created, updated FROM posts ORDER BY id DESC")?;
        q.query_map([], post_row)?.collect()
    }

    pub fn post(&self, id: i64) -> rusqlite::Result<Option<Post>> {
        let sql = "SELECT id, title, body, question, options, created, updated FROM posts WHERE id = ?1";
        self.conn().query_row(sql, [id], post_row).optional()
    }

    /// Adds a post that `fits`; None when the blog has `MAX_POSTS` already.
    pub fn add_post(&self, p: &Post) -> rusqlite::Result<Option<i64>> {
        let db = self.conn();
        let n = db.execute(
            "INSERT INTO posts(title, body, question, options, created, updated)
             SELECT ?1, ?2, ?3, ?4, ?5, ?5 WHERE (SELECT COUNT(*) FROM posts) < ?6",
            params![p.title.trim(), p.body, p.question.trim(), options_json(p), now(), MAX_POSTS],
        )?;
        Ok((n == 1).then(|| db.last_insert_rowid()))
    }

    /// Replaces a post's text and poll; false when there is no such post. Votes go when the options change: they
    /// would count for answers nobody gave.
    pub fn edit_post(&self, id: i64, p: &Post) -> rusqlite::Result<bool> {
        let mut db = self.conn();
        let tx = db.transaction()?;
        let Some(old) = tx.query_row("SELECT options FROM posts WHERE id = ?1", [id], |r| r.get::<_, String>(0)).optional()? else {
            return Ok(false);
        };
        let options = options_json(p);
        tx.execute(
            "UPDATE posts SET title = ?2, body = ?3, question = ?4, options = ?5, updated = ?6 WHERE id = ?1",
            params![id, p.title.trim(), p.body, p.question.trim(), options, now()],
        )?;
        if old != options {
            tx.execute("DELETE FROM answers WHERE post = ?1 AND kind = 'vote'", [id])?;
        }
        tx.commit()?;
        Ok(true)
    }

    /// Deletes a post with everything written under it.
    pub fn delete_post(&self, id: i64) -> rusqlite::Result<bool> {
        Ok(self.conn().execute("DELETE FROM posts WHERE id = ?1", [id])? == 1)
    }

    /// Sets the person's vote or reaction to a post, signed with `name`, or takes it back with `None`.
    pub fn answer(&self, post: i64, email: &str, kind: &str, value: Option<&str>, name: &str) -> rusqlite::Result<()> {
        let db = self.conn();
        match value {
            Some(v) => db.execute(
                "INSERT INTO answers(post, email, kind, value, name, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(post, email, kind) DO UPDATE SET value = excluded.value, name = excluded.name, at = excluded.at",
                params![post, email, kind, v, cut(name, NAME_MAX_BYTES), now()],
            )?,
            None => db.execute("DELETE FROM answers WHERE post = ?1 AND email = ?2 AND kind = ?3", params![post, email, kind])?,
        };
        Ok(())
    }

    /// The votes and reactions, oldest first: everyone's, or with `email` only that person's.
    pub fn answers(&self, email: Option<&str>) -> rusqlite::Result<Vec<Answer>> {
        let db = self.conn();
        let mut q = db.prepare("SELECT post, kind, value, name, at FROM answers WHERE ?1 IS NULL OR email = ?1 ORDER BY at, rowid")?;
        q.query_map([email], |r| Ok(Answer { post: r.get(0)?, kind: r.get(1)?, value: r.get(2)?, name: r.get(3)?, at: r.get(4)? }))?
            .collect()
    }

    /// How many people gave each answer: (post, kind, value, count).
    pub fn tally(&self) -> rusqlite::Result<Vec<(i64, String, String, i64)>> {
        let db = self.conn();
        let mut q = db.prepare("SELECT post, kind, value, COUNT(*) FROM answers GROUP BY post, kind, value")?;
        q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect()
    }

    /// Adds a comment signed with `name`; None when its author has `MAX_COMMENTS_PER_USER` already.
    pub fn add_comment(&self, post: i64, email: &str, name: &str, body: &str) -> rusqlite::Result<Option<i64>> {
        let db = self.conn();
        let n = db.execute(
            "INSERT INTO comments(post, email, name, body, at)
             SELECT ?1, ?2, ?3, ?4, ?5 WHERE (SELECT COUNT(*) FROM comments WHERE email = ?2) < ?6",
            params![post, email, cut(name, NAME_MAX_BYTES), body, now(), MAX_COMMENTS_PER_USER],
        )?;
        Ok((n == 1).then(|| db.last_insert_rowid()))
    }

    /// Deletes a comment under the post: with `email`, only one that person wrote.
    pub fn delete_comment(&self, post: i64, id: i64, email: Option<&str>) -> rusqlite::Result<bool> {
        let sql = "DELETE FROM comments WHERE id = ?1 AND post = ?2 AND (?3 IS NULL OR email = ?3)";
        Ok(self.conn().execute(sql, params![id, post, email])? == 1)
    }

    /// The comments, oldest first.
    pub fn comments(&self) -> rusqlite::Result<Vec<Comment>> {
        let db = self.conn();
        let mut q = db.prepare("SELECT id, post, email, name, body, at FROM comments ORDER BY id")?;
        q.query_map([], |r| Ok(Comment { id: r.get(0)?, post: r.get(1)?, email: r.get(2)?, name: r.get(3)?, body: r.get(4)?, at: r.get(5)? }))?
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn access_list() {
        let s = Store::open(":memory:", &"ab".repeat(32)).expect("store");
        assert!(!s.is_allowed("a@x.pl"));
        assert!(s.allow("a@x.pl").unwrap());
        assert!(s.allow("a@x.pl").unwrap());
        assert!(s.is_allowed("a@x.pl"));
        assert_eq!(s.allowed().unwrap().len(), 1);

        let t = Tokens { access: "a".into(), refresh: "r".into(), accounts: vec![] };
        let sid = s.new_session("a@x.pl", Some(&t)).unwrap();
        assert!(s.allowed().unwrap()[0].2);

        s.revoke("a@x.pl", true).unwrap();
        assert!(!s.is_allowed("a@x.pl"));
        assert!(s.session_email(&sid).is_none());
        assert!(s.tokens("a@x.pl", Some(&sid)).is_none());

        for i in 0..MAX_ALLOWED {
            assert!(s.allow(&format!("u{i}@x.pl")).unwrap());
        }
        assert!(!s.allow("over@x.pl").unwrap());
        assert!(s.allow("u0@x.pl").unwrap());
    }

    #[test]
    fn tokens_go_with_the_last_session() {
        let s = Store::open(":memory:", &"ab".repeat(32)).expect("store");
        let t = Tokens { access: "a".into(), refresh: "r".into(), accounts: vec![] };
        let sids: Vec<String> = ["gone@x.pl", "phone@x.pl", "here@x.pl"].iter().map(|e| s.new_session(e, Some(&t)).unwrap()).collect();
        s.add_device("phone@x.pl", &Subscription { endpoint: "https://push/1".into(), p256dh: vec![4; 65], auth: vec![1; 16], off: String::new(), quiet: String::new() }).unwrap();
        s.share_tokens("phone@x.pl", &sids[1]).unwrap();
        s.conn().execute("UPDATE sessions SET expires = 0 WHERE email != 'here@x.pl'", []).unwrap();

        let sid = s.new_session("here@x.pl", Some(&t)).unwrap();
        assert!(!s.renew_session(&sid).unwrap(), "a fresh session is left alone");
        s.conn().execute("UPDATE sessions SET expires = ?1 WHERE email = 'here@x.pl'", [now() + 60]).unwrap();
        assert!(s.renew_session(&sid).unwrap() && !s.renew_session(&sid).unwrap(), "one about to run out starts again, once");
        assert!(!s.renew_session("unknown").unwrap());
        assert!(s.tokens("gone@x.pl", Some(&sids[0])).is_none(), "sessions ran out and no device: the tokens are not kept");
        assert!(s.tokens("phone@x.pl", None).is_some(), "a device is still notified");
        assert!(s.tokens("here@x.pl", Some(&sid)).is_some());
    }

    #[test]
    fn own_copy_opens_only_with_its_session() {
        let s = Store::open(":memory:", &"ab".repeat(32)).expect("store");
        let t = |a: &str| Tokens { access: a.into(), refresh: "r".into(), accounts: vec![] };
        let sid = s.new_session("a@x.pl", Some(&t("own-token"))).unwrap();
        // Nothing the database or SECRET_KEY holds opens it.
        assert!(s.tokens("a@x.pl", None).is_none() && s.tokens("a@x.pl", Some("0000")).is_none());
        let blob: Vec<u8> = s.conn().query_row("SELECT tokens FROM sessions", [], |r| r.get(0)).unwrap();
        assert!(s.unseal("a@x.pl", &blob).is_none() && !blob.windows(9).any(|w| w == b"own-token"));
        assert_eq!(s.tokens("a@x.pl", Some(&sid)).unwrap().access, "own-token");
        s.update_tokens("a@x.pl", Some(&sid), &t("fresh")).unwrap();
        assert_eq!(s.tokens("a@x.pl", Some(&sid)).unwrap().access, "fresh");

        // Notifications on: the copy moves to the server, and a session without its own uses that one.
        let device = Subscription { endpoint: "https://push/1".into(), p256dh: vec![4; 65], auth: vec![1; 16], off: String::new(), quiet: String::new() };
        s.add_device("a@x.pl", &device).unwrap();
        s.share_tokens("a@x.pl", &sid).unwrap();
        let other = s.new_session("a@x.pl", None).unwrap();
        assert_eq!(s.tokens("a@x.pl", Some(&other)).unwrap().access, "fresh");
        s.update_tokens("a@x.pl", Some(&sid), &t("again")).unwrap();
        assert_eq!(s.tokens("a@x.pl", None).unwrap().access, "again", "written back to the copy it came from");
        s.add_activity("a@x.pl", "1u", &[("Grades", "Add", "1", String::new())]).unwrap();

        // Off again: back into this session; the server keeps nothing it can open, and no history.
        s.unshare_tokens("a@x.pl", &sid).unwrap();
        s.remove_device(&device.endpoint, Some("a@x.pl")).unwrap();
        s.purge().unwrap();
        assert!(s.tokens("a@x.pl", None).is_none() && s.tokens("a@x.pl", Some(&other)).is_none());
        assert_eq!(s.tokens("a@x.pl", Some(&sid)).unwrap().access, "again");
        assert!(s.activity("a@x.pl", "1u").unwrap().is_empty());

        // A copy from before, without a device, goes: its owner signs in again.
        s.put_tokens("old@x.pl", &t("old")).unwrap();
        s.purge().unwrap();
        assert!(s.tokens("old@x.pl", None).is_none());

        // Deleting one's data takes every session with it.
        s.forget("a@x.pl").unwrap();
        assert!(s.session_email(&sid).is_none() && s.tokens("a@x.pl", Some(&sid)).is_none());
    }

    #[test]
    fn blog_and_what_people_write_under_it() {
        let s = Store::open(":memory:", &"ab".repeat(32)).expect("store");
        for e in ["a@x.pl", "b@x.pl"] {
            s.new_session(e, None).unwrap();
        }
        let post = |q: &str, o: &[&str]| Post {
            title: "Kalkulator".into(),
            body: "**Chcecie?**".into(),
            question: q.into(),
            options: o.iter().map(|x| x.to_string()).collect(),
            ..Post::default()
        };
        assert!(post("", &[]).fits() && post("Chcesz?", &["Tak", "Nie"]).fits());
        assert!(!post("Chcesz?", &["Tak"]).fits(), "a poll needs two options");
        assert!(!post("", &["Tak", "Nie"]).fits() && !post("Chcesz?", &["Tak", " "]).fits());
        assert!(!Post { title: " ".into(), ..post("", &[]) }.fits() && !Post { body: "x".repeat(POST_MAX_BYTES + 1), ..post("", &[]) }.fits());

        let id = s.add_post(&post(" Chcesz? ", &["Tak ", "Nie"])).unwrap().unwrap();
        assert_eq!(s.post(id).unwrap().map(|p| (p.question, p.options)), Some(("Chcesz?".into(), vec!["Tak".into(), "Nie".into()])));
        s.answer(id, "a@x.pl", "vote", Some("0"), "Anna Nowak").unwrap();
        s.answer(id, "a@x.pl", "vote", Some("1"), "Anna Nowak").unwrap();
        s.answer(id, "b@x.pl", "vote", Some("1"), &"Ż".repeat(NAME_MAX_BYTES)).unwrap();
        s.answer(id, "b@x.pl", "reaction", Some("up"), "Bartek").unwrap();
        assert_eq!(s.tally().unwrap(), [(id, "reaction".into(), "up".into(), 1), (id, "vote".into(), "1".into(), 2)]);
        assert!(s.answers(Some("b@x.pl")).unwrap().iter().all(|a| a.name.len() <= NAME_MAX_BYTES));
        s.answer(id, "b@x.pl", "reaction", None, "").unwrap();
        assert_eq!(s.answers(None).unwrap().len(), 2);

        // New wording keeps the votes; other options drop them, the reactions stay.
        s.answer(id, "b@x.pl", "reaction", Some("down"), "Bartek").unwrap();
        assert!(s.edit_post(id, &Post { title: "Kalkulator frekwencji".into(), ..post("Chcesz?", &["Tak", "Nie"]) }).unwrap());
        assert_eq!(s.answers(None).unwrap().len(), 3);
        assert!(s.edit_post(id, &post("Chcesz?", &["Tak", "Nie", "Nie wiem"])).unwrap());
        assert_eq!(s.answers(None).unwrap().iter().map(|a| a.kind.as_str()).collect::<Vec<_>>(), ["reaction"]);
        assert!(!s.edit_post(id + 1, &post("", &[])).unwrap());

        let c = s.add_comment(id, "a@x.pl", "Anna Nowak", "Super").unwrap().unwrap();
        assert!(!s.delete_comment(id, c, Some("b@x.pl")).unwrap(), "only the author or an admin");
        assert!(s.delete_comment(id, c, Some("a@x.pl")).unwrap());
        for _ in 0..MAX_COMMENTS_PER_USER {
            s.add_comment(id, "a@x.pl", "Anna Nowak", "x").unwrap().unwrap();
        }
        assert_eq!(s.add_comment(id, "a@x.pl", "Anna Nowak", "x").unwrap(), None);
        let b = s.add_comment(id, "b@x.pl", "Bartek", "Nie").unwrap().unwrap();
        assert!(s.delete_comment(id, b, None).unwrap());

        // Forgetting a person takes what they wrote; deleting a post takes everything under it.
        s.answer(id, "a@x.pl", "vote", Some("2"), "Anna Nowak").unwrap();
        s.forget("a@x.pl").unwrap();
        assert!(s.comments().unwrap().is_empty() && s.answers(Some("a@x.pl")).unwrap().is_empty());
        s.add_comment(id, "b@x.pl", "Bartek", "Nie").unwrap().unwrap();
        assert!(s.delete_post(id).unwrap());
        assert!(s.comments().unwrap().is_empty() && s.answers(None).unwrap().is_empty() && s.posts().unwrap().is_empty());

        for _ in 0..MAX_POSTS {
            s.add_post(&post("", &[])).unwrap().unwrap();
        }
        assert_eq!(s.add_post(&post("", &[])).unwrap(), None);
    }

    #[test]
    fn devices_and_secrets() {
        let s = Store::open(":memory:", &"ab".repeat(32)).expect("store");
        assert!(s.secret("vapid").is_none());
        s.set_secret("vapid", b"key").unwrap();
        assert_eq!(s.secret("vapid").as_deref(), Some(&b"key"[..]));

        let t = Tokens { access: "a".into(), refresh: "r".into(), accounts: vec![] };
        for email in ["a@x.pl", "b@x.pl"] {
            s.put_tokens(email, &t).unwrap();
        }
        let device = |n: i64| Subscription { endpoint: format!("https://push/{n}"), p256dh: vec![4; 65], auth: vec![1; 16], off: String::new(), quiet: String::new() };
        for n in 0..=MAX_DEVICES_PER_USER {
            s.add_device("a@x.pl", &device(n)).unwrap();
        }
        let kept: Vec<String> = s.devices("a@x.pl").unwrap().into_iter().map(|d| d.endpoint).collect();
        assert_eq!(kept.len() as i64, MAX_DEVICES_PER_USER);
        assert!(!kept.contains(&device(0).endpoint), "the oldest device goes first");

        s.add_device("b@x.pl", &device(1)).unwrap();
        assert_eq!(s.devices("b@x.pl").unwrap().len(), 1, "a shared browser moves to its last user");
        assert_eq!(s.watched().unwrap(), ["a@x.pl", "b@x.pl"]);
        s.remove_device(&device(1).endpoint, Some("a@x.pl")).unwrap();
        assert_eq!(s.devices("b@x.pl").unwrap().len(), 1, "only the owner removes a device");
        assert_eq!(s.devices("b@x.pl").unwrap()[0].off, "przerwy", "the breaks start off");
        assert!(s.set_off("b@x.pl", &device(1).endpoint, "oceny").unwrap());
        assert!(!s.set_off("a@x.pl", &device(1).endpoint, "oceny").unwrap(), "only the owner says what a device gets");
        assert_eq!(s.devices("b@x.pl").unwrap()[0].quiet, "", "no quiet hours until some are set");
        assert!(s.set_quiet("b@x.pl", &device(1).endpoint, "22:00-07:00").unwrap());
        assert!(!s.set_quiet("a@x.pl", &device(1).endpoint, "").unwrap(), "only the owner says when a device is quiet");
        s.add_device("b@x.pl", &device(1)).unwrap();
        assert_eq!(s.devices("b@x.pl").unwrap()[0].off, "oceny", "a device registered again keeps its choice");
        assert_eq!(s.devices("b@x.pl").unwrap()[0].quiet, "22:00-07:00", "and its quiet hours");
        s.add_device("a@x.pl", &device(1)).unwrap();
        let moved = s.devices("a@x.pl").unwrap().into_iter().find(|d| d.endpoint == device(1).endpoint).unwrap();
        assert_eq!((moved.off.as_str(), moved.quiet.as_str()), ("przerwy", ""), "not its last user's");
        s.add_device("b@x.pl", &device(1)).unwrap();

        s.set_feed("a@x.pl", "1u", "77", "").unwrap();
        s.set_feed("a@x.pl", "1u", "", "gone").unwrap();
        let feeds = s.feeds("a@x.pl").unwrap();
        assert_eq!((feeds.len(), feeds[0].1.as_str(), feeds[0].3.as_str()), (1, "", "gone"));

        s.put_tokens("c@x.pl", &t).unwrap();
        assert!(!s.watched().unwrap().contains(&"c@x.pl".to_string()), "no device and no session: nobody to tell");
        s.new_session("c@x.pl", None).unwrap();
        assert!(s.watched().unwrap().contains(&"c@x.pl".to_string()));

        let many: Vec<(&str, &str, &str, String)> = (0..MAX_ACTIVITY + 5).map(|_| ("Grades", "Add", "1", String::new())).collect();
        s.add_activity("a@x.pl", "1u", &many).unwrap();
        s.add_activity("a@x.pl", "1u", &[("Grades", "Edit", "7", r#"["5","Matematyka"]"#.into())]).unwrap();
        s.add_activity("a@x.pl", "2u", &[("Notes", "Add", "9", "x".repeat(DETAIL_MAX_BYTES + 1))]).unwrap();
        let list = s.activity("a@x.pl", "1u").unwrap();
        assert_eq!(list.len() as i64, MAX_ACTIVITY);
        assert_eq!((list[0].1.as_str(), list[0].2.as_str(), list[0].3.as_str()), ("Grades", "Edit", "7"), "newest first");
        assert_eq!((list[0].4.as_str(), list[1].4.as_str()), (r#"["5","Matematyka"]"#, ""), "the detail comes back, none where none was");
        let sealed: Vec<u8> = s.conn().query_row("SELECT detail FROM activity WHERE resource = '7'", [], |r| r.get(0)).unwrap();
        assert!(!sealed.windows(10).any(|w| w == b"Matematyka"), "the detail is not readable in the database");
        assert_eq!(s.activity("a@x.pl", "2u").unwrap()[0].4, "", "an oversized detail is left out, the entry stays");
        assert_eq!(s.activity("a@x.pl", "2u").unwrap().len(), 1, "one student's list does not push out another's");

        s.revoke("a@x.pl", true).unwrap();
        assert!(s.devices("a@x.pl").unwrap().is_empty() && s.feeds("a@x.pl").unwrap().is_empty());
        assert!(s.activity("a@x.pl", "1u").unwrap().is_empty());
    }

    #[test]
    fn scheduled_messages() {
        let s = Store::open(":memory:", &"ab".repeat(32)).expect("store");
        let t = Tokens { access: "a".into(), refresh: "r".into(), accounts: vec![] };
        let sid = s.new_session("a@x.pl", Some(&t)).unwrap();
        let payload = ScheduledPayload {
            subject: "Tajny temat".into(),
            body: "Treść wiadomości".into(),
            receivers: vec!["1".into()],
            receiver_names: vec!["Anna Nowak".into()],
            reply_id: None,
            via_web: false,
        };
        let id = s.add_scheduled("a@x.pl", "1u", 2000, &payload).unwrap().unwrap();
        s.share_tokens("a@x.pl", &sid).unwrap();

        // Payload is encrypted in SQLite, never plaintext.
        let raw: Vec<u8> = s.conn().query_row("SELECT payload FROM scheduled WHERE id = ?1", [id], |r| r.get(0)).unwrap();
        assert!(!raw.windows(11).any(|w| w == b"Tajny temat"));

        // Shared tokens survive purge while a pending scheduled message exists.
        s.purge().unwrap();
        assert!(s.tokens("a@x.pl", None).is_some());
        assert!(s.has_pending_scheduled("a@x.pl").unwrap());
        assert!(s.due_scheduled(1999).unwrap().is_empty());
        assert_eq!(s.due_scheduled(2000).unwrap().len(), 1);

        // Failure stops automatic retry until rescheduled.
        s.fail_scheduled(id, "upstream").unwrap();
        assert!(s.due_scheduled(3000).unwrap().is_empty());
        assert!(!s.has_pending_scheduled("a@x.pl").unwrap());
        assert!(s.update_scheduled("a@x.pl", "1u", id, 2500).unwrap());
        assert!(!s.update_scheduled("b@x.pl", "1u", id, 2500).unwrap(), "only the owner can reschedule");
        assert_eq!(s.due_scheduled(2500).unwrap().len(), 1);

        // Completing drops the row; without devices, purge drops the server copy of tokens.
        s.complete_scheduled(id).unwrap();
        assert!(s.scheduled("a@x.pl", "1u").unwrap().is_empty());
        s.purge().unwrap();
        assert!(s.tokens("a@x.pl", None).is_none());

        // Per-user cap and forget cascade.
        for i in 0..MAX_SCHEDULED_PER_USER {
            assert!(s.add_scheduled("a@x.pl", "1u", 3000 + i, &payload).unwrap().is_some());
        }
        assert!(s.add_scheduled("a@x.pl", "1u", 9999, &payload).unwrap().is_none());
        let first = s.scheduled("a@x.pl", "1u").unwrap()[0].id;
        assert!(!s.remove_scheduled("b@x.pl", "1u", first).unwrap());
        assert!(s.remove_scheduled("a@x.pl", "1u", first).unwrap());
        s.forget("a@x.pl").unwrap();
        assert!(s.scheduled("a@x.pl", "1u").unwrap().is_empty());
    }
}
