use std::sync::LazyLock;

use crate::{Error, Result, Store, all, js_trim, one, timestamp, transaction};
use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use rand::RngCore;
use rusqlite::{Connection, Row, params, params_from_iter, types::Value};
use scrypt::{Params, scrypt};
use serde::Serialize;
use subtle::ConstantTimeEq;

const SESSION_TTL_MS: i64 = 30 * 24 * 60 * 60 * 1000;
const PUBLIC_COLS: &str = "id, username, email, is_admin AS isAdmin, must_change_password AS mustChangePassword, created_at AS createdAt";
static DUMMY_PASSWORD_HASH: LazyLock<String> = LazyLock::new(|| hash_password(&random_hex::<32>()));

fn random_hex<const N: usize>() -> String {
    let mut bytes = [0; N];
    rand::rng().fill_bytes(&mut bytes);
    to_hex(&bytes)
}

fn to_hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(hex, "{byte:02x}").unwrap();
    }
    hex
}

fn from_hex(hex: &str) -> Vec<u8> {
    hex.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map_while(|pair| {
            let hi = (pair[0] as char).to_digit(16)?;
            let lo = (pair[1] as char).to_digit(16)?;
            Some((hi * 16 + lo) as u8)
        })
        .collect()
}

fn derive(password: &str, salt: &[u8], output: &mut [u8]) -> bool {
    scrypt(
        password.as_bytes(),
        salt,
        &Params::new(14, 8, 1, 64).unwrap(),
        output,
    )
    .is_ok()
}

pub fn hash_password(password: &str) -> String {
    let salt = random_hex::<16>();
    let mut hash = [0; 64];
    assert!(derive(password, &from_hex(&salt), &mut hash));
    format!("scrypt${salt}${}", to_hex(&hash))
}

pub fn verify_password(password: &str, stored: &str) -> bool {
    let mut parts = stored.split('$');
    let (Some("scrypt"), Some(salt), Some(hash)) = (parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    if salt.is_empty() || hash.is_empty() {
        return false;
    }
    let expected = from_hex(hash);
    if expected.len() != 64 || hash.len() != 128 || salt.len() != 32 {
        return false;
    }
    let salt = from_hex(salt);
    if salt.len() != 16 {
        return false;
    }
    let mut actual = vec![0; expected.len()];
    derive(password, &salt, &mut actual) && actual.ct_eq(&expected).into()
}

pub fn normalize_username(name: &str) -> String {
    js_trim(name).to_lowercase()
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicUser {
    pub id: i64,
    pub username: String,
    pub email: Option<String>,
    pub is_admin: bool,
    pub must_change_password: bool,
    pub created_at: String,
}

impl PublicUser {
    fn row(r: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: r.get("id")?,
            username: r.get("username")?,
            email: r.get("email")?,
            is_admin: r.get("isAdmin")?,
            must_change_password: r.get("mustChangePassword")?,
            created_at: r.get("createdAt")?,
        })
    }
}

#[derive(Serialize)]
pub struct User {
    pub id: i64,
    pub username: String,
    pub email: Option<String>,
    pub password_hash: String,
    pub is_admin: i64,
    pub must_change_password: i64,
    pub created_at: String,
}

pub struct NewUser<'a> {
    pub username: &'a str,
    pub email: Option<&'a str>,
    pub password: &'a str,
    pub is_admin: bool,
    pub must_change_password: bool,
}

#[derive(Default)]
pub struct UserPatch<'a> {
    pub email: Option<Option<&'a str>>,
    pub is_admin: Option<bool>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub token: String,
    pub expires_at: String,
}

fn get_user(db: &Connection, id: i64) -> Result<Option<PublicUser>> {
    one(
        db,
        &format!("SELECT {PUBLIC_COLS} FROM users WHERE id = ?"),
        [id],
        PublicUser::row,
    )
}

fn get_user_by_username(db: &Connection, username: &str) -> Result<Option<User>> {
    one(
        db,
        "SELECT * FROM users WHERE username = ?",
        [normalize_username(username)],
        |r| {
            Ok(User {
                id: r.get("id")?,
                username: r.get("username")?,
                email: r.get("email")?,
                password_hash: r.get("password_hash")?,
                is_admin: r.get("is_admin")?,
                must_change_password: r.get("must_change_password")?,
                created_at: r.get("created_at")?,
            })
        },
    )
}

fn count_users(db: &Connection) -> Result<i64> {
    Ok(db.query_row("SELECT COUNT(*) AS c FROM users", [], |r| r.get(0))?)
}

fn create_user(db: &Connection, user: NewUser<'_>) -> Result<PublicUser> {
    let username = normalize_username(user.username);
    if username.is_empty() {
        return Err(Error::Invalid("Username is required."));
    }
    if user.password.is_empty() {
        return Err(Error::Invalid("Password is required."));
    }
    if get_user_by_username(db, &username)?.is_some() {
        return Err(Error::Duplicate("That username is already taken."));
    }
    let result = db.execute(
        "INSERT INTO users (username, email, password_hash, is_admin, must_change_password, created_at)
         VALUES (?, ?, ?, ?, ?, ?)",
        params![username, user.email.filter(|email| !email.is_empty()), hash_password(user.password),
            user.is_admin, user.must_change_password, timestamp()],
    );
    if matches!(&result, Err(rusqlite::Error::SqliteFailure(e, _)) if e.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE)
    {
        return Err(Error::Duplicate("That username is already taken."));
    }
    result?;
    get_user(db, db.last_insert_rowid())?.ok_or(Error::NotFound("New user no longer exists."))
}

fn delete_session(db: &Connection, token: &str) -> Result<()> {
    if !token.is_empty() {
        db.execute("DELETE FROM sessions WHERE token = ?", [token])?;
    }
    Ok(())
}

impl Store {
    pub fn install_users(&self) -> Result<()> {
        self.with_connection(|db| {
            db.execute_batch(include_str!("users.sql"))?;
            if count_users(db)? == 0 {
                create_user(
                    db,
                    NewUser {
                        username: "admin",
                        email: None,
                        password: "admin",
                        is_admin: true,
                        must_change_password: true,
                    },
                )?;
            }
            Ok(())
        })
    }

    pub fn count_users(&self) -> Result<i64> {
        self.with_connection(count_users)
    }

    pub fn list_users(&self) -> Result<Vec<PublicUser>> {
        self.with_connection(|db| {
            all(
                db,
                &format!("SELECT {PUBLIC_COLS} FROM users ORDER BY id"),
                [],
                PublicUser::row,
            )
        })
    }

    pub fn get_user(&self, id: i64) -> Result<Option<PublicUser>> {
        self.with_connection(|db| get_user(db, id))
    }

    pub fn get_user_by_username(&self, username: &str) -> Result<Option<User>> {
        self.with_connection(|db| get_user_by_username(db, username))
    }

    pub fn create_user(&self, user: NewUser<'_>) -> Result<PublicUser> {
        self.with_connection(|db| create_user(db, user))
    }

    pub fn set_password(&self, user_id: i64, password: &str) -> Result<()> {
        if password.is_empty() {
            return Err(Error::Invalid("Password is required."));
        }
        self.with_connection(|db| {
            db.execute(
                "UPDATE users SET password_hash = ?, must_change_password = 0 WHERE id = ?",
                params![hash_password(password), user_id],
            )?;
            Ok(())
        })
    }

    pub fn update_user(&self, user_id: i64, patch: UserPatch<'_>) -> Result<Option<PublicUser>> {
        self.with_connection(|db| {
            let mut fields = Vec::new();
            let mut args = Vec::new();
            if let Some(email) = patch.email {
                fields.push("email = ?");
                args.push(
                    email
                        .filter(|email| !email.is_empty())
                        .map_or(Value::Null, |email| Value::Text(email.into())),
                );
            }
            if let Some(is_admin) = patch.is_admin {
                fields.push("is_admin = ?");
                args.push(Value::Integer(is_admin.into()));
            }
            if !fields.is_empty() {
                args.push(Value::Integer(user_id));
                db.execute(
                    &format!("UPDATE users SET {} WHERE id = ?", fields.join(", ")),
                    params_from_iter(args),
                )?;
            }
            get_user(db, user_id)
        })
    }

    pub fn delete_user(&self, user_id: i64) -> Result<()> {
        self.with_connection(|db| {
            transaction(db, |db| {
                db.execute("DELETE FROM sessions WHERE user_id = ?", [user_id])?;
                db.execute("DELETE FROM users WHERE id = ?", [user_id])?;
                Ok(())
            })
        })
    }

    pub fn count_admins(&self) -> Result<i64> {
        self.with_connection(|db| {
            Ok(db.query_row(
                "SELECT COUNT(*) AS c FROM users WHERE is_admin = 1",
                [],
                |r| r.get(0),
            )?)
        })
    }

    pub fn default_password_active(&self) -> Result<bool> {
        self.with_connection(|db| {
            Ok(db.query_row(
                "SELECT COUNT(*) AS c FROM users WHERE is_admin = 1 AND must_change_password = 1",
                [],
                |r| r.get::<_, i64>(0),
            )? > 0)
        })
    }

    pub fn authenticate(&self, username: &str, password: &str) -> Result<Option<PublicUser>> {
        let user = self.get_user_by_username(username)?;
        let hash = user.as_ref().map_or(DUMMY_PASSWORD_HASH.as_str(), |user| {
            user.password_hash.as_str()
        });
        if !verify_password(password, hash) {
            return Ok(None);
        }
        Ok(user.map(|user| PublicUser {
            id: user.id,
            username: user.username,
            email: user.email,
            is_admin: user.is_admin != 0,
            must_change_password: user.must_change_password != 0,
            created_at: user.created_at,
        }))
    }

    pub fn create_session(&self, user_id: i64, ttl_ms: Option<i64>) -> Result<Session> {
        self.with_connection(|db| {
            let token = random_hex::<32>();
            let created = timestamp();
            let expires_at = TimeDelta::try_milliseconds(ttl_ms.unwrap_or(SESSION_TTL_MS))
                .and_then(|ttl| Utc::now().checked_add_signed(ttl))
                .ok_or(Error::Invalid("Invalid session expiration."))?
                .to_rfc3339_opts(SecondsFormat::Millis, true);
            db.execute(
                "INSERT INTO sessions (token, user_id, created_at, expires_at) VALUES (?, ?, ?, ?)",
                params![token, user_id, created, expires_at],
            )?;
            Ok(Session { token, expires_at })
        })
    }

    pub fn get_session_user(&self, token: &str) -> Result<Option<PublicUser>> {
        if token.is_empty() {
            return Ok(None);
        }
        self.with_connection(|db| {
            let Some((id, expires)) = one(
                db,
                "SELECT user_id, expires_at FROM sessions WHERE token = ?",
                [token],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
            )?
            else {
                return Ok(None);
            };
            if DateTime::parse_from_rfc3339(&expires).map_or(true, |expires| expires <= Utc::now())
            {
                delete_session(db, token)?;
                return Ok(None);
            }
            get_user(db, id)
        })
    }

    pub fn delete_session(&self, token: &str) -> Result<()> {
        self.with_connection(|db| delete_session(db, token))
    }

    pub fn delete_user_sessions(&self, user_id: i64) -> Result<()> {
        self.with_connection(|db| {
            db.execute("DELETE FROM sessions WHERE user_id = ?", [user_id])?;
            Ok(())
        })
    }

    pub fn purge_expired_sessions(&self) -> Result<()> {
        self.with_connection(|db| {
            db.execute("DELETE FROM sessions WHERE expires_at <= ?", [timestamp()])?;
            Ok(())
        })
    }
}
